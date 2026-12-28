use crate::http;
use crate::machine_proof::{self, Source};
use crate::machine_seal::{self, ReplyOpener};
use crate::nbrouter;
use crate::tool_rounds::{ToolRounds, take_steering};
use crate::tools::ToolContext;
use crate::types::*;
use anyhow::{Context, Result, anyhow, bail};
use nb_core::makers::{Service, glm_plan_problem, service_at};
use nb_core::prices::Tokens;
use nb_core::usage_log::{InputTokens, normalize_token_usage};
use nb_core::{ProviderInstanceConfig, fleet};
use reqwest::Client;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::{LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

fn is_retryable_http_status(status: u16, err_body: &str) -> bool {
    let said = err_body.to_ascii_lowercase();
    // NBRouter's answer when no route is private enough, which waiting won't change.
    if said.contains("no_eligible_private_route") {
        return false;
    }
    match status {
        408 | 502..=504 | 520..=529 => true,
        500 => {
            ["provider_error", "provider error", "internal_error", "server_error", "server had an error", "bad gateway"]
                .iter()
                .any(|known| said.contains(known))
                || said.trim().is_empty()
        }
        // Waiting does not bring back a spent budget.
        429 => !["monthly budget", "insufficient_quota", "quota exceeded", "credit"].iter().any(|spent| said.contains(spent)),
        _ => false,
    }
}

fn is_retryable_in_stream_error(err_val: &Value) -> bool {
    if let Some(code) = ["status", "code"].iter().find_map(|key| err_val[key].as_u64()) {
        return is_retryable_http_status(code as u16, &err_val.to_string());
    }
    let said = err_val.to_string().to_ascii_lowercase();
    ["provider_error", "provider error", "overloaded", "server_error", "bad gateway", "temporarily unavailable"]
        .iter()
        .any(|known| said.contains(known))
}

fn shared_probe_client() -> &'static Client {
    static CLIENT: OnceLock<Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        Client::builder()
            .tcp_nodelay(true)
            .pool_idle_timeout(Duration::from_secs(60))
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap_or_default()
    })
}

fn is_valid_api_key(s: &str) -> bool {
    let trimmed = s.trim();
    !trimmed.is_empty() && trimmed.is_ascii() && !trimmed.chars().all(|c| c == '*' || c == 'x' || c == '.')
}

/// Resolves an endpoint's API key at runtime from the environment or the saved secrets
/// without ever copying secrets into NB Code's database or files.
pub fn resolve_runtime_api_key(provider: &ProviderInstanceConfig) -> Option<String> {
    if provider.id == nbrouter::NBROUTER_PROVIDER_ID {
        return nbrouter::key_for_provider(provider);
    }
    if let Some(key_ref) = provider.api_key_ref.as_deref() {
        if let Some(env_name) = key_ref.strip_prefix("env:")
            && let Ok(v) = std::env::var(env_name)
            && is_valid_api_key(&v)
        {
            return Some(v.trim().to_string());
        }
        if let Some(kc_service) = key_ref.strip_prefix("keychain:")
            && let Ok(Some(key)) = nb_core::keychain::read(kc_service, None)
            && is_valid_api_key(&key)
        {
            return Some(key.trim().to_string());
        }
    }

    // Standard macOS Keychain / env fallback for official TrustedRouter API key
    if provider.id.contains("trustedrouter") || provider.base_url.as_deref().is_some_and(|u| u.contains("trustedrouter")) {
        if let Ok(v) = std::env::var("TRUSTEDROUTER_API_KEY")
            && is_valid_api_key(&v)
        {
            return Some(v.trim().to_string());
        }
        if let Ok(Some(key)) = nb_core::keychain::read("trustedrouter-api-key", None)
            && is_valid_api_key(&key)
        {
            return Some(key.trim().to_string());
        }
    }
    None
}

fn base_url(provider: &ProviderInstanceConfig) -> Result<&str> {
    let base = provider.base_url.as_deref().map(|url| url.trim().trim_end_matches('/')).filter(|url| !url.is_empty());
    let base = base.with_context(|| format!("Add the base URL for {} in Settings → Providers.", provider.display_name))?;
    // Settings can be older than this rule.
    if let Some(problem) = glm_plan_problem(&provider.driver, base) {
        bail!(problem);
    }
    Ok(base)
}

/// The owner's own router and cluster, which take extra headers and every effort level.
fn is_fleet(provider: &ProviderInstanceConfig, base: &str) -> bool {
    nb_core::fleet::is_at_port(base, &[4100]) || provider.id.contains("fleet")
}

/// Models that a `/models` list includes but that can't hold a conversation.
const NOT_CHAT: [&str; 12] = [
    "embed",
    "whisper",
    "tts",
    "dall-e",
    "moderation",
    "gpt-image",
    "realtime",
    "transcribe",
    "sora-",
    "rerank",
    "davinci-002",
    "babbage-002",
];

/// Reads one entry of a `/models` list. Servers describe their models very differently, and many only give a name.
fn described_model(provider: &ProviderInstanceConfig, fleet: bool, item: &Value) -> Option<DiscoveredModel> {
    let id = item["id"].as_str()?;
    let lower = id.to_ascii_lowercase();
    let unsealed = provider.id == nbrouter::NBROUTER_PROVIDER_ID && !nbrouter::is_sealed(item);
    if unsealed || (!fleet && NOT_CHAT.iter().any(|kind| lower.contains(kind))) {
        return None;
    }
    let context_window = [
        "/top_provider/context_length",
        "/context_length",
        "/max_model_len",
        "/context_window",
        "/max_context_length",
        "/meta/n_ctx",
        "/nbrouter/context_window",
    ]
    .iter()
    .find_map(|path| item.pointer(path).and_then(Value::as_u64))
    .filter(|size| *size > 0);
    let lists =
        |path: &str, wanted: &str| item.pointer(path).and_then(Value::as_array).is_some_and(|all| all.iter().any(|one| one == wanted));
    let short = lower.rsplit('/').next().unwrap_or_default();
    // These makers' lists name the models and little else.
    let spec = provider.base_url.as_deref().filter(|base| names_its_own(base)).and_then(|_| nb_core::model_spec(id));
    let recent_gpt = short.starts_with("gpt-6") || short.strip_prefix("gpt-5.").is_some_and(|v| !v.starts_with('1'));
    let said: Vec<&str> = item["reasoning_effort_levels"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let efforts: &[&str] = if fleet && !said.is_empty() {
        &said
    } else if fleet {
        &["turbo", "low", "medium", "high", "xhigh", "max", "ultra"]
    } else if let Some(spec) = spec {
        spec.reasoning_efforts
    } else if recent_gpt && !short.contains("chat") {
        &["low", "medium", "high", "xhigh"]
    } else if lists("/supported_parameters", "reasoning")
        || lists("/supported_parameters", "reasoning_effort")
        || ["gpt-5", "gpt-oss", "o1", "o3", "o4"].iter().any(|family| short.starts_with(family))
    {
        &["low", "medium", "high"]
    } else {
        &[]
    };
    Some(DiscoveredModel {
        id: id.into(),
        name: item["name"].as_str().filter(|name| !name.trim().is_empty()).unwrap_or(id).into(),
        context_window,
        context_window_options: vec![],
        reasoning_efforts: efforts.iter().map(|level| level.to_string()).collect(),
        supports_audio: fleet && item["supports_audio"] == true,
        supports_vision: if fleet {
            item["supports_vision"].as_bool().unwrap_or_else(|| {
                ["mac", "glimmer", "vision"].iter().any(|word| id.contains(word))
                    || crate::multimodal::openai_model_supports_vision(&provider.id, id)
            })
        } else {
            lists("/architecture/input_modalities", "image")
                || item.pointer("/capabilities/vision") == Some(&Value::Bool(true))
                || lists("/capabilities", "multimodal")
                || lists("/capabilities", "vision")
                || spec.is_some_and(|spec| spec.vision)
                || crate::multimodal::openai_model_supports_vision(&provider.id, id)
        },
        supports_custom_max_tokens: true,
        speeds: speeds(provider.base_url.as_deref().unwrap_or_default(), id),
        ..DiscoveredModel::named(id)
    })
}

/// Whether the models at an address have the names NB Code knows from their maker.
fn names_its_own(base: &str) -> bool {
    service_at(base).is_some()
}

/// The faster service that OpenAI's own API sells for a model. Its list of models doesn't mention it.
fn speeds(base: &str, model: &str) -> Vec<Speed> {
    let official = http::is_at(base, "api.openai.com");
    if !official || !["gpt-6", "gpt-5.6"].iter().any(|family| model.starts_with(family)) {
        return vec![];
    }
    let costly = |id, name, text| Speed { costs_extra: true, ..Speed::new(id, name, text) };
    let mut speeds = vec![costly("fast", "Fast", "Answers sooner, at a higher price per token")];
    if ["gpt-6.2-astra", "gpt-6.2-sol", "gpt-6-astra", "gpt-6.1-sol"].iter().any(|one| model.starts_with(one)) {
        speeds.push(costly("ultrafast", "Ultrafast", "The fastest answers, at the highest price per token"));
    }
    speeds
}

/// What a server said about one of its models when it last listed them.
#[derive(Clone, Copy, Default)]
struct Known {
    window: Option<u64>,
    sees: bool,
}

/// By server and model.
static KNOWN: LazyLock<Mutex<HashMap<(String, String), Known>>> = LazyLock::new(Mutex::default);

fn known(base: &str, model: &str) -> Option<Known> {
    let all = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    let find = |model: &str| all.get(&(base.into(), model.into())).copied();
    // The owner's router doesn't list "auto": it picks one of the machines behind this name.
    find(model).or_else(|| find("local-coder").filter(|_| model == "local-auto"))
}

/// What a server says about a model. Asks it when it hasn't listed its models yet.
async fn asked_about(provider: &ProviderInstanceConfig, model: &str) -> Option<Known> {
    let base = base_url(provider).ok()?;
    if known(base, model).is_none() {
        tokio::time::timeout(Duration::from_secs(5), discover_openai_models(provider)).await.ok()?.ok()?;
    }
    known(base, model)
}

/// How many tokens a model reads at once, as its server says.
pub async fn context_window(provider: &ProviderInstanceConfig, model: &str) -> Option<u64> {
    asked_about(provider, model).await?.window
}

/// Lists the models a server offers, with what it says about each.
pub async fn discover_openai_models(provider: &ProviderInstanceConfig) -> Result<Vec<DiscoveredModel>> {
    list_models(provider, base_url(provider)?, resolve_runtime_api_key(provider)).await
}

pub(crate) async fn list_models(provider: &ProviderInstanceConfig, base: &str, api_key: Option<String>) -> Result<Vec<DiscoveredModel>> {
    let name = &provider.display_name;
    let get = |url: &str| {
        let request = shared_probe_client().get(url);
        if let Some(key) = &api_key { request.bearer_auth(key) } else { request }
    };

    let url = format!("{base}/models");
    let response = http::send(get(&url), name, &url, 0, |_, _| false).await.map_err(|failure| {
        if api_key.is_none() && matches!(failure.status, Some(401 | 403)) {
            return anyhow!("It needs an API key. Add one in Settings → Providers.");
        }
        anyhow!(failure.message)
    })?;
    let body: Value =
        response.json().await.with_context(|| format!("{url} is not a model list. Check the base URL in Settings → Providers."))?;
    let listed = body["data"].as_array().or(body.as_array());
    let listed = listed.with_context(|| format!("{url} is not a model list. Check the base URL in Settings → Providers."))?;
    let fleet = is_fleet(provider, base);
    let mut models: BTreeMap<String, DiscoveredModel> =
        listed.iter().filter_map(|item| described_model(provider, fleet, item)).map(|model| (model.id.clone(), model)).collect();

    // LiteLLM keeps the real limits in a list of its own.
    let info_url = format!("{}/model/info", base.strip_suffix("/v1").unwrap_or(base));
    if let Ok(response) = get(&info_url).send().await
        && response.status().is_success()
        && let Ok(info) = response.json::<Value>().await
    {
        for entry in info["data"].as_array().into_iter().flatten() {
            let Some(model) = entry["model_name"].as_str().and_then(|name| models.get_mut(name)) else {
                continue;
            };
            let known = &entry["model_info"];
            if let Some(limit) = known["max_input_tokens"].as_u64().or(known["max_tokens"].as_u64()) {
                model.context_window = Some(model.context_window.map_or(limit, |old| old.max(limit)));
            }
            model.supports_vision |= known["supports_vision"] == true;
        }
    }
    let mut all = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    for model in models.values() {
        let known = all.entry((base.into(), model.id.clone())).or_default();
        // A server that says no size may have told it another way.
        *known = Known { window: model.context_window.or(known.window), sees: model.supports_vision };
    }
    drop(all);
    Ok(models.into_values().collect())
}

/// The context size Ollama gave the model that just answered. It is set in Ollama and often far below what the
/// model can take; what doesn't fit is dropped without a word.
async fn ollama_window(base: &str, model: &str) -> Option<u64> {
    let url = format!("{}/api/ps", base.strip_suffix("/v1").unwrap_or(base));
    let running: Value = shared_probe_client().get(&url).timeout(Duration::from_secs(2)).send().await.ok()?.json().await.ok()?;
    let name = |name: &str| name.strip_suffix(":latest").unwrap_or(name).to_string();
    let found = running["models"].as_array()?.iter().find(|item| item["name"].as_str().map(name) == Some(name(model)))?;
    found["context_length"].as_u64()
}

/// Applies the user's per-model output token budget to an OpenAI-compatible request body
/// and returns the matching `x-fleet-max-tokens` header value (`"unlimited"` or `"<N>"`).
///
/// Contract with `fleet-harness :4100`, local `llama-server`, and routed APIs (`TrustedRouter`):
/// - `Some(n)` (`n > 0`): clamp to `[64, 1_000_000]`, set `body["max_tokens"] = n`, header `"<n>"`.
/// - `None` (or `Some(0)` -> `Unlimited`):
///   - On `:4100` (`fleet-local`) or local servers: omit `max_tokens` so local GPUs stay 100%
///     uncapped (and `:4100` expands TrustedRouter to its full window automatically), header `"unlimited"`.
///   - On direct external routed APIs like `fleet-trustedrouter` (not via `:4100`): preserve any
///     full-window `extra_body["max_tokens"]` (or default `131072` for TrustedRouter so its silent
///     512-token default is overridden), header `"unlimited"`.
pub(crate) fn apply_max_output_tokens(
    body: &mut serde_json::Map<String, Value>,
    provider: &ProviderInstanceConfig,
    req_max_tokens: Option<u32>,
) -> String {
    if let Some(clamped) = nb_core::sanitize_max_tokens(req_max_tokens) {
        body.insert("max_tokens".into(), json!(clamped));
        return clamped.to_string();
    }

    let base = provider.base_url.as_deref().unwrap_or("");
    let hits_fleet_proxy = nb_core::fleet::is_at_port(base, &[4100]) || provider.id == "fleet-local";
    let is_direct_trustedrouter = !hits_fleet_proxy && (provider.id == "fleet-trustedrouter" || base.contains("trustedrouter"));

    if is_direct_trustedrouter {
        let has_valid_full_window = body.get("max_tokens").and_then(|v| v.as_u64()).is_some_and(|v| v >= 64);
        if !has_valid_full_window {
            body.insert("max_tokens".into(), json!(131072));
        }
    } else if hits_fleet_proxy || provider.is_open_weight || provider.provider_tier == "local" {
        body.remove("max_tokens");
    }

    "unlimited".into()
}

fn normalize_wire_reasoning_effort(url: &str, model: &str, raw: &str) -> String {
    let eff = raw.trim().to_ascii_lowercase();
    let is_local_harness = nb_core::fleet::is_at_port(url, &[4100]) && (url.contains("127.0.0.1") || url.contains("localhost"));
    if is_local_harness {
        // fleet-harness :4100 natively normalizes turbo/fast -> low and max/ultra/persistent -> xhigh
        return eff;
    }
    // These take three levels and refuse the ones between.
    if let Some((Service::Kimi | Service::Glm, _)) = service_at(url)
        && !model.contains("k3.2-flash")
    {
        return match eff.as_str() {
            "" | "none" => eff,
            "turbo" | "fast" | "minimal" | "low" => "low".into(),
            "medium" | "high" => "high".into(),
            _ => "max".into(),
        };
    }
    // Direct external OpenAI-compat routers (e.g. TrustedRouter / OpenRouter) expect standard OpenAI effort strings
    match eff.as_str() {
        "turbo" | "fast" => "low".into(),
        "max" | "ultra" | "persistent" => "xhigh".into(),
        other => other.to_string(),
    }
}

/// Strictly Confidential + ZDR fallback chain for `confidential.trustedrouter` hosts.
/// Primary stays the user's selected model; backups only trigger after transient 502/503/504
/// retries fail, and EVERY hop stays locked to `min_privacy: "confidential"` + `zdr: true`.
const TRUSTEDROUTER_CONFIDENTIAL_FALLBACKS: &[&str] =
    &["deepseek/deepseek-v4.1-flash", "deepseek/deepseek-v4.1-flash-1017", "z-ai/glm-5.3-flash"];

/// Tries before a model that has a backup gives way to it.
const RETRIES_BEFORE_BACKUP: u32 = 2;

fn trustedrouter_confidential_fallback_chain(url: &str, primary_model: &str) -> Vec<String> {
    if !url.contains("confidential.trustedrouter") {
        return Vec::new();
    }
    let mut chain = Vec::new();
    for &cand in TRUSTEDROUTER_CONFIDENTIAL_FALLBACKS {
        if cand != primary_model {
            chain.push(cand.to_string());
        }
    }
    chain
}

fn enforce_confidential_trustedrouter_policy(body: &mut serde_json::Map<String, Value>, url: &str) {
    if !url.contains("confidential.trustedrouter") {
        return;
    }
    let mut prov = body.get("provider").and_then(|v| v.as_object()).cloned().unwrap_or_default();
    prov.insert("min_privacy".into(), json!("confidential"));
    prov.insert("zdr".into(), json!(true));
    // Permit intra-confidential fallback on upstream provider 502s (never leaves Confidential+ZDR).
    prov.insert("allow_fallbacks".into(), json!(true));
    body.insert("provider".into(), Value::Object(prov));
}

/// Only send llama.cpp-specific `cache_prompt: true` to local llama.cpp / local-cluster targets.
/// Remote OpenAI-compatible routers (TrustedRouter, OpenRouter, DeepSeek API, etc.) reject
/// unknown parameters like `cache_prompt` with HTTP 400 (`invalid_request_error`).
fn should_send_cache_prompt(provider: &ProviderInstanceConfig, model: &str) -> bool {
    let base = provider.base_url.as_deref().unwrap_or("").to_ascii_lowercase();
    let model_lc = model.to_ascii_lowercase();
    if provider.provider_tier == "open_router"
        || base.contains("trustedrouter")
        || base.contains("openrouter")
        || base.contains("deepseek.com")
        || base.contains("api.openai.com")
        || base.contains("api.anthropic.com")
        || base.contains("generativelanguage.googleapis.com")
        || model_lc == "open-router"
        || model_lc == "remote"
        || model_lc.contains("deepseek-v4")
    {
        return false;
    }
    provider.is_open_weight
        && (provider.provider_tier == "local"
            || base.contains("127.0.0.1")
            || base.contains("localhost")
            || nb_core::fleet::is_at_port(&base, &[8090, 4100, 4000, 11434]))
}

/// Request fields that help but that not every server accepts.
const OPTIONAL_FIELDS: [&str; 5] = ["parallel_tool_calls", "stream_options", "cache_prompt", "tool_choice", "service_tier"];

/// How Ollama, OpenRouter, vLLM and others say that a model can't call tools.
const NO_TOOLS: [&str; 4] = ["support tool", "tools are not supported", "support function calling", "enable-auto-tool-choice"];

/// Tiny bitset of which request keys were sent, kept across `.await` instead of retaining the full
/// serialized request body (messages + tool schemas) in the async state machine for the whole stream.
#[derive(Debug, Default, Clone, Copy)]
struct SentKeys {
    max_tokens: bool,
    reasoning_effort: bool,
    tools: bool,
    optional: [bool; OPTIONAL_FIELDS.len()],
}

impl SentKeys {
    fn from_parts(rest: &Map<String, Value>, has_tools: bool) -> Self {
        let mut optional = [false; OPTIONAL_FIELDS.len()];
        for (slot, field) in optional.iter_mut().zip(OPTIONAL_FIELDS.iter()) {
            *slot = rest.contains_key(*field);
        }
        Self {
            max_tokens: rest.contains_key("max_tokens"),
            reasoning_effort: rest.contains_key("reasoning_effort"),
            tools: has_tools || rest.contains_key("tools"),
            optional,
        }
    }
}

/// What this server has refused so far in the turn.
struct Accepted {
    effort: String,
    without: Vec<&'static str>,
}

impl Accepted {
    /// Changes the next request by what the server said it can't take. False when that wasn't the problem.
    fn learn(&mut self, failure: &http::Failure, sent: &SentKeys, messages: &mut [Value]) -> bool {
        if !matches!(failure.status, Some(400 | 404 | 413 | 415 | 422 | 500 | 501)) {
            return false;
        }
        let said = failure.body.to_ascii_lowercase();
        if sent.max_tokens && said.contains("max_completion_tokens") {
            self.without.push("max_tokens");
            return true;
        }
        if let Some((&field, _)) =
            OPTIONAL_FIELDS.iter().zip(sent.optional.iter()).find(|(field, was_sent)| **was_sent && said.contains(**field))
        {
            self.without.push(field);
            return true;
        }
        if sent.reasoning_effort && ["effort", "reasoning", "thinking"].iter().any(|word| said.contains(word)) {
            // The strongest level is the one servers most often lack.
            self.effort = if self.effort == "xhigh" { "high".into() } else { String::new() };
            return true;
        }
        // Once a call has been answered the server clearly takes tools, and the complaint is another one.
        if sent.tools && NO_TOOLS.iter().any(|sign| said.contains(sign)) && !messages.iter().any(|message| message["role"] == "tool") {
            self.without.extend(["tools", "tool_choice", "parallel_tool_calls"]);
            return true;
        }
        (failure.status == Some(413) || said.contains("image"))
            && crate::multimodal::drop_media(messages, &http::error_detail(&failure.body))
    }

    fn apply(&self, body: &mut Map<String, Value>) {
        for field in &self.without {
            let value = body.remove(*field);
            if *field == "max_tokens"
                && let Some(limit) = value
            {
                body.insert("max_completion_tokens".into(), limit);
            }
        }
    }
}

/// Where a reply stands with thinking written into the text as `<think>…</think>`, which is how
/// local servers without a reasoning parser send it.
#[derive(Default, PartialEq)]
enum InlineThinking {
    #[default]
    MayStart,
    Open,
    Over,
}

/// One reply of the model, gathered from its stream.
#[derive(Default)]
struct Reply {
    text: String,
    reasoning: String,
    /// The field this server sends its reasoning in.
    reasoning_field: Option<&'static str>,
    inline: InlineThinking,
    held: String,
    /// Each call with the position the server gave it.
    calls: Vec<(Option<u64>, ToolCallSpec)>,
    finish_reason: Option<String>,
    usage: Value,
    cached_by_llama: i64,
    /// Where LiteLLM sent the request.
    api_base: Option<String>,
}

impl Reply {
    fn is_empty(&self) -> bool {
        self.text.is_empty() && self.reasoning.is_empty() && self.calls.is_empty()
    }

    async fn take(&mut self, event: &Value, outcome: &mut TurnOutcome, tx: &mpsc::Sender<StreamEvent>) {
        // Some servers repeat the running total in every event, so only the last one counts.
        if event["usage"].is_object() {
            self.usage = event["usage"].clone();
        }
        if let Some(cached) = event.pointer("/timings/cache_n").and_then(Value::as_i64) {
            self.cached_by_llama = cached;
        }
        for choice in event["choices"].as_array().into_iter().flatten() {
            if let Some(reason) = choice["finish_reason"].as_str() {
                self.finish_reason = Some(reason.into());
            }
            let delta = if choice["delta"].is_object() { &choice["delta"] } else { &choice["message"] };
            for field in ["reasoning_content", "reasoning"] {
                if let Some(thought) = delta[field].as_str().filter(|thought| !thought.is_empty()) {
                    self.reasoning_field = Some(field);
                    self.add_reasoning(thought, outcome, tx).await;
                    break;
                }
            }
            match &delta["content"] {
                Value::String(text) => self.add_content(text, outcome, tx).await,
                // Mistral sends a list of parts once a model thinks.
                Value::Array(parts) => {
                    for part in parts {
                        for thought in part["thinking"].as_array().into_iter().flatten() {
                            self.add_reasoning(thought["text"].as_str().unwrap_or_default(), outcome, tx).await;
                        }
                        self.add_text(part["text"].as_str().unwrap_or_default(), outcome, tx).await;
                    }
                }
                _ => {}
            }
            for part in delta["tool_calls"].as_array().into_iter().flatten() {
                let named = self.named_calls();
                self.add_call(part);
                if self.named_calls() > named
                    && let Some((_, call)) = self.calls.last()
                {
                    let _ = tx.send(StreamEvent::ToolDraft { name: call.name.clone() }).await;
                }
            }
        }
    }

    async fn add_reasoning(&mut self, thought: &str, outcome: &mut TurnOutcome, tx: &mpsc::Sender<StreamEvent>) {
        if thought.is_empty() {
            return;
        }
        if self.reasoning.is_empty() && !outcome.reasoning_text.is_empty() && !outcome.reasoning_text.ends_with('\n') {
            outcome.think("\n\n", tx).await;
        }
        self.reasoning.push_str(thought);
        outcome.think(thought, tx).await;
    }

    async fn add_text(&mut self, text: &str, outcome: &mut TurnOutcome, tx: &mpsc::Sender<StreamEvent>) {
        if text.is_empty() {
            return;
        }
        if self.text.is_empty() {
            outcome.new_paragraph(tx).await;
        }
        self.text.push_str(text);
        outcome.say(text, tx).await;
    }

    async fn add_content(&mut self, text: &str, outcome: &mut TurnOutcome, tx: &mpsc::Sender<StreamEvent>) {
        self.held.push_str(text);
        let (thought, text) = self.split_thinking();
        self.add_reasoning(&thought, outcome, tx).await;
        self.add_text(&text, outcome, tx).await;
    }

    /// Takes what can be shown of the held text, as thinking and reply.
    fn split_thinking(&mut self) -> (String, String) {
        const OPEN: &str = "<think>";
        const CLOSE: &str = "</think>";
        if self.inline == InlineThinking::MayStart {
            let seen = self.held.trim_start();
            if let Some(rest) = seen.strip_prefix(OPEN) {
                self.held = rest.into();
                self.inline = InlineThinking::Open;
            } else if OPEN.starts_with(seen) {
                return Default::default();
            } else {
                self.inline = InlineThinking::Over;
            }
        }
        if self.inline == InlineThinking::Over {
            return (String::new(), std::mem::take(&mut self.held));
        }
        if let Some((thought, rest)) = self.held.split_once(CLOSE) {
            let split = (thought.to_string(), rest.trim_start().to_string());
            self.held.clear();
            self.inline = InlineThinking::Over;
            return split;
        }
        // The end may be the first half of the closing tag.
        let keep = (1..CLOSE.len()).rev().find(|size| self.held.ends_with(&CLOSE[..*size])).unwrap_or(0);
        let shown = self.held.len() - keep;
        (self.held.drain(..shown).collect(), String::new())
    }

    fn named_calls(&self) -> usize {
        self.calls.iter().filter(|(_, call)| !call.name.is_empty()).count()
    }

    fn add_call(&mut self, part: &Value) {
        let index = part["index"].as_u64();
        let id = part["id"].as_str().filter(|id| !id.is_empty());
        let name = part["function"]["name"].as_str().filter(|name| !name.is_empty());
        // Servers disagree on what marks a new call: some leave out the index, some give every call
        // index 0, some send a fresh id with every piece.
        let same_id = id.and_then(|id| self.calls.iter().position(|(_, call)| call.id == id));
        let known = same_id.or_else(|| match index {
            _ if name.is_some() && (id.is_some() || index.is_none()) => None,
            Some(index) => self.calls.iter().rposition(|(at, _)| *at == Some(index)),
            None => self.calls.len().checked_sub(1),
        });
        let at = known.unwrap_or_else(|| {
            let id = id.map_or_else(|| nb_core::new_id("call"), String::from);
            self.calls.push((index, ToolCallSpec { id, name: String::new(), arguments: String::new() }));
            self.calls.len() - 1
        });
        let call = &mut self.calls[at].1;
        if call.name.is_empty() {
            call.name = name.unwrap_or_default().into();
        }
        match &part["function"]["arguments"] {
            Value::String(piece) => call.arguments.push_str(piece),
            Value::Null => {}
            whole => call.arguments = whole.to_string(),
        }
    }

    async fn finish(&mut self, outcome: &mut TurnOutcome, tx: &mpsc::Sender<StreamEvent>) {
        let held = std::mem::take(&mut self.held);
        if self.inline == InlineThinking::Open {
            self.add_reasoning(&held, outcome, tx).await;
        } else {
            self.add_text(&held, outcome, tx).await;
        }
        let count = |path: &str| self.usage.pointer(path).and_then(Value::as_i64).unwrap_or(0);
        let cached = [count("/prompt_tokens_details/cached_tokens"), count("/prompt_cache_hit_tokens"), self.cached_by_llama]
            .into_iter()
            .find(|cached| *cached > 0)
            .unwrap_or(0);
        let counted = Tokens {
            read: count("/prompt_tokens"),
            cached,
            cache_writes: count("/prompt_tokens_details/cache_write_tokens"),
            written: count("/completion_tokens"),
        };
        let used = normalize_token_usage(InputTokens::IncludeCached, counted);
        outcome.prompt_tokens += used.read;
        outcome.completion_tokens += used.written;
        outcome.cached_tokens += used.cached;
        outcome.cache_write_tokens += used.cache_writes;
        outcome.reasoning_tokens += count("/completion_tokens_details/reasoning_tokens");
        // OpenRouter and some others say what the call cost.
        if let Some(cost) = self.usage["cost"].as_f64() {
            *outcome.cost_usd.get_or_insert(0.0) += cost;
        }
        outcome.note_context(ContextSize { tokens: used.read + used.written, cached: used.cached, ..Default::default() }, tx).await;
        outcome.tell_usage(tx).await;
    }

    /// The calls to run. A reply cut off at its limit may end in half a call, which must not run.
    fn whole_calls(&mut self) -> Vec<ToolCallSpec> {
        let cut_off = self.finish_reason.as_deref() == Some("length");
        std::mem::take(&mut self.calls)
            .into_iter()
            .map(|(_, call)| call)
            .filter(|call| !call.name.is_empty() && !(cut_off && serde_json::from_str::<Value>(&call.arguments).is_err()))
            .collect()
    }
}

/// Zero-copy borrowed serializer for an OpenAI function tool entry with exact alphabetical key order
/// (`function` -> `{description, name, parameters}`, then `type`) matching `serde_json::Map`.
struct WireOpenAiFn<'a>(&'a crate::types::ToolDef);

impl serde::Serialize for WireOpenAiFn<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(Some(3))?;
        map.serialize_entry("description", &self.0.description)?;
        map.serialize_entry("name", &self.0.name)?;
        map.serialize_entry("parameters", &self.0.parameters)?;
        map.end()
    }
}

struct WireOpenAiTool<'a>(&'a crate::types::ToolDef);

impl serde::Serialize for WireOpenAiTool<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(Some(2))?;
        map.serialize_entry("function", &WireOpenAiFn(self.0))?;
        map.serialize_entry("type", "function")?;
        map.end()
    }
}

enum OpenAiField<'a> {
    Value(&'a Value),
    Messages(&'a [Value]),
    Tools(&'a [std::sync::Arc<crate::types::ToolDef>]),
}

impl serde::Serialize for OpenAiField<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        match self {
            Self::Value(v) => v.serialize(serializer),
            Self::Messages(msgs) => msgs.serialize(serializer),
            Self::Tools(tools) => {
                let mut seq = serializer.serialize_seq(Some(tools.len()))?;
                for tool in *tools {
                    seq.serialize_element(&WireOpenAiTool(tool))?;
                }
                seq.end()
            }
        }
    }
}

/// About how many tokens a request is. A picture counts by what models charge for one, not by its letters.
fn rough_tokens(body: &Value) -> i64 {
    match body {
        Value::String(text) if text.starts_with("data:") => 1000,
        Value::String(text) => text.len() as i64 / 4,
        Value::Array(parts) => parts.iter().map(rough_tokens).sum(),
        Value::Object(parts) => parts.iter().map(|(name, part)| name.len() as i64 / 4 + rough_tokens(part)).sum(),
        _ => 0,
    }
}

/// Exact same token count as `rough_tokens` on a materialized `Value` object for one OpenAI tool entry,
/// computed directly from `&ToolDef` with zero allocation.
fn rough_tokens_openai_tool(tool: &crate::types::ToolDef) -> i64 {
    // Keys & constant values:
    // "type"(4/4=1) + "function"(8/4=2) + "function"(8/4=2)
    // + "name"(4/4=1) + name.len()/4
    // + "description"(11/4=2) + description.len()/4
    // + "parameters"(10/4=2) + rough_tokens(&parameters)
    10 + (tool.name.len() as i64 / 4) + (tool.description.len() as i64 / 4) + rough_tokens(&tool.parameters)
}

fn rough_tokens_wire(body: &std::collections::BTreeMap<&str, OpenAiField<'_>>) -> i64 {
    body.iter()
        .map(|(name, field)| {
            let val_tokens = match field {
                OpenAiField::Value(v) => rough_tokens(v),
                OpenAiField::Messages(msgs) => msgs.iter().map(rough_tokens).sum(),
                OpenAiField::Tools(tools) => tools.iter().map(|t| rough_tokens_openai_tool(t)).sum(),
            };
            name.len() as i64 / 4 + val_tokens
        })
        .sum()
}

/// Builds the small scalar/config fields map, zero-copy serialized JSON bytes (identical key order to
/// `serde_json::Map`), compact `SentKeys`, and exact `rough_tokens` count without cloning `wire_messages` or `req.tools`.
#[allow(clippy::too_many_arguments)]
fn build_openai_request_body(
    provider: &ProviderInstanceConfig,
    req: &ModelRequest,
    base: &str,
    url: &str,
    model: &str,
    accepted: &Accepted,
    wire_messages: &[Value],
) -> Result<(Map<String, Value>, bool, String, Vec<u8>, SentKeys, i64)> {
    let mut rest = Map::new();
    for extra in [&provider.extra_body, &req.extra_body].into_iter().flatten() {
        match extra {
            Value::Object(fields) => rest.extend(fields.clone()),
            Value::String(text) => rest.extend(serde_json::from_str::<Map<String, Value>>(text).unwrap_or_default()),
            _ => {}
        }
    }
    // Hard privacy lock: confidential.trustedrouter ALWAYS enforces min_privacy="confidential",
    // zdr=true, and intra-confidential allow_fallbacks=true (overrides weaker extra_body).
    enforce_confidential_trustedrouter_policy(&mut rest, url);
    rest.insert("model".into(), json!(model));
    rest.insert("stream".into(), json!(true));
    rest.insert("stream_options".into(), json!({ "include_usage": true }));
    if should_send_cache_prompt(provider, model) {
        // Keep llama.cpp VRAM + --cache-ram prefix caches warm across multi-turn agent loops
        rest.insert("cache_prompt".into(), json!(true));
    }
    if !accepted.effort.is_empty() {
        rest.insert("reasoning_effort".into(), json!(accepted.effort));
    }
    if speeds(base, model).iter().any(|speed| speed.id == req.speed) {
        rest.insert("service_tier".into(), json!(req.speed));
    }
    if !req.tools.is_empty() {
        rest.insert("tool_choice".into(), json!("auto"));
        rest.insert("parallel_tool_calls".into(), json!(true));
    }
    let max_tokens = apply_max_output_tokens(&mut rest, provider, req.max_output_tokens);
    accepted.apply(&mut rest);

    let include_tools = !req.tools.is_empty() && !accepted.without.contains(&"tools");
    let mut wire_body: std::collections::BTreeMap<&str, OpenAiField<'_>> =
        rest.iter().map(|(k, v)| (k.as_str(), OpenAiField::Value(v))).collect();
    wire_body.insert("messages", OpenAiField::Messages(wire_messages));
    if include_tools {
        wire_body.insert("tools", OpenAiField::Tools(&req.tools));
    }
    let sent_keys = SentKeys::from_parts(&rest, include_tools);
    let size = rough_tokens_wire(&wire_body);
    let bytes = serde_json::to_vec(&wire_body).context("failed to serialize OpenAI request body")?;
    Ok((rest, include_tools, max_tokens, bytes, sent_keys, size))
}

/// Sends one request and streams its reply. `request` comes with its size in tokens, roughly, and an encrypted one
/// with what opens the reply.
#[cfg(test)]
async fn read_reply(
    (request, size, opener): (reqwest::RequestBuilder, i64, Option<ReplyOpener>),
    provider: &ProviderInstanceConfig,
    model: &str,
    base: &str,
    attempt: u32,
    outcome: &mut TurnOutcome,
    tx: &mpsc::Sender<StreamEvent>,
) -> Result<Reply, http::Failure> {
    read_reply_paced((request, size, opener), provider, model, base, attempt, Duration::ZERO, outcome, tx).await
}

#[allow(clippy::too_many_arguments)]
async fn read_reply_paced(
    (request, size, mut opener): (reqwest::RequestBuilder, i64, Option<ReplyOpener>),
    provider: &ProviderInstanceConfig,
    model: &str,
    base: &str,
    attempt: u32,
    pace: Duration,
    outcome: &mut TurnOutcome,
    tx: &mpsc::Sender<StreamEvent>,
) -> Result<Reply, http::Failure> {
    let name = &provider.display_name;
    let mut reply = Reply::default();
    let sent = http::send(request, name, base, attempt, is_retryable_http_status).await;
    let headers = sent.as_ref().map_or_else(|failure| &failure.headers, |response| response.headers());
    let header = |key: &str| headers.get(key).and_then(|value| value.to_str().ok()).filter(|value| !value.is_empty());
    let fleet_target = header("x-fleet-target").map(String::from);
    let api_base = header("x-litellm-model-api-base").map(String::from);
    if let Some(node) = fleet_target.clone().or_else(|| api_base.as_deref().map(classify_node)) {
        outcome.node = Some(node);
    }
    if fleet_target.is_none() {
        reply.api_base = api_base;
    }
    if provider.id == nbrouter::NBROUTER_PROVIDER_ID {
        outcome.node = nbrouter::parse_nbrouter_headers(headers).provider;
    }
    let _ = tx
        .send(StreamEvent::Meta {
            provider_id: provider.id.clone(),
            model: model.into(),
            node: outcome.node.clone(),
            endpoint: Some(base.into()),
        })
        .await;
    // Never coalesce encrypted/sealed SSE envelopes; unsealed replies coalesce adjacent token chunks.
    let mut events = if opener.is_some() || pace.is_zero() { http::Events::new(sent?) } else { http::Events::of_reply(sent?, pace) };
    let _ = tx.send(StreamEvent::CallStarted { read: size }).await;
    // Only the machine knows why an encrypted reply broke off, so the router charges what it had read. One more try, not ten.
    let costs_again = opener.is_some() && attempt > 0;
    let again = |reply: &Reply| (reply.is_empty() && !costs_again).then(|| http::backoff(attempt));
    loop {
        let event = match events.next().await {
            Ok(Some(event)) => event,
            Ok(None) => break,
            Err(error) => return Err(http::Failure::broken(http::network_error(name, base, &error), again(&reply))),
        };
        let event = match opener.as_mut().map(|opener| opener.piece(&event)) {
            None => event,
            Some(Ok(Some(opened))) => opened,
            Some(Ok(None)) => continue,
            Some(Err(error)) => return Err(http::Failure::broken(format!("{name}: {error} Try again."), None)),
        };
        let error = &event["error"];
        if !error.is_null() {
            let message = format!("{name} stopped the reply: {}.", http::error_detail(&event.to_string()));
            let retry = again(&reply).filter(|_| is_retryable_in_stream_error(error));
            return Err(http::Failure::broken(message, retry));
        }
        reply.take(&event, outcome, tx).await;
    }
    if events.remark() == nbrouter::CUT_NOTICE {
        let message = format!("{name} stopped here because your balance ran out. Add money in your private wallet, then ask it to go on.");
        return Err(http::Failure::broken(message, None));
    }
    // Only the machine's own word counts for an encrypted reply. Anyone on the way can end the stream.
    let whole = opener.map_or(reply.finish_reason.is_some() || events.complete, |opener| opener.complete);
    if !whole {
        return Err(http::Failure::broken(http::connection_broke(name), again(&reply)));
    }
    reply.finish(outcome, tx).await;
    Ok(reply)
}

fn wire_history(req: &ModelRequest, send_images: bool, only_sent: bool) -> Vec<Value> {
    let mut wire = Vec::with_capacity(req.messages.len() + 1);
    let mut room = crate::multimodal::Room::new(only_sent);
    for message in req.messages.iter().rev() {
        let content = if message.role == "user" {
            crate::multimodal::build_openai_user_content(&message.content, send_images, &mut room)
        } else {
            json!(message.content)
        };
        let mut entry = json!({ "role": message.role, "content": content });
        if let Some(id) = &message.tool_call_id {
            entry["tool_call_id"] = json!(id);
        }
        if let Some(calls) = &message.tool_calls {
            entry["tool_calls"] = calls.iter().map(wire_call).collect();
        }
        wire.push(entry);
    }
    if !req.system_prompt.trim().is_empty() {
        wire.push(json!({ "role": "system", "content": req.system_prompt }));
    }
    wire.reverse();
    wire
}

fn wire_call(call: &ToolCallSpec) -> Value {
    // Servers parse the arguments of earlier calls again and fail the whole request on broken JSON.
    let arguments = match serde_json::from_str::<Value>(&call.arguments) {
        Ok(_) => call.arguments.clone(),
        Err(_) if call.arguments.trim().is_empty() => "{}".into(),
        Err(_) => json!({ "invalid_json": call.arguments }).to_string(),
    };
    json!({ "id": call.id, "type": "function", "function": { "name": call.name, "arguments": arguments } })
}

/// Runs a turn against an OpenAI-compatible server: streams each reply, runs the tools it asks for
/// (when `tool_ctx` is given), and goes on until the model is done.
pub async fn run_openai_turn(
    provider: &ProviderInstanceConfig,
    req: ModelRequest,
    tool_ctx: Option<ToolContext>,
    tx: mpsc::Sender<StreamEvent>,
) -> Result<TurnOutcome> {
    let base = base_url(provider)?;
    let url = format!("{base}/chat/completions");
    let api_key = resolve_runtime_api_key(provider);
    let fleet = is_fleet(provider, base);
    let sealed = provider.id == nbrouter::NBROUTER_PROVIDER_ID;
    let about = known(base, &req.model);
    let send_images =
        !fleet || about.map_or_else(|| crate::multimodal::openai_model_supports_vision(&provider.id, &req.model), |about| about.sees);
    let only_sent = crate::tools::only_sent(tool_ctx.as_ref());
    // Reading images and PDFs can take a moment.
    let (req, mut wire_messages) = tokio::task::spawn_blocking(move || {
        let wire = wire_history(&req, send_images, only_sent);
        (req, wire)
    })
    .await?;
    let session_key = req.lane_id.clone().unwrap_or_else(|| format!("{}:{}", req.project_id, req.epoch_id));
    let role = if req.lane_id.is_some() { "worker" } else { "steward" };
    let pace = http::pace_of(&req);

    let mut outcome = TurnOutcome::default();
    if let Some(window) = about.and_then(|about| about.window) {
        outcome.context = Some(ContextSize { window: window as i64, ..Default::default() });
    }
    let started = Instant::now();
    let mut sticky_model: Option<String> = None;
    let mut fallback_model: Option<String> = None;
    let mut fallbacks = match machine_seal::machine(&req.model).filter(|_| sealed) {
        Some(machine) => vec![machine.backup.clone()],
        None => trustedrouter_confidential_fallback_chain(&url, &req.model),
    }
    .into_iter();
    let mut accepted = Accepted {
        effort: if provider.id.contains("gemma4") { String::new() } else { normalize_wire_reasoning_effort(&url, &req.model, &req.effort) },
        without: Vec::new(),
    };
    let mut rounds = ToolRounds::default();
    let mut attempt = 0;

    loop {
        // KV-Cache-Safe Epoch Compaction: stay 100% append-only until unmasked stale tool output
        // accumulates >= 16K chars, then compact once so subsequent turns stay >95% KV prefix hits!
        compact_observations_by_epoch(&mut wire_messages, 4, 1200, 16_000, 48_000);
        // Hundreds of small steps fill the model's window too, and then its reply is cut off.
        if outcome.context.is_some_and(|size| size.window > 0 && size.tokens >= size.window / 5 * 4) {
            shorten_old_steps(&mut wire_messages, 8);
        }

        let model = fallback_model.as_ref().or(sticky_model.as_ref()).unwrap_or(&req.model).clone();
        let mut proof = Ok(());
        if let Some(machine) = machine_seal::machine(&model).filter(|_| sealed) {
            let source = Source { base: base.into(), key: api_key.clone(), name: provider.display_name.clone(), machine };
            let mut waited = false;
            let checked = machine_proof::prove(&source, attempt, async || {
                waited = true;
                outcome.think(&format!("Checking the machines of {model}…\n\n"), &tx).await;
            })
            .await;
            if let (Ok(verdict), true) = (&checked, waited) {
                outcome.think(&format!("{}\n\n", machine_proof::in_words(verdict)), &tx).await;
            }
            proof = checked.map(drop);
        }

        // Build & serialize the request body inside a tight scope so neither the JSON map nor cloned
        // tool schemas remain live in the async state machine across `read_reply_paced(...).await`.
        let (request, sent_keys) = {
            let (mut rest, include_tools, max_tokens, body_bytes, sent_keys, size) =
                build_openai_request_body(provider, &req, base, &url, &model, &accepted, &wire_messages)?;
            let mut request = http::stream_client().post(&url);
            let mut opener = None;
            if sealed && proof.is_ok() {
                rest.insert("messages".into(), json!(wire_messages));
                if include_tools {
                    let sealed_tools: Vec<Value> = req
                        .tools
                        .iter()
                        .map(|tool| {
                            json!({
                                "type": "function",
                                "function": { "name": tool.name, "description": tool.description, "parameters": tool.parameters }
                            })
                        })
                        .collect();
                    rest.insert("tools".into(), json!(sealed_tools));
                }
                match nbrouter::seal_chat(rest, &model) {
                    Ok(chat) => {
                        request = chat.headers.iter().fold(request, |request, (name, value)| request.header(*name, value)).json(&chat.body);
                        opener = Some(chat.opener);
                    }
                    Err(error) => {
                        let message = format!("{}: {error}", provider.display_name);
                        let _ = tx
                            .send(StreamEvent::Error { code: "encryption_unavailable".into(), message: message.clone(), retryable: false })
                            .await;
                        bail!(message);
                    }
                }
            } else {
                request = request.header(reqwest::header::CONTENT_TYPE, "application/json").body(body_bytes);
            }
            if fleet {
                request =
                    request.header("x-fleet-session", &session_key).header("x-fleet-role", role).header("x-fleet-max-tokens", max_tokens);
                if !req.effort.trim().is_empty() {
                    request = request.header("x-fleet-effort", req.effort.trim());
                }
            }
            if let Some(key) = &api_key {
                request = request.bearer_auth(key);
            }
            ((request, size, opener), sent_keys)
        };
        let answer = match proof {
            Ok(()) => read_reply_paced(request, provider, &model, base, attempt, pace, &mut outcome, &tx).await,
            Err(failure) => Err(failure),
        };
        let mut reply = match answer {
            Ok(reply) => reply,
            Err(mut failure) => {
                // The machine refuses a request that seems old, because someone may have recorded it.
                if sealed && failure.status == Some(400) && http::clock_is_off(&failure.headers) {
                    failure.message = "This computer's clock is off. Set the time, then try again.".into();
                }
                // A pinned node that fails gives way to the pool.
                if matches!(failure.status, None | Some(429 | 500..=599)) && failure.can_retry() && sticky_model.take().is_some() {
                    continue;
                }
                if failure.status != Some(429) && http::says_too_long(&failure.body) && make_room(&mut wire_messages) {
                    outcome.think(SHORTENED, &tx).await;
                    continue;
                }
                if accepted.learn(&failure, &sent_keys, &mut wire_messages) {
                    if accepted.without.last() == Some(&"service_tier") {
                        outcome
                            .think(
                                &format!(
                                    "{} has no faster speed for {model} here, so it answers at its usual one.\n\n",
                                    provider.display_name
                                ),
                                &tx,
                            )
                            .await;
                    }
                    continue;
                }
                // The router waited for a silent machine already, and one that got another key can't read us.
                let unproven = sealed && failure.body == machine_proof::UNPROVEN;
                let machine_gone =
                    unproven || sealed && ["machine_silent", "sealed_for_other_machine"].iter().any(|code| failure.body.contains(code));
                // Without the router there is no other machine either.
                let has_backup = fallbacks.len() > 0 && !(sealed && failure.is_unreachable());
                let limit = match has_backup {
                    _ if machine_gone => 0,
                    true => RETRIES_BEFORE_BACKUP,
                    false => http::MAX_RETRIES,
                };
                if failure.wait(&provider.display_name, &mut attempt, limit, &mut outcome, &tx).await {
                    continue;
                }
                if (failure.can_retry() || machine_gone)
                    && has_backup
                    && let Some(next) = fallbacks.next()
                {
                    tracing::warn!(provider = %provider.id, from = %model, to = %next, "failing over to an equally private backup model");
                    outcome.new_paragraph(&tx).await;
                    let why = if unproven { "couldn't prove that it is private" } else { "isn't answering right now" };
                    outcome.say(&format!("{model} {why}, so {next} continues.\n\n"), &tx).await;
                    outcome.keep_reply();
                    outcome.model = Some(next.clone());
                    fallback_model = Some(next);
                    attempt = 0;
                    continue;
                }
                let code = match failure.status {
                    None if failure.is_unreachable() => "endpoint_unreachable",
                    Some(401) => "auth_failed",
                    Some(429) => "rate_limited",
                    Some(400 | 413) if failure.body.to_lowercase().contains("context") => "context_exceeded",
                    Some(500..=599) => "upstream_unavailable",
                    None if unproven => "machine_unproven",
                    // What the message says decides.
                    _ => "http_error",
                };
                let _ = tx
                    .send(StreamEvent::Error { code: code.into(), message: failure.message.clone(), retryable: failure.can_retry() })
                    .await;
                bail!(failure.message);
            }
        };
        attempt = 0;
        // Only when talking to LiteLLM directly: fleet-harness keeps a session on its node by itself.
        if !fleet && sticky_model.is_none() && req.model == "local-coder" {
            sticky_model = reply.api_base.as_deref().and_then(|base| nb_core::fleet().model_node(base)?.route.clone());
        }

        let calls = reply.whole_calls();
        let Some(ctx) = tool_ctx.as_ref().filter(|_| !calls.is_empty()) else {
            // The user may have added something while the reply was streaming.
            if let Some(steer) = take_steering(&req.steering_inbox, &mut outcome, &tx).await {
                if !reply.text.trim().is_empty() {
                    wire_messages.push(json!({ "role": "assistant", "content": reply.text }));
                }
                wire_messages.push(json!({ "role": "user", "content": steer }));
                continue;
            }
            let reason = reply.finish_reason.unwrap_or_else(|| "stop".into());
            if reason == "length" && outcome.context.is_some_and(|size| size.window > 0 && size.tokens >= size.window / 100 * 97) {
                if !make_room(&mut wire_messages) {
                    return Err(http::out_of_room(&provider.display_name, &tx).await);
                }
                if !reply.text.trim().is_empty() {
                    wire_messages.push(json!({ "role": "assistant", "content": reply.text }));
                }
                wire_messages.push(json!({ "role": "user", "content": CUT_OFF }));
                outcome.think(SHORTENED, &tx).await;
                continue;
            }
            match reason.as_str() {
                "length" => {
                    outcome.new_paragraph(&tx).await;
                    outcome.say("The reply was cut off at the model's output limit. Ask it to continue, or raise “Max output tokens” for this model.", &tx).await;
                }
                "content_filter" => {
                    outcome.new_paragraph(&tx).await;
                    outcome.say(&format!("{}'s content filter stopped this reply.", provider.display_name), &tx).await;
                }
                _ => {}
            }
            if accepted.without.contains(&"tools") {
                outcome.new_paragraph(&tx).await;
                outcome
                    .say(
                        "This model can't use tools, so it can't read files or run commands. Choose another one to work on your project.",
                        &tx,
                    )
                    .await;
            }
            // Ollama answers on plain HTTP, on this computer or one nearby.
            if !fleet
                && base.starts_with("http://")
                && let Some(window) = ollama_window(base, &model).await
            {
                KNOWN.lock().unwrap_or_else(|e| e.into_inner()).entry((base.into(), req.model.clone())).or_default().window = Some(window);
                outcome.context.get_or_insert_default().window = window as i64;
                let tools_bytes = serde_json::to_vec(&OpenAiField::Tools(&req.tools)).map_or(0, |v| v.len());
                let instructions = (req.system_prompt.len() + tools_bytes) as u64 / 4;
                if window < instructions * 2 {
                    outcome.new_paragraph(&tx).await;
                    outcome.say(&format!("Ollama gives this model room for only {window} tokens, and NB Code's instructions alone take about {instructions}. It may miss part of what you ask. In Ollama's settings, raise the context length to 64K, or as far as your computer's memory allows, and ask again."), &tx).await;
                }
            }
            outcome.done(&reason, started, &tx).await;
            return Ok(outcome);
        };

        let mut said = json!({
            "role": "assistant",
            "content": if reply.text.is_empty() { Value::Null } else { json!(reply.text) },
            "tool_calls": calls.iter().map(wire_call).collect::<Vec<_>>()
        });
        // DeepSeek and others refuse the next request of a tool round when its reasoning is missing.
        if !fleet && let Some(field) = reply.reasoning_field {
            said[field] = json!(reply.reasoning);
        }
        wire_messages.push(said);
        let round = rounds.run(ctx, calls, &req.steering_inbox, &mut outcome, &tx).await;
        if let Some(reason) = round.ended {
            outcome.done(reason, started, &tx).await;
            return Ok(outcome);
        }
        // A tool's result can't hold a picture here, so an answer that has some follows it once more as a message.
        let mut room = crate::multimodal::Room::new(only_sent);
        let answers =
            round.results.iter().map(|done| &done.output).filter(|output| crate::multimodal::is_answer_with_media(output, only_sent));
        let answers: Vec<_> = answers.map(|output| crate::multimodal::build_openai_user_content(output, send_images, &mut room)).collect();
        wire_messages
            .extend(round.results.into_iter().map(|done| json!({ "role": "tool", "tool_call_id": done.call_id, "content": done.output })));
        wire_messages.extend(answers.into_iter().map(|content| json!({ "role": "user", "content": content })));
        wire_messages.extend(round.follow_up.into_iter().map(|text| json!({ "role": "user", "content": text })));
    }
}

/// Stays 100% append-only (preserving llama.cpp / muse-inference KV prefix cache >95% hit rate)
/// until either unmasked stale tool output reaches `stale_budget_chars` (16K) or total message
/// chars reach `total_budget_chars` (48K), then compacts all stale large tool outputs once.
fn compact_observations_by_epoch(
    messages: &mut [Value],
    keep_recent: usize,
    threshold_chars: usize,
    stale_budget_chars: usize,
    total_budget_chars: usize,
) -> bool {
    let tool_indices: Vec<usize> =
        messages.iter().enumerate().filter_map(|(i, m)| (m.get("role").and_then(|r| r.as_str()) == Some("tool")).then_some(i)).collect();
    if tool_indices.len() <= keep_recent {
        return false;
    }
    let mask_upto = tool_indices.len() - keep_recent;
    let stale_chars: usize = tool_indices[..mask_upto]
        .iter()
        .filter_map(|&idx| messages[idx].get("content").and_then(|c| c.as_str()))
        .filter(|s| s.len() > threshold_chars && !s.starts_with("[NB Observation Masked"))
        .map(str::len)
        .sum();
    if stale_chars == 0 {
        return false;
    }
    let total_chars: usize = messages.iter().filter_map(|m| m.get("content").and_then(|c| c.as_str())).map(str::len).sum();
    // Stay strictly append-only until unmasked stale tool outputs cross stale_budget_chars
    // (or exceed half the budget when total context is already large) — prevents thrashing
    // the KV prefix on EVERY single tool round once total context passes total_budget_chars!
    let effective_budget =
        if total_chars >= total_budget_chars { (stale_budget_chars / 2).max(threshold_chars * 2) } else { stale_budget_chars };
    if stale_chars < effective_budget {
        return false;
    }
    mask_stale_tool_observations(messages, keep_recent, threshold_chars);
    true
}

/// Shortens the arguments of a call to at most `limit`. Broken JSON makes servers refuse every later request.
fn shorten_call(arguments: &str, limit: usize) -> String {
    let short = nb_core::clip_arguments(arguments, limit);
    if serde_json::from_str::<Value>(&short).is_ok() {
        return short;
    }
    json!({ "shortened": nb_core::clip(arguments, limit / 4) }).to_string()
}

/// Told to the person, and to the model whose reply ended in the middle.
const SHORTENED: &str = "\n\nThe work got longer than the model can read at once, so NB Code shortened what older steps had printed.\n\n";
const CUT_OFF: &str = "[System: Your reply ended because the conversation filled your context window. What older steps printed is shortened now. Go on exactly where you stopped.]";

/// Shortens older steps, and with each call more of them. `false` when nothing is left to shorten.
fn make_room(messages: &mut [Value]) -> bool {
    let length = |messages: &[Value]| messages.iter().map(|message| message.to_string().len()).sum::<usize>();
    let before = length(messages);
    [8, 2, 0].into_iter().any(|keep_recent| {
        shorten_old_steps(messages, keep_recent);
        length(messages) < before
    })
}

/// Leaves of all steps but the newest which tool ran, on what, and how its answer began and ended.
fn shorten_old_steps(messages: &mut [Value], keep_recent: usize) {
    const KEPT: usize = 300;
    let steps: Vec<usize> = messages.iter().enumerate().filter(|(_, message)| message["role"] == "tool").map(|(at, _)| at).collect();
    let Some(old) = steps.len().checked_sub(keep_recent + 1).map(|last| steps[last]) else {
        return;
    };
    for message in &mut messages[..=old] {
        if message["role"] == "tool" {
            // One that was shortened already is a little longer than what is kept.
            if let Some(answer) = message["content"].as_str().filter(|answer| answer.chars().count() > KEPT * 2) {
                message["content"] = json!(nb_core::clip(answer, KEPT));
            }
        } else if let Some(calls) = message.get_mut("tool_calls").and_then(Value::as_array_mut) {
            for arguments in calls.iter_mut().filter_map(|call| call.pointer_mut("/function/arguments")) {
                if let Some(text) = arguments.as_str().filter(|text| text.chars().count() > KEPT * 2) {
                    *arguments = json!(shorten_call(text, KEPT * 2));
                }
            }
        }
    }
}

fn mask_stale_tool_observations(messages: &mut [Value], keep_recent: usize, threshold_chars: usize) {
    let tool_indices: Vec<usize> =
        messages.iter().enumerate().filter_map(|(i, m)| (m.get("role").and_then(|r| r.as_str()) == Some("tool")).then_some(i)).collect();
    if tool_indices.len() <= keep_recent {
        return;
    }
    let mask_upto = tool_indices.len() - keep_recent;
    for &idx in &tool_indices[..mask_upto] {
        if let Some(content) = messages[idx].get("content").and_then(|c| c.as_str())
            && content.len() > threshold_chars
            && !content.starts_with("[NB Observation Masked")
        {
            let first_line = content.lines().next().unwrap_or("").chars().take(120).collect::<String>();
            let stub = format!(
                "[NB Observation Masked — {} chars omitted to preserve attention; preview: `{}` — re-read file if needed]",
                content.len(),
                first_line
            );
            messages[idx]["content"] = json!(stub);
        }
    }
}

fn classify_node(api_base: &str) -> String {
    fleet().model_node(api_base).map_or(api_base, |node| node.name.as_str()).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::tests::noted;

    #[test]
    fn lazy_sweep_masks_only_stale_large_tool_outputs() {
        let big = "x".repeat(2000);
        let mut msgs = vec![
            json!({"role": "system", "content": "sys"}),
            json!({"role": "tool", "tool_call_id": "1", "content": big}),
            json!({"role": "tool", "tool_call_id": "2", "content": "short"}),
            json!({"role": "tool", "tool_call_id": "3", "content": big}),
            json!({"role": "tool", "tool_call_id": "4", "content": big}),
            json!({"role": "tool", "tool_call_id": "5", "content": big}),
            json!({"role": "tool", "tool_call_id": "6", "content": big}),
        ];
        mask_stale_tool_observations(&mut msgs, 4, 1200);
        assert!(msgs[1]["content"].as_str().unwrap().starts_with("[NB Observation Masked"));
        assert_eq!(msgs[2]["content"].as_str().unwrap(), "short");
        assert_eq!(msgs[3]["content"].as_str().unwrap().len(), 2000);
        assert_eq!(msgs[6]["content"].as_str().unwrap().len(), 2000);

        // Epoch compaction stays append-only below 16K stale / 48K total to preserve KV prefix cache
        let small_big = "y".repeat(2000);
        let mut epoch_msgs = vec![
            json!({"role": "tool", "tool_call_id": "a", "content": small_big}),
            json!({"role": "tool", "tool_call_id": "b", "content": small_big}),
            json!({"role": "tool", "tool_call_id": "c", "content": small_big}),
            json!({"role": "tool", "tool_call_id": "d", "content": small_big}),
            json!({"role": "tool", "tool_call_id": "e", "content": small_big}),
        ];
        assert!(!compact_observations_by_epoch(&mut epoch_msgs, 4, 1200, 16_000, 48_000));
        assert_eq!(epoch_msgs[0]["content"].as_str().unwrap().len(), 2000);
        // Once stale exceeds 16K, compacts in one epoch batch
        epoch_msgs[0]["content"] = json!("z".repeat(17_000));
        assert!(compact_observations_by_epoch(&mut epoch_msgs, 4, 1200, 16_000, 48_000));
        assert!(epoch_msgs[0]["content"].as_str().unwrap().starts_with("[NB Observation Masked"));
    }

    #[tokio::test]
    async fn a_glm_plan_from_older_settings_is_refused_before_anything_is_sent() {
        for (driver, address) in [
            ("open_ai_compat", "https://api.z.ai/api/coding/paas/v4"),
            ("open_ai_compat", "http://open.bigmodel.cn/api/coding/paas/v4"),
            ("anthropic_api", "https://api.z.ai/api/anthropic"),
        ] {
            let provider: ProviderInstanceConfig = serde_json::from_value(json!({
                "id": "mine", "display_name": "Mine", "driver": driver, "enabled": true, "is_open_weight": false,
                "base_url": address, "default_model": "glm-5.4", "allowed_models": [],
            }))
            .unwrap();
            let (tx, _rx) = tokio::sync::mpsc::channel(8);
            let turn = crate::run_provider_turn(&provider, crate::http::fake::request("glm-5.4", "hello"), None, tx).await.map(|_| ());
            let listed = match driver {
                "anthropic_api" => crate::discover_anthropic_models(&provider).await.map(|_| ()),
                _ => discover_openai_models(&provider).await.map(|_| ()),
            };
            for refused in [turn, listed] {
                assert!(refused.unwrap_err().to_string().contains("only works through Claude Code"), "{driver} {address}");
            }
        }
    }

    fn stub_provider(id: &str, base_url: &str, tier: &str, is_open_weight: bool) -> ProviderInstanceConfig {
        ProviderInstanceConfig {
            id: id.into(),
            display_name: id.into(),
            driver: nb_core::ProviderDriverKind::OpenAiCompat,
            enabled: true,
            is_open_weight,
            provider_tier: tier.into(),
            base_url: Some(base_url.into()),
            binary_path: None,
            home_path: None,
            api_key_ref: None,
            default_model: "local-coder".into(),
            allowed_models: vec![],
            extra_body: None,
        }
    }

    #[test]
    fn custom_max_output_tokens_local_and_trustedrouter_contract() {
        let local = stub_provider("fleet-local", "http://127.0.0.1:4100/v1", "local", true);
        let tr = stub_provider("fleet-trustedrouter", "https://api.trustedrouter.ai/v1", "open_router", true);

        // 1. Local Cluster + Unlimited (None) strips stale max_tokens and sends unlimited header
        let mut body = serde_json::Map::new();
        body.insert("max_tokens".into(), json!(2048));
        let hdr = apply_max_output_tokens(&mut body, &local, None);
        assert_eq!(hdr, "unlimited");
        assert!(!body.contains_key("max_tokens"), "local unlimited must omit max_tokens");

        // 2. Local Cluster + Custom (16384) sets exact body max_tokens and header
        let mut body = serde_json::Map::new();
        let hdr = apply_max_output_tokens(&mut body, &local, Some(16384));
        assert_eq!(hdr, "16384");
        assert_eq!(body.get("max_tokens").and_then(|v| v.as_u64()), Some(16384));

        // 3. Sub-minimum positive value clamps safely to 64; 0 treats as unlimited
        let mut body = serde_json::Map::new();
        let hdr = apply_max_output_tokens(&mut body, &local, Some(12));
        assert_eq!(hdr, "64");
        assert_eq!(body.get("max_tokens").and_then(|v| v.as_u64()), Some(64));

        let mut body = serde_json::Map::new();
        body.insert("max_tokens".into(), json!(4096));
        let hdr = apply_max_output_tokens(&mut body, &local, Some(0));
        assert_eq!(hdr, "unlimited");
        assert!(!body.contains_key("max_tokens"));

        // 4. Direct TrustedRouter + Unlimited expands to full 131072 window (overriding silent 512 default)
        let mut body = serde_json::Map::new();
        let hdr = apply_max_output_tokens(&mut body, &tr, None);
        assert_eq!(hdr, "unlimited");
        assert_eq!(body.get("max_tokens").and_then(|v| v.as_u64()), Some(131072));

        // 5. Direct TrustedRouter + Custom (8192) overrides full window with user cap
        let mut body = serde_json::Map::new();
        body.insert("max_tokens".into(), json!(131072));
        let hdr = apply_max_output_tokens(&mut body, &tr, Some(8192));
        assert_eq!(hdr, "8192");
        assert_eq!(body.get("max_tokens").and_then(|v| v.as_u64()), Some(8192));
    }

    #[test]
    fn cache_prompt_only_sent_to_local_llama_targets() {
        let local = stub_provider("fleet-local", "http://127.0.0.1:4100/v1", "local", true);
        let tr = stub_provider("fleet-trustedrouter", "https://api.confidential.trustedrouter.com/v1", "open_router", true);
        let or = stub_provider("openrouter", "https://openrouter.ai/api/v1", "open_router", true);

        assert!(should_send_cache_prompt(&local, "local-coder"));
        assert!(should_send_cache_prompt(&local, "local-auto"));
        assert!(!should_send_cache_prompt(&local, "open-router"));
        assert!(!should_send_cache_prompt(&local, "remote"));
        assert!(!should_send_cache_prompt(&tr, "benthecarman/deepseek-v4.1-flash-1214-uncensored"));
        assert!(!should_send_cache_prompt(&or, "deepseek/deepseek-r1"));
    }

    #[tokio::test]
    async fn live_steering_injects_without_losing_task_or_context() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let inbox = new_steering_inbox();
        let inbox_srv = inbox.clone();

        let server = tokio::spawn(async move {
            let mut captured_bodies: Vec<String> = Vec::new();
            for round in 0..2 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut raw = Vec::new();
                let mut tmp = [0u8; 4096];
                let mut content_len = 0usize;
                let mut header_end = 0usize;
                loop {
                    let n = sock.read(&mut tmp).await.unwrap();
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&tmp[..n]);
                    if header_end == 0
                        && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        header_end = pos + 4;
                        let hdr = String::from_utf8_lossy(&raw[..header_end]);
                        for line in hdr.lines() {
                            if let Some((k, v)) = line.split_once(':')
                                && k.eq_ignore_ascii_case("content-length")
                            {
                                content_len = v.trim().parse().unwrap_or(0);
                            }
                        }
                    }
                    if header_end > 0 && raw.len() >= header_end + content_len {
                        break;
                    }
                }
                let body = String::from_utf8_lossy(&raw[header_end..]).to_string();
                captured_bodies.push(body);

                let sse = if round == 0 {
                    // Simulate user steering right while round 0 is streaming!
                    inbox_srv.lock().unwrap().push("m1", "Keep the task and also include STEER_OK".into());
                    concat!(
                        "data: {\"choices\":[{\"delta\":{\"content\":\"Step 1 done.\"},\"finish_reason\":null}]}\n\n",
                        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                        "data: [DONE]\n\n"
                    )
                } else {
                    concat!(
                        "data: {\"choices\":[{\"delta\":{\"content\":\" Applied STEER_OK cleanly.\"},\"finish_reason\":null}]}\n\n",
                        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                        "data: [DONE]\n\n"
                    )
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    sse.len(),
                    sse
                );
                sock.write_all(resp.as_bytes()).await.unwrap();
            }
            captured_bodies
        });

        let prov = stub_provider("fleet-local", &format!("http://{addr}/v1"), "local", true);
        let req = ModelRequest {
            project_id: "p1".into(),
            epoch_id: "e1".into(),
            lane_id: None,
            cwd: "/tmp".into(),
            model: "local-coder".into(),
            effort: "low".into(),
            mode: Default::default(),
            speed: String::new(),
            agent_mode: String::new(),
            system_prompt: "You are helpful.".into(),
            messages: vec![ChatMessage {
                role: "user".into(),
                content: "Original task ALPHA".into(),
                reasoning: None,
                tool_calls: None,
                tool_call_id: None,
            }],
            tools: vec![],
            extra_body: None,
            max_output_tokens: None,
            context_window_override: None,
            resume_session_id: None,
            steering_inbox: Some(inbox),
            goal: None,
            goes_on: false,
        };

        let (tx, mut rx) = mpsc::channel(64);
        let outcome = run_openai_turn(&prov, req, None, tx).await.unwrap();
        let bodies = server.await.unwrap();
        assert_eq!(bodies.len(), 2, "must continue in-loop after live steer");
        assert!(bodies[1].contains("Original task ALPHA"), "round 2 must retain original task");
        assert!(bodies[1].contains("Step 1 done."), "round 2 must retain round 1 assistant context");
        assert!(bodies[1].contains("Keep the task and also include STEER_OK"), "round 2 must include live injected steer");
        assert!(outcome.assistant_text.contains("Step 1 done."));
        assert!(outcome.assistant_text.contains("STEER_OK"));

        let mut saw_steer_ev = false;
        while let Ok(ev) = rx.try_recv() {
            saw_steer_ev |= matches!(ev, StreamEvent::SteerApplied { messages: 1 });
        }
        assert!(saw_steer_ev, "must emit StreamEvent::SteerApplied");
    }

    async fn read_http_request_body(sock: &mut tokio::net::TcpStream) -> String {
        use tokio::io::AsyncReadExt;
        let mut raw = Vec::new();
        let mut tmp = [0u8; 4096];
        let mut content_len = 0usize;
        let mut header_end = 0usize;
        loop {
            let n = sock.read(&mut tmp).await.unwrap();
            if n == 0 {
                break;
            }
            raw.extend_from_slice(&tmp[..n]);
            if header_end == 0
                && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
            {
                header_end = pos + 4;
                let hdr = String::from_utf8_lossy(&raw[..header_end]);
                for line in hdr.lines() {
                    if let Some((k, v)) = line.split_once(':')
                        && k.eq_ignore_ascii_case("content-length")
                    {
                        content_len = v.trim().parse().unwrap_or(0);
                    }
                }
            }
            if header_end > 0 && raw.len() >= header_end + content_len {
                break;
            }
        }
        String::from_utf8_lossy(&raw[header_end..]).to_string()
    }

    #[tokio::test]
    async fn retries_trustedrouter_502_provider_error_and_succeeds() {
        use tokio::io::AsyncWriteExt;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let mut bodies = Vec::new();
            for attempt in 0..3 {
                let (mut sock, _) = listener.accept().await.unwrap();
                bodies.push(read_http_request_body(&mut sock).await);
                if attempt < 2 {
                    let err = r#"{"error":{"code":null,"message":"provider error","param":null,"source":"provider","status":502,"type":"provider_error"}}"#;
                    let resp = format!(
                        "HTTP/1.1 502 Bad Gateway\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        err.len(),
                        err
                    );
                    sock.write_all(resp.as_bytes()).await.unwrap();
                } else {
                    let sse = concat!(
                        "data: {\"choices\":[{\"delta\":{\"content\":\"RECOVERED_AFTER_502\"},\"finish_reason\":null}]}\n\n",
                        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                        "data: [DONE]\n\n"
                    );
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        sse.len(),
                        sse
                    );
                    sock.write_all(resp.as_bytes()).await.unwrap();
                }
            }
            bodies
        });

        let prov = stub_provider("fleet-trustedrouter", &format!("http://{addr}/v1"), "open_router", true);
        let req = ModelRequest {
            project_id: "p1".into(),
            epoch_id: "e1".into(),
            lane_id: None,
            cwd: "/tmp".into(),
            model: "benthecarman/deepseek-v4.1-flash-1214-uncensored".into(),
            effort: "high".into(),
            mode: Default::default(),
            speed: String::new(),
            agent_mode: String::new(),
            system_prompt: String::new(),
            messages: vec![ChatMessage {
                role: "user".into(),
                content: "ping".into(),
                reasoning: None,
                tool_calls: None,
                tool_call_id: None,
            }],
            tools: vec![],
            extra_body: Some(json!({
                "provider": { "min_privacy": "confidential", "zdr": true, "allow_fallbacks": false }
            })),
            max_output_tokens: None,
            context_window_override: None,
            resume_session_id: None,
            steering_inbox: None,
            goal: None,
            goes_on: false,
        };

        let (tx, mut rx) = mpsc::channel(32);
        let outcome = run_openai_turn(&prov, req, None, tx).await.unwrap();
        let bodies = server.await.unwrap();
        assert_eq!(bodies.len(), 3, "must retry twice after 502 and succeed on attempt 3");
        assert!(bodies[2].contains("\"min_privacy\":\"confidential\""));
        assert!(bodies[2].contains("\"zdr\":true"));
        assert!(bodies[2].contains("\"allow_fallbacks\":false"));
        assert!(outcome.assistant_text.contains("RECOVERED_AFTER_502"));
        while let Ok(ev) = rx.try_recv() {
            assert!(!matches!(ev, StreamEvent::Error { .. }), "must not emit StreamEvent::Error on recovered 502");
        }
    }

    #[tokio::test]
    async fn fails_immediately_on_non_retryable_400_and_budget_429() {
        use tokio::io::AsyncWriteExt;

        assert!(!is_retryable_http_status(400, "invalid request"));
        assert!(!is_retryable_http_status(429, "TrustedRouter monthly budget reached: $50.00 of $50.00"));
        assert!(is_retryable_http_status(429, "rate limit exceeded, retry shortly"));
        assert!(is_retryable_http_status(502, r#"{"error":{"type":"provider_error"}}"#));
        assert!(is_retryable_http_status(500, r#"{"error":{"type":"provider_error"}}"#));
        assert!(!is_retryable_http_status(500, "schema assertion failed"));

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let _ = read_http_request_body(&mut sock).await;
            let err = r#"{"error":{"message":"TrustedRouter monthly budget reached"}}"#;
            let resp = format!(
                "HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                err.len(),
                err
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
        });

        let prov = stub_provider("fleet-trustedrouter", &format!("http://{addr}/v1"), "open_router", true);
        let req = ModelRequest {
            project_id: "p1".into(),
            epoch_id: "e1".into(),
            lane_id: None,
            cwd: "/tmp".into(),
            model: "benthecarman/deepseek-v4.1-flash-1214-uncensored".into(),
            effort: "low".into(),
            mode: Default::default(),
            speed: String::new(),
            agent_mode: String::new(),
            system_prompt: String::new(),
            messages: vec![ChatMessage {
                role: "user".into(),
                content: "ping".into(),
                reasoning: None,
                tool_calls: None,
                tool_call_id: None,
            }],
            tools: vec![],
            extra_body: None,
            max_output_tokens: None,
            context_window_override: None,
            resume_session_id: None,
            steering_inbox: None,
            goal: None,
            goes_on: false,
        };
        let (tx, _rx) = mpsc::channel(16);
        let res = run_openai_turn(&prov, req, None, tx).await;
        assert!(res.is_err());
        server.await.unwrap();
    }

    #[tokio::test]
    async fn retries_in_stream_provider_error_before_output_only() {
        use tokio::io::AsyncWriteExt;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for attempt in 0..2 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let _ = read_http_request_body(&mut sock).await;
                let sse = if attempt == 0 {
                    "data: {\"error\":{\"status\":502,\"type\":\"provider_error\",\"message\":\"provider error\"}}\n\n"
                } else {
                    concat!(
                        "data: {\"choices\":[{\"delta\":{\"content\":\"SSE_RETRY_OK\"},\"finish_reason\":null}]}\n\n",
                        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                        "data: [DONE]\n\n"
                    )
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    sse.len(),
                    sse
                );
                sock.write_all(resp.as_bytes()).await.unwrap();
            }
        });

        let prov = stub_provider("fleet-trustedrouter", &format!("http://{addr}/v1"), "open_router", true);
        let req = ModelRequest {
            project_id: "p1".into(),
            epoch_id: "e1".into(),
            lane_id: None,
            cwd: "/tmp".into(),
            model: "benthecarman/deepseek-v4.1-flash-1214-uncensored".into(),
            effort: "low".into(),
            mode: Default::default(),
            speed: String::new(),
            agent_mode: String::new(),
            system_prompt: String::new(),
            messages: vec![ChatMessage {
                role: "user".into(),
                content: "ping".into(),
                reasoning: None,
                tool_calls: None,
                tool_call_id: None,
            }],
            tools: vec![],
            extra_body: None,
            max_output_tokens: None,
            context_window_override: None,
            resume_session_id: None,
            steering_inbox: None,
            goal: None,
            goes_on: false,
        };
        let (tx, mut rx) = mpsc::channel(16);
        let outcome = run_openai_turn(&prov, req, None, tx).await.unwrap();
        server.await.unwrap();
        assert_eq!(outcome.assistant_text, "SSE_RETRY_OK");
        while let Ok(ev) = rx.try_recv() {
            assert!(!matches!(ev, StreamEvent::Error { .. }));
        }
    }

    #[test]
    fn normalizes_turbo_max_ultra_efforts_safely_for_external_routers_and_local_harness() {
        assert_eq!(normalize_wire_reasoning_effort("https://confidential.trustedrouter.com/v1/chat/completions", "m", "turbo"), "low");
        assert_eq!(normalize_wire_reasoning_effort("https://confidential.trustedrouter.com/v1/chat/completions", "m", "max"), "xhigh");
        assert_eq!(normalize_wire_reasoning_effort("https://confidential.trustedrouter.com/v1/chat/completions", "m", "ultra"), "xhigh");
        assert_eq!(normalize_wire_reasoning_effort("https://confidential.trustedrouter.com/v1/chat/completions", "m", "high"), "high");
        assert_eq!(normalize_wire_reasoning_effort("http://127.0.0.1:4100/v1/chat/completions", "m", "turbo"), "turbo");
        assert_eq!(normalize_wire_reasoning_effort("http://127.0.0.1:4100/v1/chat/completions", "m", "ultra"), "ultra");
        for (model, asked, sent) in [
            ("glm-5.4", "medium", "high"),
            ("glm-5.4", "xhigh", "max"),
            ("glm-5.4", "persistent", "max"),
            ("glm-5.4", "low", "low"),
            ("glm-5.4", "", ""),
        ] {
            assert_eq!(normalize_wire_reasoning_effort("https://api.z.ai/api/paas/v4/chat/completions", model, asked), sent);
        }
        let kimi = "https://api.moonshot.ai/v1/chat/completions";
        assert_eq!(normalize_wire_reasoning_effort(kimi, "kimi-k3.1-pro", "xhigh"), "max");
        assert_eq!(normalize_wire_reasoning_effort(kimi, "kimi-k3.2-flash", "medium"), "medium");
    }

    #[tokio::test]
    async fn executes_more_than_48_tool_rounds_without_round_cap() {
        use tokio::io::AsyncWriteExt;

        const TOOL_ROUNDS: usize = 52;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for round in 0..=TOOL_ROUNDS {
                let (mut sock, _) = listener.accept().await.unwrap();
                let _ = read_http_request_body(&mut sock).await;
                let sse = if round < TOOL_ROUNDS {
                    let args = json!({}).to_string();
                    let ev = json!({
                        "choices": [{
                            "delta": {
                                "tool_calls": [{
                                    "index": 0,
                                    "id": format!("call_{round}"),
                                    "type": "function",
                                    "function": {
                                        "name": "list_subagents",
                                        "arguments": args
                                    }
                                }]
                            },
                            "finish_reason": null
                        }]
                    });
                    format!("data: {ev}\n\ndata: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"tool_calls\"}}]}}\n\ndata: [DONE]\n\n")
                } else {
                    concat!(
                        "data: {\"choices\":[{\"delta\":{\"content\":\"ALL_52_ROUNDS_DONE\"},\"finish_reason\":null}]}\n\n",
                        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                        "data: [DONE]\n\n"
                    )
                    .to_string()
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    sse.len(),
                    sse
                );
                sock.write_all(resp.as_bytes()).await.unwrap();
            }
        });

        let prov = stub_provider("fleet-local", &format!("http://{addr}/v1"), "local", true);
        let ctx = ToolContext {
            project_id: "p1".into(),
            epoch_id: "e1".into(),
            thread_id: None,
            lane_id: None,
            workspace_root: "/tmp".into(),
            capabilities: nb_core::CapabilitySet {
                can_read_files: true,
                can_write_files: false,
                can_run_shell: false,
                can_run_mutating_shell: false,
                can_web_search: false,
                can_dispatch_subagents: true,
                can_desktop_input: false,
                requires_worktree: false,
                requires_observation_binding: false,
                requires_evidence_gate: false,
            },
            store: nb_core::Store::open_in_memory().unwrap(),
            obsidian: None,
            repowise: nb_context::RepowiseBridge::discover(),
            spawn_lane: None,
            cancel_lane: None,
            merge_lane: None,
            ask_user: None,
            browser: None,
            computer: None,
            mcp: None,
            repo_slug: None,
            team_policy: nb_core::TeamCollisionPolicy::Advisory,
            autonomy_policy: nb_core::AutonomyPolicy::FullBypass,
            sandbox_mode: nb_core::SandboxMode::Off,
            turn_mode: nb_core::TurnMode::Build,
            seal: None,
            away: None,
            diagnostics: None,
        };
        let req = ModelRequest {
            project_id: "p1".into(),
            epoch_id: "e1".into(),
            lane_id: None,
            cwd: "/tmp".into(),
            model: "local-coder".into(),
            effort: "low".into(),
            mode: Default::default(),
            speed: String::new(),
            agent_mode: String::new(),
            system_prompt: String::new(),
            messages: vec![ChatMessage {
                role: "user".into(),
                content: "run 52 tool cycles".into(),
                reasoning: None,
                tool_calls: None,
                tool_call_id: None,
            }],
            tools: vec![std::sync::Arc::new(ToolDef {
                name: "list_subagents".into(),
                description: "List subagents".into(),
                parameters: json!({ "type": "object" }),
            })],
            extra_body: None,
            max_output_tokens: None,
            context_window_override: None,
            resume_session_id: None,
            steering_inbox: None,
            goal: None,
            goes_on: false,
        };
        let (tx, mut rx) = mpsc::channel(256);
        let drain = tokio::spawn(async move { while rx.recv().await.is_some() {} });
        let outcome = run_openai_turn(&prov, req, Some(ctx), tx).await.unwrap();
        let _ = drain.await;
        server.await.unwrap();
        assert_eq!(outcome.tool_trace.len(), TOOL_ROUNDS);
        assert!(outcome.tool_trace.iter().all(|t| t["is_error"] == false));
        assert_eq!(outcome.finish_reason, "stop");
        assert_eq!(outcome.assistant_text, "ALL_52_ROUNDS_DONE");
    }

    #[test]
    fn confidential_trustedrouter_locks_privacy_and_builds_fallback_chain() {
        let mut body = serde_json::Map::new();
        body.insert("provider".into(), json!({ "min_privacy": "standard", "zdr": false, "allow_fallbacks": false }));
        enforce_confidential_trustedrouter_policy(&mut body, "https://api.confidential.trustedrouter.com/v1/chat/completions");
        assert_eq!(body.get("provider").unwrap(), &json!({ "min_privacy": "confidential", "zdr": true, "allow_fallbacks": true }));

        let chain = trustedrouter_confidential_fallback_chain(
            "https://api.confidential.trustedrouter.com/v1/chat/completions",
            "benthecarman/deepseek-v4.1-flash-1214-uncensored",
        );
        assert_eq!(chain, vec!["deepseek/deepseek-v4.1-flash", "deepseek/deepseek-v4.1-flash-1017", "z-ai/glm-5.3-flash",]);
        assert!(trustedrouter_confidential_fallback_chain("http://127.0.0.1:4100/v1/chat/completions", "local-coder").is_empty());
    }

    use crate::http::fake;

    async fn turn(answers: Vec<String>, change: impl FnOnce(&mut ModelRequest)) -> (Result<TurnOutcome>, Vec<Value>, Vec<StreamEvent>) {
        let count = answers.len();
        let (url, asked) = fake::server(answers).await;
        let provider = stub_provider("custom-server", &url, "custom", false);
        let mut request = fake::request("some-model", "ping");
        change(&mut request);
        let ctx = (!request.tools.is_empty()).then(|| {
            let mut ctx = crate::permission::tests::turn(nb_core::AutonomyPolicy::FullBypass, None).0;
            ctx.capabilities.can_dispatch_subagents = true;
            ctx
        });
        let (tx, mut rx) = mpsc::channel(256);
        let outcome = run_openai_turn(&provider, request, ctx, tx).await;
        let mut events = Vec::new();
        while let Ok(event) = rx.try_recv() {
            events.push(event);
        }
        // Dropping the server when it still waits would hide a request that was never made.
        let asked = tokio::time::timeout(Duration::from_secs(20), asked)
            .await
            .unwrap_or_else(|_| panic!("fewer than {count} requests: {:?}", outcome.as_ref().map(|turn| &turn.assistant_text)));
        (outcome, asked.unwrap().into_iter().map(|(_, body)| body).collect(), events)
    }

    fn says(text: &str, finish: Option<&str>) -> Value {
        json!({ "choices": [{ "delta": { "content": text }, "finish_reason": finish }] })
    }

    fn calls(parts: Value) -> Value {
        json!({ "choices": [{ "delta": { "tool_calls": parts } }] })
    }

    /// Names, summaries, commit messages and reviews quote what others wrote.
    #[tokio::test]
    async fn a_single_question_has_no_tools_even_when_it_names_some() {
        let of_claude = [
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "Hello" } }),
            json!({ "type": "message_delta", "delta": { "stop_reason": "end_turn" }, "usage": { "output_tokens": 1 } }),
            json!({ "type": "message_stop" }),
        ];
        for (driver, answers) in [
            (nb_core::ProviderDriverKind::OpenAiCompat, vec![fake::whole_stream(&[says("Hello", Some("stop"))])]),
            (nb_core::ProviderDriverKind::AnthropicApi, vec![fake::answer(404, "", ""), fake::stream(&of_claude)]),
        ] {
            for in_a_chat in [false, true] {
                let (url, asked) = fake::server(answers.clone()).await;
                let key = Some("env:PATH".into());
                let provider =
                    ProviderInstanceConfig { driver: driver.clone(), api_key_ref: key, ..stub_provider("server", &url, "custom", false) };
                assert!(crate::answers_without_tools(&provider));
                let request = ModelRequest { tools: vec![fake::tool()], ..fake::request("some-model", "Sum this up") };
                let ctx = in_a_chat.then(|| crate::permission::tests::turn(nb_core::AutonomyPolicy::FullBypass, None).0);
                let (tx, _rx) = mpsc::channel(256);
                assert_eq!(crate::run_provider_turn(&provider, request, ctx, tx).await.unwrap().assistant_text, "Hello");
                let asked = tokio::time::timeout(Duration::from_secs(20), asked).await.expect("fewer requests than answers").unwrap();
                assert_eq!(asked.last().unwrap().1["tools"].is_array(), in_a_chat, "{driver:?}: {asked:?}");
            }
        }
    }

    #[tokio::test]
    async fn a_dropped_connection_is_not_a_finished_reply() {
        let (outcome, _, _) = turn(vec![fake::stream(&[says("Half an ans", None)])], |_| {}).await;
        assert_eq!(outcome.unwrap_err().to_string(), "The connection to custom-server broke before the reply was finished. Try again.");
        // Nothing was shown yet, so trying again is safe.
        let (outcome, asked, _) = turn(vec![fake::stream(&[]), fake::whole_stream(&[says("Hello", Some("stop"))])], |_| {}).await;
        assert_eq!((outcome.unwrap().assistant_text.as_str(), asked.len()), ("Hello", 2));
    }

    #[tokio::test]
    async fn narration_between_tools_leaves_the_reply_and_pictures_always_show() {
        let step = |text: &str, id: &str| {
            fake::whole_stream(&[
                says(text, None),
                calls(json!([{ "index": 0, "id": id, "function": { "name": "list_subagents", "arguments": "{}" } }])),
            ])
        };
        let answers = vec![
            step("The page:\n![shot](/tmp/a.png)", "c1"),
            step("Checking it again.", "c2"),
            fake::whole_stream(&[says("It holds.", Some("stop"))]),
        ];
        let (outcome, _, events) = turn(answers, |request| request.tools = vec![fake::tool()]).await;
        let outcome = outcome.unwrap();
        assert_eq!(outcome.assistant_text, "It holds.");
        assert_eq!(noted(&outcome), [(0, "The page:\n![shot](/tmp/a.png)"), (1, "Checking it again.")]);
        assert_eq!(outcome.notes.iter().map(|note| note.report).collect::<Vec<_>>(), [true, false]);
        assert!(events.iter().any(|event| matches!(event, StreamEvent::Note { text, .. } if text.trim() == "Checking it again.")));
    }

    #[tokio::test]
    async fn a_server_that_lacks_a_parameter_still_works() {
        let refuse = |message: &str| fake::answer(400, "", &json!({ "error": { "message": message } }).to_string());
        let answers = vec![
            refuse("Unsupported parameter: 'max_tokens' is not supported with this model. Use 'max_completion_tokens' instead."),
            refuse("Unrecognized request argument supplied: parallel_tool_calls"),
            refuse("invalid reasoning value: 'xhigh' (must be \"high\", \"medium\", \"low\", or \"none\")"),
            refuse("\"gemma3\" does not support thinking"),
            fake::whole_stream(&[says("Hello", Some("stop"))]),
        ];
        let (outcome, asked, _) = turn(answers, |request| {
            request.max_output_tokens = Some(9000);
            request.tools = vec![fake::tool()];
        })
        .await;
        assert_eq!(outcome.unwrap().assistant_text, "Hello");
        assert_eq!(asked[1]["max_completion_tokens"], 9000);
        assert_eq!(asked[1]["max_tokens"], Value::Null);
        assert_eq!(asked[1]["parallel_tool_calls"], true);
        assert_eq!(asked[2]["parallel_tool_calls"], Value::Null);
        assert_eq!(asked[3]["reasoning_effort"], "high");
        assert_eq!(asked[4]["reasoning_effort"], Value::Null);
    }

    #[tokio::test]
    async fn a_faster_speed_is_asked_for_only_where_it_is_sold() {
        let ids = |base: &str, model: &str| speeds(base, model).into_iter().map(|speed| speed.id).collect::<Vec<_>>();
        assert_eq!(ids("https://api.openai.com/v1", "gpt-6.2-astra"), ["fast", "ultrafast"]);
        assert_eq!(ids("https://api.openai.com/v1", "gpt-6.2-mini"), ["fast"]);
        assert!(ids("https://api.openai.com/v1", "gpt-4.1").is_empty());
        assert!(ids("https://api.openai.com.example.net/v1", "gpt-6.2-astra").is_empty());

        let done = || fake::whole_stream(&[says("Hello", Some("stop"))]);
        let chosen = |request: &mut ModelRequest| request.speed = "fast".into();
        let (_, asked, _) = turn(vec![done()], chosen).await;
        assert!(asked[0]["service_tier"].is_null(), "another server doesn't know it");
        let fast = |request: &mut ModelRequest| (request.model, request.speed) = ("gpt-6.2-astra".into(), "fast".into());
        let refusal = r#"{"error":{"message":"Invalid service_tier for this project"}}"#;
        let (outcome, asked, _) = turn(vec![fake::answer(400, "", refusal), done()], fast).await;
        let outcome = outcome.unwrap();
        assert_eq!((&asked[0]["service_tier"], &asked[1]["service_tier"]), (&json!("fast"), &Value::Null));
        assert_eq!(outcome.assistant_text, "Hello");
        assert!(outcome.reasoning_text.contains("no faster speed"), "{}", outcome.reasoning_text);
    }

    #[tokio::test]
    async fn reads_every_way_servers_send_tool_calls() {
        let ways = [
            // Two whole calls that both claim the first place (Gemini).
            vec![calls(json!([
                { "index": 0, "id": "a", "function": { "name": "list_subagents", "arguments": "{}" } },
                { "index": 0, "id": "b", "function": { "name": "list_subagents", "arguments": "{}" } },
            ]))],
            // No index and no id, with the arguments as an object (Ollama's relatives).
            vec![
                calls(json!([{ "function": { "name": "list_subagents", "arguments": {} } }])),
                calls(json!([{ "function": { "name": "list_subagents", "arguments": {} } }])),
            ],
            // A new id and the name again with every piece (older vLLM).
            vec![
                calls(json!([{ "index": 0, "id": "x1", "function": { "name": "list_subagents", "arguments": "" } }])),
                calls(json!([{ "index": 0, "id": "x2", "function": { "arguments": "{" } }])),
                calls(json!([{ "index": 0, "id": "x3", "function": { "arguments": "}" } }])),
                calls(json!([{ "index": 1, "id": "x4", "function": { "name": "list_subagents", "arguments": "{}" } }])),
            ],
        ];
        for (way, mut events) in ways.into_iter().enumerate() {
            events.push(json!({ "error": null, "choices": [{ "delta": {}, "finish_reason": "tool_calls" }] }));
            let answers = vec![fake::whole_stream(&events), fake::whole_stream(&[says("Done", Some("stop"))])];
            let (outcome, asked, events) = turn(answers, |request| request.tools = vec![fake::tool()]).await;
            let outcome = outcome.unwrap();
            assert_eq!(outcome.tool_trace.len(), 2, "way {way}");
            let begun: Vec<_> = events
                .iter()
                .filter_map(|event| match event {
                    StreamEvent::ToolDraft { name } => Some(("draft", name.as_str())),
                    StreamEvent::ToolCall { name, .. } => Some(("call", name.as_str())),
                    _ => None,
                })
                .collect();
            let tool = "list_subagents";
            assert_eq!(begun, [("draft", tool), ("draft", tool), ("call", tool), ("call", tool)], "way {way}");
            assert!(outcome.tool_trace.iter().all(|call| call["is_error"] == false), "way {way}: {:?}", outcome.tool_trace);
            let sent = asked[1]["messages"][1]["tool_calls"].as_array().unwrap();
            assert_ne!(sent[0]["id"], sent[1]["id"], "way {way}");
        }
    }

    #[tokio::test]
    async fn a_picture_in_an_answer_is_shown_to_the_model() {
        let file = fake::sent_picture();
        let ask =
            calls(json!([{ "index": 0, "id": "a", "function": { "name": "ask_user", "arguments": "{\"question\":\"Which header?\"}" } }]));
        let end = json!({ "choices": [{ "delta": {}, "finish_reason": "tool_calls" }] });
        let (url, asked) = fake::server(vec![fake::whole_stream(&[ask, end]), fake::whole_stream(&[says("I see.", Some("stop"))])]).await;
        let answer = format!("This one\n\n![header.png]({})", file.display());
        let mut ctx = crate::permission::tests::turn(nb_core::AutonomyPolicy::FullBypass, Some(&answer)).0;
        ctx.capabilities.can_dispatch_subagents = true;
        let (tx, _rx) = mpsc::channel(256);
        run_openai_turn(&stub_provider("custom-server", &url, "custom", false), fake::request("some-model", "ping"), Some(ctx), tx)
            .await
            .unwrap();
        let messages = asked.await.unwrap()[1].1["messages"].clone();
        let (result, shown) = (&messages[2], &messages[3]);
        assert_eq!((&result["role"], &shown["role"]), (&json!("tool"), &json!("user")), "{messages}");
        assert_eq!(shown["content"][1]["type"], "image_url");
        std::fs::remove_file(file).unwrap();
    }

    #[tokio::test]
    async fn a_call_cut_off_at_the_limit_never_runs() {
        let half = calls(json!([{ "index": 0, "id": "a", "function": { "name": "list_subagents", "arguments": "{\"pa" } }]));
        let end = json!({ "choices": [{ "delta": {}, "finish_reason": "length" }] });
        let (outcome, _, _) =
            turn(vec![fake::whole_stream(&[says("Let me look.", None), half, end])], |request| request.tools = vec![fake::tool()]).await;
        let outcome = outcome.unwrap();
        assert!(outcome.tool_trace.is_empty());
        assert!(outcome.assistant_text.starts_with("Let me look.\n\nThe reply was cut off"), "{}", outcome.assistant_text);
    }

    #[tokio::test]
    async fn thinking_in_the_text_is_kept_out_of_the_reply() {
        let pieces = ["\n<thi", "nk>First ", "I check.</th", "ink>\n\nIt ", "works."];
        let mut events: Vec<Value> = pieces.iter().map(|piece| says(piece, None)).collect();
        events.push(says("", Some("stop")));
        let (outcome, _, _) = turn(vec![fake::whole_stream(&events)], |_| {}).await;
        let outcome = outcome.unwrap();
        assert_eq!((outcome.reasoning_text.as_str(), outcome.assistant_text.as_str()), ("First I check.", "It works."));
        // A reply that only looks like it at first stays whole.
        let (outcome, _, _) = turn(vec![fake::whole_stream(&[says("<", None), says("b>Hi</b>", Some("stop"))])], |_| {}).await;
        assert_eq!(outcome.unwrap().assistant_text, "<b>Hi</b>");
    }

    #[tokio::test]
    async fn counts_repeated_usage_once_and_sends_reasoning_back() {
        let usage = |out: i64| json!({ "prompt_tokens": 100, "completion_tokens": out, "prompt_tokens_details": { "cached_tokens": 80 } });
        let mut call = calls(json!([{ "index": 0, "id": "a", "function": { "name": "list_subagents", "arguments": "{}" } }]));
        call["usage"] = usage(3);
        let first = [
            json!({ "choices": [{ "delta": { "reasoning_content": "Hm." } }], "usage": usage(1) }),
            call,
            json!({ "choices": [{ "delta": {}, "finish_reason": "tool_calls" }], "usage": usage(5) }),
        ];
        let mut last = says("Done", Some("stop"));
        last["usage"] = usage(2);
        let (outcome, asked, _) =
            turn(vec![fake::whole_stream(&first), fake::whole_stream(&[last])], |request| request.tools = vec![fake::tool()]).await;
        let outcome = outcome.unwrap();
        assert_eq!((outcome.prompt_tokens, outcome.completion_tokens, outcome.cached_tokens), (200, 7, 160));
        assert_eq!(asked[1]["messages"][1]["reasoning_content"], "Hm.");
    }

    #[tokio::test]
    async fn a_model_that_refuses_pictures_answers_without_them() {
        let file = fake::sent_picture();
        let answers = vec![
            fake::answer(404, "", r#"{"error":{"message":"No endpoints found that support image input"}}"#),
            fake::whole_stream(&[says("I can't see it.", Some("stop"))]),
        ];
        let path = file.display().to_string();
        let (outcome, asked, _) = turn(answers, |request| request.messages[0].content = format!("What is this? ![x]({path})")).await;
        assert!(outcome.is_ok());
        assert!(asked[0]["messages"][0]["content"].is_array());
        assert!(
            asked[1]["messages"][0]["content"].as_str().unwrap().contains("refused them: No endpoints found that support image input.")
        );
        std::fs::remove_file(file).unwrap();
    }

    #[tokio::test]
    async fn errors_name_the_server_and_the_next_step() {
        let (outcome, _, events) = turn(vec![fake::answer(401, "", r#"{"error":{"message":"Bad key"}}"#)], |_| {}).await;
        assert_eq!(
            outcome.unwrap_err().to_string(),
            "custom-server refused the API key (HTTP 401): Bad key. Check the key in Settings → Providers."
        );
        assert!(events.iter().any(|event| matches!(event, StreamEvent::Error { code, retryable: false, .. } if code == "auth_failed")));
        // Asking us to come back in an hour is an answer, not a reason to wait.
        let (outcome, _, _) = turn(vec![fake::answer(429, "Retry-After: 3600\r\n", r#"{"error":{"message":"Slow down"}}"#)], |_| {}).await;
        assert!(outcome.unwrap_err().to_string().contains("is limiting requests (HTTP 429): Slow down."));

        let provider = stub_provider("Ollama", "http://127.0.0.1:9/v1", "custom", false);
        let (tx, _rx) = mpsc::channel(64);
        let error = run_openai_turn(&provider, fake::request("m", "hi"), None, tx).await.unwrap_err().to_string();
        assert!(error.starts_with("Nothing answers at http://127.0.0.1:9."), "{error}");
    }

    #[tokio::test]
    async fn lists_models_with_only_what_the_server_says() {
        let list = json!({ "data": [
            { "id": "llama3.2:latest", "object": "model" },
            { "id": "text-embedding-3-small" },
            { "id": "openai/gpt-6", "name": "GPT-6", "context_length": 400000, "architecture": { "input_modalities": ["text", "image"] }, "supported_parameters": ["reasoning"] },
        ] });
        let (url, _) = fake::server(vec![fake::answer(200, "", &list.to_string()), fake::answer(404, "", "")]).await;
        let models = discover_openai_models(&stub_provider("custom-server", &url, "custom", false)).await.unwrap();
        assert_eq!(models.len(), 2);
        assert_eq!((models[0].context_window, models[0].reasoning_efforts.len(), models[0].supports_vision), (None, 0, false));
        assert_eq!((models[1].name.as_str(), models[1].context_window, models[1].supports_vision), ("GPT-6", Some(400000), true));
        assert_eq!(models[1].reasoning_efforts, ["low", "medium", "high", "xhigh"]);

        let (url, _) = fake::server(vec![fake::answer(200, "", "<html>Welcome</html>")]).await;
        let error = discover_openai_models(&stub_provider("custom-server", &url, "custom", false)).await.unwrap_err().to_string();
        assert!(error.ends_with("is not a model list. Check the base URL in Settings → Providers."), "{error}");
    }

    #[test]
    fn shortened_calls_stay_valid_json() {
        for size in [0, 150, 250, 400, 900, 20_000] {
            for other in [0, 250, 900, 20_000] {
                let edit = json!({
                    "path": "crates/nb-daemon/src/orchestrator.rs", "expected_sha256": "a".repeat(64),
                    "target": "\"{\n".repeat(size / 3), "replacement": "ü".repeat(other),
                });
                let short = shorten_call(&edit.to_string(), 600);
                let read: Value = serde_json::from_str(&short).unwrap_or_else(|e| panic!("{size} and {other}: {e}: {short}"));
                assert!(short.chars().count() <= 600, "{size} and {other}: {short}");
                assert_eq!(read["path"], edit["path"], "{size} and {other}");
                assert_eq!(shorten_call(&short, 600), short);
            }
        }
        // Nothing in these is long by itself.
        let many = json!({ "lines": (0..900).map(|at| format!("line {at}")).collect::<Vec<_>>() }).to_string();
        let short = shorten_call(&many, 600);
        assert!(serde_json::from_str::<Value>(&short).unwrap()["shortened"].as_str().unwrap().starts_with("{\"lines\":[\"line 0\""));
        assert!(short.chars().count() <= 600);
    }

    #[tokio::test]
    async fn the_automatic_choice_is_as_big_as_the_machines_behind_it() {
        let list = json!({ "data": [{ "id": "local-coder", "context_length": 131_072, "supports_vision": true }, { "id": "qwen3-vl" }, { "id": "other" }] });
        let (url, _) = fake::server(vec![fake::answer(200, "", &list.to_string()), fake::answer(404, "", "")]).await;
        let router = stub_provider("fleet-local", &url, "local", true);
        let models = discover_openai_models(&router).await.unwrap();
        // One the router says nothing about is judged by its name, as a turn does.
        assert_eq!(
            models.iter().map(|one| (one.id.as_str(), one.supports_vision)).collect::<Vec<_>>(),
            [("local-coder", true), ("other", false), ("qwen3-vl", true)]
        );
        assert_eq!(context_window(&router, "local-auto").await, Some(131_072));
        assert!(known(&url, "local-auto").unwrap().sees && known(&url, "somebody-else").is_none());
    }

    #[test]
    fn old_steps_give_way_and_the_newest_stay() {
        let step = |at: usize| {
            let arguments = json!({ "path": format!("f{at}"), "content": "ü".repeat(700) }).to_string();
            [
                json!({ "role": "assistant", "content": null, "tool_calls": [{ "id": format!("c{at}"), "type": "function", "function": { "name": "write_file", "arguments": arguments } }] }),
                json!({ "role": "tool", "tool_call_id": format!("c{at}"), "content": format!("answer {at} {}", "é".repeat(700)) }),
            ]
        };
        let mut messages =
            vec![json!({ "role": "system", "content": "s".repeat(900) }), json!({ "role": "user", "content": "u".repeat(900) })];
        messages.extend((0..12).flat_map(step));
        let before = messages.clone();

        shorten_old_steps(&mut messages, 12);
        assert_eq!(messages, before, "nothing is old yet");
        shorten_old_steps(&mut messages, 4);
        // What the person and NB Code said stays, and so do the newest steps.
        assert_eq!(messages[..2], before[..2]);
        assert_eq!(messages[2 + 8 * 2..], before[2 + 8 * 2..]);
        for (at, pair) in messages[2..2 + 8 * 2].chunks(2).enumerate() {
            let call = &pair[0]["tool_calls"][0];
            assert_eq!((&call["id"], &call["function"]["name"]), (&json!(format!("c{at}")), &json!("write_file")));
            let arguments: Value = serde_json::from_str(call["function"]["arguments"].as_str().unwrap()).unwrap();
            assert_eq!(arguments["path"], format!("f{at}"), "what it worked on can still be read");
            assert!(call["function"]["arguments"].as_str().unwrap().chars().count() <= 600);
            let answer = pair[1]["content"].as_str().unwrap();
            assert!(answer.starts_with(&format!("answer {at} ")) && answer.chars().count() < 400, "{answer}");
        }
        let once = messages.clone();
        shorten_old_steps(&mut messages, 4);
        assert_eq!(messages, once, "a step is shortened once, so the start of the conversation stays in the server's cache");
    }

    #[tokio::test]
    async fn a_long_turn_makes_room_before_the_window_is_full() {
        let call = |at: usize, used: u64| {
            let part = json!({ "index": 0, "id": format!("c{at}"), "function": { "name": "list_subagents", "arguments": json!({ "text": "x".repeat(900), "at": at }).to_string() } });
            fake::whole_stream(&[
                calls(json!([part])),
                json!({ "choices": [{ "delta": {}, "finish_reason": "tool_calls" }], "usage": { "prompt_tokens": used, "completion_tokens": 1 } }),
            ])
        };
        let list = json!({ "data": [{ "id": "some-model", "context_length": 10_000 }] }).to_string();
        let mut answers = vec![fake::answer(200, "", &list), fake::answer(404, "", "")];
        answers.extend((0..10).map(|at| call(at, if at == 9 { 8_000 } else { 100 })));
        answers.push(fake::whole_stream(&[says("Done", Some("stop"))]));
        let (url, asked) = fake::server(answers).await;
        let provider = stub_provider("custom-server", &url, "custom", false);
        discover_openai_models(&provider).await.unwrap();
        let mut request = fake::request("some-model", "ping");
        request.tools = vec![fake::tool()];
        let mut ctx = crate::permission::tests::turn(nb_core::AutonomyPolicy::FullBypass, None).0;
        ctx.capabilities.can_dispatch_subagents = true;
        let (tx, mut rx) = mpsc::channel(256);
        tokio::spawn(async move { while rx.recv().await.is_some() {} });
        let outcome = run_openai_turn(&provider, request, Some(ctx), tx).await.unwrap();
        assert_eq!(outcome.assistant_text, "Done");

        let asked = asked.await.unwrap();
        let left_out = |at: usize| asked[at].1["messages"].to_string().matches("characters left out").count();
        assert_eq!((left_out(11), left_out(12)), (0, 2), "the ninth and tenth oldest of ten steps");
    }

    /// Three steps that each print a lot, then what the server says to the longer conversation.
    async fn runs_out_of_room(then: Vec<String>) -> (Result<TurnOutcome>, Vec<StreamEvent>, Vec<String>) {
        let step = |at: usize| {
            let part = json!({ "index": 0, "id": format!("c{at}"), "function": { "name": "list_subagents", "arguments": json!({ "text": "x".repeat(4_000), "at": at }).to_string() } });
            fake::whole_stream(&[calls(json!([part])), json!({ "choices": [{ "delta": {}, "finish_reason": "tool_calls" }] })])
        };
        let list = json!({ "data": [{ "id": "some-model", "context_length": 10_000 }] }).to_string();
        let mut answers = vec![fake::answer(200, "", &list), fake::answer(404, "", "")];
        answers.extend((0..3).map(step));
        answers.extend(then);
        let (url, asked) = fake::server(answers).await;
        let provider = stub_provider("custom-server", &url, "custom", false);
        discover_openai_models(&provider).await.unwrap();
        let mut request = fake::request("some-model", "ping");
        request.tools = vec![fake::tool()];
        let mut ctx = crate::permission::tests::turn(nb_core::AutonomyPolicy::FullBypass, None).0;
        ctx.capabilities.can_dispatch_subagents = true;
        let (tx, mut rx) = mpsc::channel(256);
        let events = tokio::spawn(async move {
            let mut seen = Vec::new();
            while let Some(event) = rx.recv().await {
                seen.push(event);
            }
            seen
        });
        let outcome = run_openai_turn(&provider, request, Some(ctx), tx).await;
        let asked = asked.await.unwrap().iter().skip(5).map(|(_, body)| body["messages"].to_string()).collect();
        (outcome, events.await.unwrap(), asked)
    }

    #[tokio::test]
    async fn a_conversation_that_got_too_long_is_shortened_and_goes_on() {
        let too_long = || fake::answer(400, "", r#"{"error":{"message":"This model's maximum context length is 10000 tokens."}}"#);
        let done = || fake::whole_stream(&[says("Done", Some("stop"))]);
        let left_out = |asked: &str| asked.matches("characters left out").count();
        let (outcome, _, asked) = runs_out_of_room(vec![too_long(), done()]).await;
        let outcome = outcome.unwrap();
        assert_eq!((outcome.assistant_text.as_str(), asked.iter().map(|one| left_out(one)).collect::<Vec<_>>()), ("Done", vec![0, 1]));

        // A reply that ends in the middle because the window is full goes on where it stopped.
        let full = json!({ "choices": [{ "delta": {}, "finish_reason": "length" }], "usage": { "prompt_tokens": 9_900, "completion_tokens": 90 } });
        let (outcome, _, asked) = runs_out_of_room(vec![fake::whole_stream(&[says("The first half", None), full.clone()]), done()]).await;
        assert!(outcome.unwrap().assistant_text.ends_with("Done"));
        assert!(
            asked[1].contains("The first half") && asked[1].contains("Go on exactly where you stopped") && left_out(&asked[1]) == 1,
            "{}",
            asked[1].len()
        );

        // With nothing left to shorten the chat learns why it ended, so that it can sum up and go on.
        let refused = (0..3).map(|_| too_long()).collect();
        let (outcome, events, asked) = runs_out_of_room(refused).await;
        assert!(http::says_too_long(&format!("{:#}", outcome.unwrap_err())), "{events:?}");
        assert_eq!(asked.iter().map(|one| left_out(one)).collect::<Vec<_>>(), [0, 1, 3], "it gives up when nothing gets shorter");
    }

    #[tokio::test]
    async fn the_owners_router_is_believed_about_its_models() {
        let model = |id: &str, sees: bool| json!({ "id": id, "context_length": 131072, "supports_vision": sees, "reasoning_effort_levels": ["low", "high"] });
        let list = json!({ "data": [model("Acme-30b-Tuned", true), model("local-coder", false), { "id": "older-glimmer" }] }).to_string();
        let (url, asked) = fake::server(vec![fake::answer(200, "", &list), fake::answer(404, "", "")]).await;
        let provider = stub_provider("fleet-local", &url, "local", true);

        // Nobody opened the list yet, so it asks. After that it knows.
        assert_eq!(context_window(&provider, "Acme-30b-Tuned").await, Some(131072));
        assert_eq!(context_window(&provider, "local-coder").await, Some(131072));
        assert_eq!(context_window(&provider, "older-glimmer").await, None);
        assert_eq!(asked.await.unwrap().len(), 2);
        assert_eq!((known(&url, "Acme-30b-Tuned").unwrap().sees, known(&url, "local-coder").unwrap().sees), (true, false));

        let (url, _) = fake::server(vec![fake::answer(200, "", &list), fake::answer(404, "", "")]).await;
        let models = discover_openai_models(&stub_provider("fleet-local", &url, "local", true)).await.unwrap();
        assert_eq!(models[0].reasoning_efforts, ["low", "high"]);
        // A router that says nothing about a model takes every level.
        assert_eq!((models[2].reasoning_efforts.len(), models[2].supports_vision), (7, true));
    }

    #[tokio::test]
    async fn a_model_without_tools_still_answers_and_says_so() {
        for refusal in [
            r#"{"error":{"message":"registry.ollama.ai/library/gemma3:4b does not support tools"}}"#,
            r#"{"error":{"message":"No endpoints found that support tool use. Try disabling \"read_file\"."}}"#,
            r#"{"message":"\"auto\" tool choice requires --enable-auto-tool-choice and --tool-call-parser to be set"}"#,
        ] {
            let answers = vec![fake::answer(400, "", refusal), fake::whole_stream(&[says("Hello", Some("stop"))])];
            let (outcome, asked, _) = turn(answers, |request| request.tools = vec![fake::tool()]).await;
            let said = outcome.unwrap().assistant_text;
            assert!(said.starts_with("Hello\n\nThis model can't use tools"), "{said}");
            assert_eq!((&asked[1]["tools"], &asked[1]["tool_choice"]), (&Value::Null, &Value::Null));
        }
    }

    #[tokio::test]
    async fn a_model_with_too_little_room_says_so() {
        for (length, warns) in [(4096, true), (65_536, false)] {
            let running = json!({ "models": [{ "name": "other:1b", "context_length": 1 }, { "name": "some-model:latest", "context_length": length }] });
            let answers = vec![fake::whole_stream(&[says("Hello", Some("stop"))]), fake::answer(200, "", &running.to_string())];
            let (outcome, _, _) = turn(answers, |request| request.system_prompt = "x".repeat(24_000)).await;
            let outcome = outcome.unwrap();
            assert_eq!(outcome.context.unwrap().window, length);
            assert_eq!(outcome.assistant_text.contains("room for only 4096 tokens"), warns, "{}", outcome.assistant_text);
        }
    }

    #[tokio::test]
    async fn another_model_never_answers_unannounced() {
        let busy = || fake::answer(503, "", "");
        let (url, asked) = fake::server(vec![busy(), busy(), busy(), fake::whole_stream(&[says("Hello", Some("stop"))])]).await;
        let provider = stub_provider("router", &url.replace("/v1", "/confidential.trustedrouter/v1"), "open_router", true);
        let (tx, _rx) = mpsc::channel(64);
        let outcome = run_openai_turn(&provider, fake::request("z-ai/glm-5.3-flash", "hi"), None, tx).await.unwrap();
        assert_eq!(asked.await.unwrap()[3].1["model"], "deepseek/deepseek-v4.1-flash");
        assert_eq!(outcome.model.as_deref(), Some("deepseek/deepseek-v4.1-flash"));
        assert_eq!(
            outcome.assistant_text,
            "z-ai/glm-5.3-flash isn't answering right now, so deepseek/deepseek-v4.1-flash continues.\n\nHello"
        );
    }

    #[tokio::test]
    async fn a_picture_can_still_be_asked_about_later() {
        let file = fake::sent_picture();
        let link = format!("![x]({})", file.display());
        let (outcome, asked, _) = turn(vec![fake::whole_stream(&[says("Blue.", Some("stop"))])], |request| {
            let say = |role: &str, content: &str| ChatMessage { role: role.into(), content: content.into(), ..request.messages[0].clone() };
            request.messages = vec![
                say("user", &format!("What is this? {link}")),
                say("assistant", &format!("A button {link}")),
                say("user", "What colour?"),
            ];
        })
        .await;
        assert!(outcome.is_ok());
        assert_eq!(asked[0]["messages"][0]["content"][1]["type"], "image_url");
        // Only the user can attach something.
        assert!(asked[0]["messages"][1]["content"].is_string() && asked[0]["messages"][2]["content"].is_string());
        std::fs::remove_file(file).unwrap();
    }

    /// One turn at the router: what the page is told, how it ends, and what was sent.
    async fn sealed_turn(model: &str, answers: Vec<String>) -> (String, Result<TurnOutcome>, Vec<Value>) {
        turn_with_unproven(&[], model, answers).await
    }

    /// The same when the machines of these models don't prove themselves.
    async fn turn_with_unproven(unproven: &[&str], model: &str, answers: Vec<String>) -> (String, Result<TurnOutcome>, Vec<Value>) {
        use crate::machine_proof::{Outcome, tests as proof};
        let (url, asked) = fake::server(answers).await;
        proof::pretend(&url, "*", Ok(Outcome::Verdict(proof::verdict())));
        for model in unproven {
            proof::pretend(&url, model, Ok(Outcome::Refusal(proof::refusal())));
        }
        let router = stub_provider(nbrouter::NBROUTER_PROVIDER_ID, &url, "open_router", true);
        let (tx, mut rx) = mpsc::channel(64);
        let outcome = run_openai_turn(&router, fake::request(model, "secret prompt"), None, tx).await;
        let mut said = String::new();
        while let Some(event) = rx.recv().await {
            if let StreamEvent::TextDelta { text } = event {
                said.push_str(&text);
            }
        }
        (said, outcome, asked.await.unwrap().into_iter().map(|(_, body)| body).collect())
    }

    #[tokio::test]
    async fn every_try_at_the_router_is_sealed_anew() {
        let busy = || fake::answer(503, "", "");
        // Someone between us and the machine answers for the backup.
        let made_up = fake::whole_stream(&[says("Hello", Some("stop"))]);
        let (said, outcome, sent) = sealed_turn("near/qwen3.8-27b", vec![busy(), busy(), busy(), made_up]).await;
        assert_eq!(said.trim(), "near/qwen3.8-27b isn't answering right now, so near/qwen3.6-35b-a3b continues.");
        assert_eq!(outcome.unwrap_err().to_string(), "nbrouter: The reply isn't encrypted, so it was dropped. Try again.");
        let models: Vec<&Value> = sent.iter().map(|body| &body["model"]).collect();
        assert_eq!(models, ["Qwen/Qwen3.8-27B", "Qwen/Qwen3.8-27B", "Qwen/Qwen3.8-27B", "Qwen/Qwen3.6-35B-A3B-FP8"]);
        let different: std::collections::HashSet<&str> = sent.iter().map(|body| body["encrypted_request"].as_str().unwrap()).collect();
        assert_eq!(different.len(), 4);
        assert!(!json!(sent).to_string().contains("secret prompt"));
    }

    #[tokio::test]
    async fn a_sealed_reply_that_breaks_off_is_asked_for_once_more_because_it_may_have_cost() {
        let broken = || fake::answer(200, "Content-Type: text/event-stream\r\n", "");
        let (said, outcome, sent) = sealed_turn("near/qwen3.8-27b", vec![broken(), broken()]).await;
        assert_eq!(said, "");
        assert_eq!(outcome.unwrap_err().to_string(), "The connection to nbrouter broke before the reply was finished. Try again.");
        assert_eq!(sent.len(), 2);
    }

    #[tokio::test]
    async fn a_silent_or_replaced_machine_gives_way_at_once() {
        let gone =
            |status, code: &str| fake::answer(status, "", &json!({ "error": { "code": code, "message": "Try another." } }).to_string());
        let silent = || gone(504, "machine_silent");
        let replaced = || gone(409, "sealed_for_other_machine");
        for (answers, end) in [
            ([silent(), silent()], "nbrouter took too long (HTTP 504): Try another. Try again in a moment."),
            ([silent(), replaced()], "nbrouter refused the request (HTTP 409): Try another."),
            ([replaced(), silent()], "nbrouter took too long (HTTP 504): Try another. Try again in a moment."),
        ] {
            let (said, outcome, sent) = sealed_turn("near/qwen3.6-35b-a3b", answers.to_vec()).await;
            assert_eq!(said.trim(), "near/qwen3.6-35b-a3b isn't answering right now, so near/qwen3.8-27b continues.");
            assert_eq!(outcome.unwrap_err().to_string(), end);
            assert_eq!(sent.len(), 2);
        }
    }

    #[tokio::test]
    async fn nothing_goes_to_a_machine_that_has_not_proven_itself() {
        let (one, two) = ("near/qwen3.6-35b-a3b", "near/qwen3.8-27b");
        let refused = || fake::answer(400, "", &json!({ "error": { "message": "Too long." } }).to_string());
        let (said, _, sent) = turn_with_unproven(&[one], one, vec![refused()]).await;
        assert_eq!(said.trim(), "near/qwen3.6-35b-a3b couldn't prove that it is private, so near/qwen3.8-27b continues.");
        assert_eq!(sent.iter().map(|body| &body["model"]).collect::<Vec<_>>(), ["Qwen/Qwen3.8-27B"]);
        let (_, outcome, sent) = turn_with_unproven(&[one, two], one, vec![]).await;
        assert_eq!(
            outcome.unwrap_err().to_string(),
            "near/qwen3.8-27b couldn't prove that it runs on locked hardware with public software, so nothing was sent. \
             NEAR’s public list doesn’t have the model’s setup."
        );
        assert!(sent.is_empty());
    }

    #[tokio::test]
    async fn a_refused_request_is_not_tried_on_the_backup() {
        let refusal = json!({ "error": { "message": "Too long." } }).to_string();
        for (date, says) in [
            ("Date: Mon, 01 Jan 2024 00:00:00 GMT\r\n", "This computer's clock is off. Set the time, then try again."),
            ("", "nbrouter refused the request (HTTP 400): Too long."),
        ] {
            let (_, outcome, _) = sealed_turn("near/qwen3.8-27b", vec![fake::answer(400, date, &refusal)]).await;
            assert_eq!(outcome.unwrap_err().to_string(), says);
        }
        // Nothing is sent for a model that this app has no key for.
        let (_, outcome, sent) = sealed_turn("near/new", vec![]).await;
        let error = outcome.unwrap_err().to_string();
        assert_eq!(error, "nbrouter: NB Code can't encrypt messages for near/new, so nothing was sent. Choose another model.");
        assert!(sent.is_empty());
    }

    #[tokio::test]
    async fn an_encrypted_reply_counts_as_whole_when_the_machine_says_so() {
        use crate::machine_seal::tests::{opener, outer, sample};
        let sample = sample();
        let pieces: Vec<Value> = sample["pieces"].as_array().unwrap().iter().map(outer).collect();
        let whole = [&pieces[..], &[outer(&sample["end"])]].concat();
        let stopped = [pieces[0].clone(), outer(&sample["abort"])];
        let text = format!("Hé{}", "llo 🌊".repeat(40));
        let cut = format!("data: {}\n\n{}\n\n", pieces[0], nbrouter::CUT_NOTICE);
        for (answer, end) in [
            (fake::whole_stream(&whole), Ok(text.as_str())),
            (fake::whole_stream(&pieces), Err("The connection to nbrouter broke before the reply was finished. Try again.")),
            (fake::whole_stream(&stopped), Err("nbrouter stopped the reply: Upstream request failed.")),
            (
                fake::answer(200, "Content-Type: text/event-stream\r\n", &cut),
                Err("nbrouter stopped here because your balance ran out. Add money in your private wallet, then ask it to go on."),
            ),
        ] {
            let (url, _) = fake::server(vec![answer]).await;
            let router = stub_provider(nbrouter::NBROUTER_PROVIDER_ID, &url, "open_router", true);
            let (tx, _rx) = mpsc::channel(64);
            let request = (Client::new().post(&url), 1, Some(opener(&sample)));
            let reply = read_reply(request, &router, "m", &url, 0, &mut TurnOutcome::default(), &tx).await;
            assert_eq!(reply.map(|reply| reply.text).map_err(|failure| failure.message), end.map(String::from).map_err(String::from));
        }
    }

    #[tokio::test]
    async fn an_error_never_repeats_the_key() {
        // The second is too short to be a secret, so it stays readable.
        for (name, hidden) in [("CARGO_MANIFEST_DIR", true), ("CARGO_PKG_VERSION", false)] {
            let key = std::env::var(name).unwrap();
            let refusal = json!({ "error": { "message": format!("Unknown key {key}!") } }).to_string();
            let (url, _) = fake::server(vec![fake::answer(401, "", &refusal)]).await;
            let mut provider = stub_provider("custom-server", &url, "custom", false);
            provider.api_key_ref = Some(format!("env:{name}"));
            let (tx, _rx) = mpsc::channel(64);
            let error = run_openai_turn(&provider, fake::request("m", "hi"), None, tx).await.unwrap_err().to_string();
            assert!(error.contains("Unknown key") && error.contains(&key) != hidden, "{error}");
        }
    }

    #[tokio::test]
    async fn what_a_model_read_includes_what_was_cached() {
        for (prompt_tokens, read) in [(10_000, 10_000), (100, 8_100)] {
            let details = json!({ "cached_tokens": 7_500, "cache_write_tokens": 500 });
            let usage = json!({ "prompt_tokens": prompt_tokens, "completion_tokens": 250, "prompt_tokens_details": details });
            let (tx, _rx) = mpsc::channel(8);
            let mut outcome = TurnOutcome::default();
            Reply { usage, ..Default::default() }.finish(&mut outcome, &tx).await;
            assert_eq!(outcome.tokens(), Tokens { read, cached: 7_500, cache_writes: 500, written: 250 });
        }
    }

    #[test]
    fn zero_copy_openai_body_and_rough_tokens_match_legacy_value_builder_byte_for_byte() {
        let mut provider = stub_provider("local-llama", "http://127.0.0.1:8090/v1", "local", true);
        provider.extra_body = Some(json!({
            "temperature": 0.2,
            "top_p": 0.9,
            "cache_control": { "type": "ephemeral" },
            "max_tokens": 4096
        }));
        let mut req = fake::request("gpt-5.4", "Check this image");
        req.system_prompt = "System instructions".into();
        req.effort = "high".into();
        req.speed = "priority".into();
        req.max_output_tokens = Some(2048);
        req.extra_body = Some(json!({ "metadata": { "trace": "abc" }, "seed": 42 }));
        let all_caps = nb_core::CapabilitySet {
            can_read_files: true,
            can_write_files: true,
            can_run_shell: true,
            can_run_mutating_shell: true,
            can_web_search: true,
            can_dispatch_subagents: true,
            can_desktop_input: true,
            requires_worktree: false,
            requires_observation_binding: false,
            requires_evidence_gate: false,
        };
        req.tools = crate::tools::builtin_tool_defs_shared(&all_caps, false);

        let wire_messages = vec![
            json!({ "role": "system", "content": req.system_prompt }),
            json!({
                "role": "user",
                "content": [
                    { "type": "text", "text": "Inspect this screenshot" },
                    { "type": "image_url", "image_url": { "url": "data:image/png;base64,iVBORw0KGgo=" } }
                ]
            }),
        ];

        for accepted in [
            Accepted { effort: "high".into(), without: vec![] },
            Accepted { effort: String::new(), without: vec!["max_tokens", "cache_prompt"] },
            Accepted { effort: "low".into(), without: vec!["tools", "tool_choice", "parallel_tool_calls"] },
        ] {
            let base = "http://127.0.0.1:8090/v1";
            let url = format!("{base}/chat/completions");
            let model = "gpt-5.4";

            // Legacy Value-based builder (exact prior implementation)
            let mut old_body = Map::new();
            for extra in [&provider.extra_body, &req.extra_body].into_iter().flatten() {
                if let Value::Object(fields) = extra {
                    old_body.extend(fields.clone());
                }
            }
            enforce_confidential_trustedrouter_policy(&mut old_body, &url);
            old_body.insert("model".into(), json!(model));
            old_body.insert("messages".into(), json!(wire_messages));
            old_body.insert("stream".into(), json!(true));
            old_body.insert("stream_options".into(), json!({ "include_usage": true }));
            if should_send_cache_prompt(&provider, model) {
                old_body.insert("cache_prompt".into(), json!(true));
            }
            if !accepted.effort.is_empty() {
                old_body.insert("reasoning_effort".into(), json!(accepted.effort));
            }
            if speeds(base, model).iter().any(|speed| speed.id == req.speed) {
                old_body.insert("service_tier".into(), json!(req.speed));
            }
            if !req.tools.is_empty() {
                let wire_tools: Vec<Value> = req
                    .tools
                    .iter()
                    .map(|tool| {
                        json!({
                            "type": "function",
                            "function": { "name": tool.name, "description": tool.description, "parameters": tool.parameters }
                        })
                    })
                    .collect();
                old_body.insert("tools".into(), json!(wire_tools));
                old_body.insert("tool_choice".into(), json!("auto"));
                old_body.insert("parallel_tool_calls".into(), json!(true));
            }
            let _ = apply_max_output_tokens(&mut old_body, &provider, req.max_output_tokens);
            accepted.apply(&mut old_body);
            let old_bytes = serde_json::to_vec(&old_body).unwrap();
            let old_tokens = rough_tokens(&Value::Object(old_body));

            let (_, _, _, new_bytes, _, new_tokens) =
                build_openai_request_body(&provider, &req, base, &url, model, &accepted, &wire_messages).unwrap();
            assert_eq!(new_bytes, old_bytes, "OpenAI wire JSON bytes or key order diverged");
            assert_eq!(new_tokens, old_tokens, "OpenAI rough_tokens diverged");
        }
    }
}
