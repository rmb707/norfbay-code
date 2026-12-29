use crate::cli_bridges::tokens_of_claude;
use crate::http;
use crate::openai_compat::resolve_runtime_api_key;
use crate::tool_rounds::{ToolRounds, take_steering};
use crate::types::*;
use anyhow::{Context, Result, anyhow, bail};
use nb_core::ProviderInstanceConfig;
use reqwest::RequestBuilder;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

const ANTHROPIC_VERSION: &str = "2023-06-01";
const DEFAULT_ANTHROPIC_BASE: &str = "https://api.anthropic.com/v1";
const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
/// For servers that don't say how much a model can write.
const FALLBACK_MAX_TOKENS: u64 = 32_000;

fn normalized_base(provider: &ProviderInstanceConfig) -> String {
    let raw = provider.base_url.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(DEFAULT_ANTHROPIC_BASE).trim_end_matches('/');
    if raw.ends_with("/v1") { raw.to_string() } else { format!("{raw}/v1") }
}

fn api_key(provider: &ProviderInstanceConfig) -> Result<String> {
    if let Some(problem) = nb_core::makers::glm_plan_problem(&provider.driver, &normalized_base(provider)) {
        bail!(problem);
    }
    resolve_runtime_api_key(provider).with_context(|| {
        format!("{} has no API key. Add one in Settings → Providers. You can create it at console.anthropic.com.", provider.display_name)
    })
}

fn with_key(request: RequestBuilder, key: &str) -> RequestBuilder {
    request.header("x-api-key", key).header("anthropic-version", ANTHROPIC_VERSION)
}

/// What the server says about a model.
#[derive(Clone, Default)]
struct ModelInfo {
    max_tokens: Option<u64>,
    window: Option<u64>,
    /// `None` when the server doesn't list them.
    efforts: Option<Vec<String>>,
    adaptive_thinking: bool,
}

impl ModelInfo {
    fn read(item: &Value) -> Self {
        let supports = |path: String| item.pointer(&path) == Some(&Value::Bool(true));
        let size = |key: &str| item[key].as_u64().filter(|size| *size > 0);
        let efforts = item.pointer("/capabilities/effort").map(|_| {
            let offered = EFFORTS.iter().filter(|level| supports(format!("/capabilities/effort/{level}/supported")));
            offered.map(|level| level.to_string()).collect()
        });
        Self {
            max_tokens: size("max_tokens"),
            window: size("max_input_tokens"),
            efforts,
            adaptive_thinking: supports("/capabilities/thinking/types/adaptive/supported".into()),
        }
    }
}

/// Lists the models the key can use, with their real limits and effort levels.
pub async fn discover_anthropic_models(provider: &ProviderInstanceConfig) -> Result<Vec<Value>> {
    let key = api_key(provider)?;
    let url = format!("{}/models", normalized_base(provider));
    let mut models = Vec::new();
    let mut after: Option<String> = None;
    loop {
        let mut request = with_key(http::stream_client().get(&url), &key).query(&[("limit", "1000")]).timeout(Duration::from_secs(10));
        if let Some(id) = &after {
            request = request.query(&[("after_id", id)]);
        }
        let sent = http::send(request, &provider.display_name, &url, 0, |_, _| false).await;
        let page: Value = sent
            .map_err(|failure| anyhow!(failure.message))?
            .json()
            .await
            .with_context(|| format!("{url} is not a model list. Check the base URL in Settings → Providers."))?;
        for item in page["data"].as_array().into_iter().flatten() {
            let Some(id) = item["id"].as_str() else {
                continue;
            };
            let info = ModelInfo::read(item);
            models.push(json!({
                "id": id,
                "name": item["display_name"].as_str().unwrap_or(id),
                "context_window": info.window,
                "supports_vision": item.pointer("/capabilities/image_input/supported") != Some(&Value::Bool(false)),
                "reasoning_efforts": info.efforts.unwrap_or_default(),
                "speeds": speeds(&url, id),
            }));
        }
        let next = page["last_id"].as_str().filter(|_| page["has_more"] == true).map(String::from);
        if next.is_none() || next == after {
            return Ok(models);
        }
        after = next;
    }
}

/// The faster service that Anthropic's own API sells for a model. Its list of models doesn't mention it.
fn speeds(url: &str, model: &str) -> Vec<Speed> {
    let official = http::is_at(url, "api.anthropic.com");
    let fast = ["claude-fable-5-2", "claude-mythos-5-2", "claude-opus-5-5"].iter().any(|one| model.starts_with(one));
    if official && fast { vec![Speed::claude_fast(false)] } else { vec![] }
}

/// Asks once per model. A server that can't tell is asked again next time.
async fn model_info(base: &str, model: &str, key: &str) -> ModelInfo {
    static KNOWN: LazyLock<Mutex<HashMap<String, ModelInfo>>> = LazyLock::new(Mutex::default);
    let url = format!("{base}/models/{model}");
    if let Some(info) = KNOWN.lock().ok().and_then(|known| known.get(&url).cloned()) {
        return info;
    }
    let request = with_key(http::stream_client().get(&url), key).timeout(Duration::from_secs(5));
    let Ok(response) = request.send().await.and_then(|response| response.error_for_status()) else {
        return ModelInfo::default();
    };
    let info = ModelInfo::read(&response.json().await.unwrap_or_default());
    if let Ok(mut known) = KNOWN.lock() {
        known.insert(url, info.clone());
    }
    info
}

/// The level to ask for: the chosen one, or the strongest below it that the model has.
fn effort_for(chosen: &str, info: &ModelInfo) -> Option<String> {
    let level = match chosen.trim().to_lowercase().as_str() {
        "" => return None,
        "turbo" | "fast" => "low".to_string(),
        "ultra" | "persistent" => "max".into(),
        level if EFFORTS.contains(&level) => level.into(),
        _ => "high".into(),
    };
    let Some(offered) = &info.efforts else {
        return Some(level);
    };
    let rank = |level: &str| EFFORTS.iter().position(|known| *known == level);
    offered.iter().rfind(|other| rank(other) <= rank(&level)).or(offered.first()).cloned()
}

/// One reply of the model, gathered from its stream.
#[derive(Default)]
struct Reply {
    /// Every block as it came. Thinking has to go back unchanged with the results of a tool round.
    blocks: Vec<Value>,
    /// The arguments of each block's tool call, which arrive as pieces of JSON.
    arguments: Vec<String>,
    stop_reason: Option<String>,
    usage: Value,
}

impl Reply {
    fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    async fn take(&mut self, event: &Value, outcome: &mut TurnOutcome, tx: &mpsc::Sender<StreamEvent>) {
        match event["type"].as_str().unwrap_or_default() {
            "message_start" => {
                self.count(&event["message"]["usage"], outcome, tx).await;
                let _ = tx.send(StreamEvent::CallStarted { read: 0 }).await;
            }
            "content_block_start" => {
                let block = event["content_block"].clone();
                match block["type"].as_str() {
                    Some("text") => outcome.new_paragraph(tx).await,
                    Some("thinking") if !outcome.reasoning_text.is_empty() && !outcome.reasoning_text.ends_with('\n') => {
                        outcome.think("\n\n", tx).await;
                    }
                    _ => {}
                }
                self.blocks.push(block);
                self.arguments.push(String::new());
            }
            "content_block_delta" => {
                let delta = &event["delta"];
                if self.blocks.is_empty() {
                    self.blocks.push(json!({ "type": "text", "text": "" }));
                    self.arguments.push(String::new());
                }
                let at = self.blocks.len() - 1;
                for (field, piece) in delta.as_object().into_iter().flatten() {
                    let Some(piece) = piece.as_str() else {
                        continue;
                    };
                    match field.as_str() {
                        "text" => outcome.say(piece, tx).await,
                        "thinking" => outcome.think(piece, tx).await,
                        "signature" => {}
                        "partial_json" => {
                            self.arguments[at].push_str(piece);
                            continue;
                        }
                        _ => continue,
                    }
                    match &mut self.blocks[at][field] {
                        Value::String(whole) => whole.push_str(piece),
                        nothing => *nothing = piece.into(),
                    }
                }
            }
            "message_delta" => {
                if let Some(reason) = event["delta"]["stop_reason"].as_str() {
                    self.stop_reason = Some(reason.into());
                }
                self.count(&event["usage"], outcome, tx).await;
            }
            _ => {}
        }
    }

    /// Every event's counts are totals for the reply so far, and leave out what has not changed.
    async fn count(&mut self, usage: &Value, outcome: &mut TurnOutcome, tx: &mpsc::Sender<StreamEvent>) {
        let before = tokens_of_claude(&self.usage);
        if !self.usage.is_object() {
            self.usage = json!({});
        }
        for (key, value) in usage.as_object().into_iter().flatten().filter(|(_, value)| !value.is_null()) {
            self.usage[key] = value.clone();
        }
        let now = tokens_of_claude(&self.usage);
        outcome.prompt_tokens += now.read - before.read;
        outcome.completion_tokens += now.written - before.written;
        outcome.cached_tokens += now.cached - before.cached;
        outcome.cache_write_tokens += now.cache_writes - before.cache_writes;
        outcome.note_context(ContextSize { tokens: now.read + now.written, cached: now.cached, ..Default::default() }, tx).await;
        outcome.tell_usage(tx).await;
    }

    /// Fills in the arguments and returns the calls to run. A call cut off at the output limit must not run.
    fn finish_calls(&mut self) -> Vec<ToolCallSpec> {
        let cut_off = !matches!(self.stop_reason.as_deref(), Some("tool_use" | "end_turn"));
        let mut calls = Vec::new();
        for at in (0..self.blocks.len()).rev() {
            if self.blocks[at]["type"] != "tool_use" {
                continue;
            }
            let arguments = std::mem::take(&mut self.arguments[at]);
            let arguments = if arguments.trim().is_empty() { "{}".into() } else { arguments };
            let input: Value = match serde_json::from_str(&arguments) {
                Ok(input) => input,
                Err(_) if cut_off => {
                    self.blocks.remove(at);
                    continue;
                }
                Err(_) => json!({ "invalid_json": arguments }),
            };
            self.blocks[at]["input"] = input;
            let text = |key: &str| self.blocks[at][key].as_str().unwrap_or("tool").to_string();
            calls.push(ToolCallSpec { id: text("id"), name: text("name"), arguments });
        }
        calls.reverse();
        calls
    }

    /// The blocks to send back. The API refuses empty text.
    fn into_blocks(self) -> Vec<Value> {
        self.blocks
            .into_iter()
            .filter(|block| block["type"] != "text" || block["text"].as_str().is_some_and(|text| !text.trim().is_empty()))
            .collect()
    }
}

/// Zero-copy borrowed serializer for an Anthropic tool entry with exact alphabetical key order
/// (`description`, `input_schema`, `name`) matching `serde_json::Map`.
struct WireAnthropicTool<'a>(&'a ToolDef);

impl serde::Serialize for WireAnthropicTool<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(Some(3))?;
        map.serialize_entry("description", &self.0.description)?;
        map.serialize_entry("input_schema", &self.0.parameters)?;
        map.serialize_entry("name", &self.0.name)?;
        map.end()
    }
}

struct WireAnthropicSystemBlock<'a>(&'a str);

impl serde::Serialize for WireAnthropicSystemBlock<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(Some(3))?;
        map.serialize_entry("cache_control", &json!({ "type": "ephemeral" }))?;
        map.serialize_entry("text", self.0)?;
        map.serialize_entry("type", "text")?;
        map.end()
    }
}

enum AnthropicField<'a> {
    Value(Value),
    System(&'a str),
    Messages(&'a [Value]),
    Tools(&'a [std::sync::Arc<ToolDef>]),
}

impl serde::Serialize for AnthropicField<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        match self {
            Self::Value(v) => v.serialize(serializer),
            Self::System(text) => {
                let mut seq = serializer.serialize_seq(Some(1))?;
                seq.serialize_element(&WireAnthropicSystemBlock(text))?;
                seq.end()
            }
            Self::Messages(msgs) => msgs.serialize(serializer),
            Self::Tools(tools) => {
                let mut seq = serializer.serialize_seq(Some(tools.len()))?;
                for tool in *tools {
                    seq.serialize_element(&WireAnthropicTool(tool))?;
                }
                seq.end()
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn build_anthropic_body_bytes(
    model: &str,
    max_tokens: u64,
    system_prompt: &str,
    tools: &[std::sync::Arc<ToolDef>],
    messages: &[Value],
    output_effort: Option<&str>,
    speed: Option<&str>,
    adaptive_thinking: bool,
) -> Result<Vec<u8>> {
    let mut body = std::collections::BTreeMap::<&'static str, AnthropicField<'_>>::new();
    body.insert("cache_control", AnthropicField::Value(json!({ "type": "ephemeral" })));
    body.insert("max_tokens", AnthropicField::Value(json!(max_tokens)));
    body.insert("messages", AnthropicField::Messages(messages));
    body.insert("model", AnthropicField::Value(json!(model)));
    if let Some(effort) = output_effort {
        body.insert("output_config", AnthropicField::Value(json!({ "effort": effort })));
    }
    if let Some(speed) = speed {
        body.insert("speed", AnthropicField::Value(json!(speed)));
    }
    body.insert("stream", AnthropicField::Value(json!(true)));
    if !system_prompt.trim().is_empty() {
        body.insert("system", AnthropicField::System(system_prompt));
    }
    if adaptive_thinking {
        body.insert("thinking", AnthropicField::Value(json!({ "type": "adaptive", "display": "summarized" })));
    }
    if !tools.is_empty() {
        body.insert("tools", AnthropicField::Tools(tools));
    }
    serde_json::to_vec(&body).context("failed to serialize Anthropic request body")
}

async fn read_reply(
    request: RequestBuilder,
    name: &str,
    url: &str,
    attempt: u32,
    pace: Duration,
    outcome: &mut TurnOutcome,
    tx: &mpsc::Sender<StreamEvent>,
) -> Result<Reply, http::Failure> {
    let is_temporary = |status: u16, _: &str| matches!(status, 408 | 429 | 500 | 502..=504 | 529);
    let sent = http::send(request, name, url, attempt, is_temporary).await?;
    let mut events = if pace.is_zero() { http::Events::new(sent) } else { http::Events::of_reply(sent, pace) };
    let mut reply = Reply::default();
    let again = |reply: &Reply| reply.is_empty().then(|| http::backoff(attempt));
    loop {
        let event = match events.next().await {
            Ok(Some(event)) => event,
            Ok(None) => break,
            Err(error) => return Err(http::Failure::broken(http::network_error(name, url, &error), again(&reply))),
        };
        match event["type"].as_str() {
            Some("message_stop") => events.complete = true,
            Some("error") => {
                let message = format!("{name} stopped the reply: {}.", http::error_detail(&event.to_string()));
                let retry = again(&reply).filter(|_| event["error"]["type"] != "invalid_request_error");
                return Err(http::Failure::broken(message, retry));
            }
            _ => reply.take(&event, outcome, tx).await,
        }
    }
    if !events.complete {
        return Err(http::Failure::broken(http::connection_broke(name), again(&reply)));
    }
    Ok(reply)
}

/// The conversation as the API wants it: starting with the user, and taking turns.
fn wire_history(req: &ModelRequest, only_sent: bool) -> Vec<Value> {
    let mut turns: Vec<(&str, String)> = Vec::new();
    for message in req.messages.iter().filter(|m| matches!(m.role.as_str(), "user" | "assistant") && !m.content.trim().is_empty()) {
        match turns.last_mut() {
            Some((role, text)) if *role == message.role => {
                text.push_str("\n\n");
                text.push_str(&message.content);
            }
            None if message.role == "assistant" => {}
            _ => turns.push((&message.role, message.content.clone())),
        }
    }
    let mut room = crate::multimodal::Room::new(only_sent);
    let mut content = |role: &str, text: String| {
        if role == "user" { crate::multimodal::build_anthropic_user_content(&text, &mut room) } else { json!(text) }
    };
    let mut wire: Vec<Value> =
        turns.into_iter().rev().map(|(role, text)| json!({ "role": role, "content": content(role, text) })).collect();
    wire.reverse();
    wire
}

/// Runs a turn against Anthropic's Messages API: streams each reply, runs the tools it asks for, and
/// goes on until the model is done.
pub async fn run_anthropic_turn(
    provider: &ProviderInstanceConfig,
    req: ModelRequest,
    tool_ctx: Option<crate::tools::ToolContext>,
    tx: mpsc::Sender<StreamEvent>,
) -> Result<TurnOutcome> {
    let started = Instant::now();
    let key = api_key(provider)?;
    let base = normalized_base(provider);
    let url = format!("{base}/messages");
    let model = nb_core::sanitize_model_id(&req.model);
    let host = reqwest::Url::parse(&base).ok().and_then(|url| url.host_str().map(String::from));
    let _ = tx
        .send(StreamEvent::Meta { provider_id: provider.id.clone(), model: model.clone(), node: host.clone(), endpoint: Some(url.clone()) })
        .await;
    let only_sent = crate::tools::only_sent(tool_ctx.as_ref());
    // Reading images and PDFs can take a moment.
    let (req, mut messages) = tokio::task::spawn_blocking(move || {
        let messages = wire_history(&req, only_sent);
        (req, messages)
    })
    .await?;
    let info = model_info(&base, &model, &key).await;

    let most = info.max_tokens.unwrap_or(FALLBACK_MAX_TOKENS);
    let max_tokens = nb_core::sanitize_max_tokens(req.max_output_tokens).map_or(most, |chosen| most.min(chosen.into()));
    let mut send_effort = effort_for(&req.effort, &info);
    let mut send_speed = speeds(&base, &model).iter().any(|speed| speed.id == req.speed);
    let pace = http::pace_of(&req);

    let mut outcome = TurnOutcome { node: host, ..Default::default() };
    if let Some(window) = info.window {
        outcome.context = Some(ContextSize { window: window as i64, ..Default::default() });
    }
    let mut rounds = ToolRounds::default();
    let mut attempt = 0;
    loop {
        // Serialize borrowed body once per attempt and drop temporary structures before streaming.
        let request = {
            let speed = send_speed.then_some(req.speed.as_str());
            let body_bytes = build_anthropic_body_bytes(
                &model,
                max_tokens,
                &req.system_prompt,
                &req.tools,
                &messages,
                send_effort.as_deref(),
                speed,
                info.adaptive_thinking,
            )?;
            with_key(http::stream_client().post(&url), &key).header(reqwest::header::CONTENT_TYPE, "application/json").body(body_bytes)
        };
        let mut reply = match read_reply(request, &provider.display_name, &url, attempt, pace, &mut outcome, &tx).await {
            Ok(reply) => reply,
            Err(failure) => {
                // Only a server that doesn't describe its models can be asked for something it lacks.
                if failure.status == Some(400) && info.efforts.is_none() && failure.body.contains("effort") && send_effort.take().is_some()
                {
                    continue;
                }
                // Fast answers have a limit of their own, and not every key may ask for them.
                if (failure.status == Some(429) || (matches!(failure.status, Some(400 | 403)) && failure.body.contains("speed")))
                    && std::mem::take(&mut send_speed)
                {
                    outcome.think("Fast mode isn't available right now, so Claude answers at its usual speed.\n\n", &tx).await;
                    continue;
                }
                // One picture it can't read would otherwise end every later message as well.
                let said = failure.body.to_ascii_lowercase();
                let refused = failure.status == Some(400) && ["image", "document", "pdf"].iter().any(|kind| said.contains(kind));
                if (refused || failure.status == Some(413))
                    && crate::multimodal::drop_media(&mut messages, &http::error_detail(&failure.body))
                {
                    continue;
                }
                if failure.wait(&provider.display_name, &mut attempt, http::MAX_RETRIES, &mut outcome, &tx).await {
                    continue;
                }
                let code = failure.status.map_or("http_error".into(), |status| format!("anthropic_http_{status}"));
                let code = if failure.is_unreachable() { "endpoint_unreachable".into() } else { code };
                let _ = tx.send(StreamEvent::Error { code, message: failure.message.clone(), retryable: failure.can_retry() }).await;
                bail!(failure.message);
            }
        };
        attempt = 0;

        let calls = reply.finish_calls();
        let reason = reply.stop_reason.clone().unwrap_or_else(|| "end_turn".into());
        let blocks = reply.into_blocks();
        let Some(ctx) = tool_ctx.as_ref().filter(|_| !calls.is_empty()) else {
            // The user may have added something while the reply was streaming.
            if let Some(steer) = take_steering(&req.steering_inbox, &mut outcome, &tx).await {
                if !blocks.is_empty() {
                    messages.push(json!({ "role": "assistant", "content": blocks }));
                }
                messages.push(json!({ "role": "user", "content": steer }));
                continue;
            }
            if reason == "model_context_window_exceeded" {
                return Err(http::out_of_room(&provider.display_name, &tx).await);
            }
            let note = match reason.as_str() {
                "max_tokens" => {
                    "The reply was cut off at the model's output limit. Ask it to continue, or raise “Max output tokens” for this model."
                }
                "refusal" => "The model declined to answer this.",
                _ => "",
            };
            if !note.is_empty() {
                outcome.new_paragraph(&tx).await;
                outcome.say(note, &tx).await;
            }
            outcome.done(&reason, started, &tx).await;
            return Ok(outcome);
        };

        messages.push(json!({ "role": "assistant", "content": blocks }));
        let round = rounds.run(ctx, calls, &req.steering_inbox, &mut outcome, &tx).await;
        if let Some(reason) = round.ended {
            outcome.done(reason, started, &tx).await;
            return Ok(outcome);
        }
        let mut room = crate::multimodal::Room::new(only_sent);
        let results = round.results.into_iter().map(|done| {
            let with_media = crate::multimodal::is_answer_with_media(&done.output, only_sent);
            let content =
                if with_media { crate::multimodal::build_anthropic_user_content(&done.output, &mut room) } else { json!(done.output) };
            json!({ "type": "tool_result", "tool_use_id": done.call_id, "content": content, "is_error": done.is_error })
        });
        let follow_up = round.follow_up.into_iter().map(|text| json!({ "type": "text", "text": text }));
        messages.push(json!({ "role": "user", "content": results.chain(follow_up).collect::<Vec<_>>() }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::tests::noted;
    use nb_core::prices::Tokens;

    #[test]
    fn normalizes_official_anthropic_endpoint() {
        let mut p = ProviderInstanceConfig {
            id: "anthropic-api".into(),
            display_name: "Anthropic API".into(),
            driver: nb_core::ProviderDriverKind::AnthropicApi,
            enabled: true,
            is_open_weight: false,
            provider_tier: "frontier".into(),
            base_url: Some("https://api.anthropic.com".into()),
            binary_path: None,
            home_path: None,
            default_model: "claude-sonnet-5-5".into(),
            allowed_models: vec![],
            extra_body: None,
            api_key_ref: None,
        };
        assert_eq!(normalized_base(&p), "https://api.anthropic.com/v1");
        p.base_url = Some("https://api.anthropic.com/v1/".into());
        assert_eq!(normalized_base(&p), "https://api.anthropic.com/v1");
    }

    use crate::http::fake;

    fn provider(url: String) -> ProviderInstanceConfig {
        ProviderInstanceConfig {
            id: "anthropic-api".into(),
            display_name: "Anthropic".into(),
            driver: nb_core::ProviderDriverKind::AnthropicApi,
            enabled: true,
            is_open_weight: false,
            provider_tier: "frontier".into(),
            base_url: Some(url),
            binary_path: None,
            home_path: None,
            api_key_ref: Some("env:PATH".into()),
            default_model: "claude-x".into(),
            allowed_models: vec![],
            extra_body: None,
        }
    }

    fn described() -> Value {
        json!({
            "id": "claude-x", "display_name": "Claude X", "max_input_tokens": 1_000_000, "max_tokens": 128_000,
            "capabilities": {
                "effort": { "supported": true, "low": { "supported": true }, "medium": { "supported": true }, "high": { "supported": true }, "xhigh": { "supported": false } },
                "image_input": { "supported": true },
                "thinking": { "supported": true, "types": { "adaptive": { "supported": true } } }
            }
        })
    }

    fn start(index: usize, block: Value) -> Value {
        json!({ "type": "content_block_start", "index": index, "content_block": block })
    }

    fn delta(index: usize, delta: Value) -> Value {
        json!({ "type": "content_block_delta", "index": index, "delta": delta })
    }

    fn stop(reason: &str) -> [Value; 2] {
        [
            json!({ "type": "message_delta", "delta": { "stop_reason": reason }, "usage": { "output_tokens": 20 } }),
            json!({ "type": "message_stop" }),
        ]
    }

    async fn turn(answers: Vec<String>) -> (Result<TurnOutcome>, Vec<Value>) {
        let (url, asked) = fake::server(answers).await;
        let mut ctx = crate::permission::tests::turn(nb_core::AutonomyPolicy::FullBypass, None).0;
        ctx.capabilities.can_dispatch_subagents = true;
        let mut request = fake::request("claude-x", "ping");
        request.tools = vec![fake::tool()];
        let (tx, _rx) = mpsc::channel(256);
        let outcome = run_anthropic_turn(&provider(url), request, Some(ctx), tx).await;
        let asked = tokio::time::timeout(Duration::from_secs(20), asked).await.expect("fewer requests than answers");
        (outcome, asked.unwrap().into_iter().map(|(_, body)| body).collect())
    }

    #[tokio::test]
    async fn uses_the_limits_the_api_reports_and_returns_thinking_unchanged() {
        let first = [
            json!({ "type": "message_start", "message": { "usage": { "input_tokens": 5, "cache_read_input_tokens": 900, "cache_creation_input_tokens": 95, "output_tokens": 1 } } }),
            start(0, json!({ "type": "thinking", "thinking": "", "signature": "" })),
            delta(0, json!({ "type": "thinking_delta", "thinking": "Let me " })),
            delta(0, json!({ "type": "thinking_delta", "thinking": "look." })),
            delta(0, json!({ "type": "signature_delta", "signature": "sig==" })),
            start(1, json!({ "type": "text", "text": "" })),
            delta(1, json!({ "type": "text_delta", "text": "Looking." })),
            start(2, json!({ "type": "tool_use", "id": "t1", "name": "list_subagents", "input": {} })),
        ];
        let first: Vec<Value> = first.into_iter().chain(stop("tool_use")).collect();
        let last: Vec<Value> =
            [start(0, json!({ "type": "text", "text": "" })), delta(0, json!({ "type": "text_delta", "text": "Done." }))]
                .into_iter()
                .chain(stop("end_turn"))
                .collect();
        let (outcome, asked) = turn(vec![fake::answer(200, "", &described().to_string()), fake::stream(&first), fake::stream(&last)]).await;
        let outcome = outcome.unwrap();
        assert_eq!(asked[1]["max_tokens"], 128_000);
        // The user chose xhigh, which this model lacks.
        assert_eq!(asked[1]["output_config"]["effort"], "high");
        assert_eq!(asked[1]["thinking"], json!({ "type": "adaptive", "display": "summarized" }));
        assert_eq!(
            asked[2]["messages"][1]["content"],
            json!([
                { "type": "thinking", "thinking": "Let me look.", "signature": "sig==" },
                { "type": "text", "text": "Looking." },
                { "type": "tool_use", "id": "t1", "name": "list_subagents", "input": {} },
            ])
        );
        assert_eq!(outcome.assistant_text, "Done.");
        assert_eq!((outcome.reasoning_text.as_str(), noted(&outcome)), ("", vec![(0, "Let me look."), (0, "Looking.")]));
        assert_eq!((outcome.prompt_tokens, outcome.cached_tokens, outcome.completion_tokens), (1000, 900, 40));
        assert_eq!(outcome.context.unwrap().window, 1_000_000);
    }

    #[tokio::test]
    async fn a_broken_or_shortened_reply_says_so() {
        let text = [start(0, json!({ "type": "text", "text": "" })), delta(0, json!({ "type": "text_delta", "text": "Half" }))];
        let info = || fake::answer(404, "", "");
        let (outcome, _) = turn(vec![info(), fake::stream(&text)]).await;
        assert_eq!(outcome.unwrap_err().to_string(), "The connection to Anthropic broke before the reply was finished. Try again.");

        let overloaded = json!({ "type": "error", "error": { "type": "overloaded_error", "message": "Overloaded" } });
        let (outcome, _) = turn(vec![info(), fake::stream(&[&text[..], std::slice::from_ref(&overloaded)].concat())]).await;
        assert_eq!(outcome.unwrap_err().to_string(), "Anthropic stopped the reply: Overloaded.");

        // Before anything was shown, the same error is worth another try. The half tool call must not run.
        let half = [
            start(1, json!({ "type": "tool_use", "id": "t", "name": "list_subagents", "input": {} })),
            delta(1, json!({ "type": "input_json_delta", "partial_json": "{\"a" })),
        ];
        let cut = [&text[..], &half[..], &stop("max_tokens")[..]].concat();
        let (outcome, asked) = turn(vec![info(), fake::stream(&[overloaded]), fake::stream(&cut)]).await;
        let outcome = outcome.unwrap();
        assert!(outcome.assistant_text.starts_with("Half\n\nThe reply was cut off"), "{}", outcome.assistant_text);
        assert!(outcome.tool_trace.is_empty());
        assert_eq!(asked[1]["max_tokens"], 32_000);
    }

    #[tokio::test]
    async fn a_picture_the_server_refuses_does_not_end_the_conversation() {
        let file = fake::sent_picture();
        let refusal = r#"{"type":"error","error":{"type":"invalid_request_error","message":"Could not process image"}}"#;
        let end = [&[start(0, json!({ "type": "text", "text": "Hm." }))][..], &stop("end_turn")[..]].concat();
        let (url, asked) = fake::server(vec![fake::answer(404, "", ""), fake::answer(400, "", refusal), fake::stream(&end)]).await;
        let mut request = fake::request("claude-x", "");
        let say = |role: &str, content: &str| ChatMessage { role: role.into(), content: content.into(), ..request.messages[0].clone() };
        request.messages = vec![say("user", &format!("See ![x]({})", file.display())), say("assistant", "Yes"), say("user", "And now?")];
        let (tx, _rx) = mpsc::channel(256);
        run_anthropic_turn(&provider(url), request, None, tx).await.unwrap();
        let asked = asked.await.unwrap();
        assert_eq!(asked[1].1["messages"][0]["content"][0]["type"], "image");
        assert!(asked[2].1["messages"][0]["content"].as_str().unwrap().contains("refused them: Could not process image."));
        std::fs::remove_file(file).unwrap();
    }

    #[tokio::test]
    async fn a_picture_in_an_answer_is_shown_to_the_model() {
        let file = fake::sent_picture();
        let ask = [
            start(0, json!({ "type": "tool_use", "id": "t1", "name": "ask_user", "input": {} })),
            delta(0, json!({ "type": "input_json_delta", "partial_json": "{\"question\":\"Which header?\"}" })),
        ];
        let end = [start(0, json!({ "type": "text", "text": "I see." }))];
        let events = vec![
            fake::answer(404, "", ""),
            fake::stream(&[&ask[..], &stop("tool_use")[..]].concat()),
            fake::stream(&[&end[..], &stop("end_turn")[..]].concat()),
        ];
        let (url, asked) = fake::server(events).await;
        let answer = format!("This one\n\n![header.png]({})", file.display());
        let mut ctx = crate::permission::tests::turn(nb_core::AutonomyPolicy::FullBypass, Some(&answer)).0;
        ctx.capabilities.can_dispatch_subagents = true;
        let (tx, _rx) = mpsc::channel(256);
        run_anthropic_turn(&provider(url), fake::request("claude-x", "ping"), Some(ctx), tx).await.unwrap();
        let result = &asked.await.unwrap()[2].1["messages"][2]["content"][0];
        assert_eq!((&result["type"], &result["content"][0]["type"]), (&json!("tool_result"), &json!("image")), "{result}");
        assert!(result["content"][1]["text"].as_str().unwrap().contains("This one"));
        std::fs::remove_file(file).unwrap();
    }

    #[tokio::test]
    async fn lists_models_across_pages_with_real_limits() {
        let mut small = described();
        small["id"] = "claude-small".into();
        small["capabilities"]["effort"] = json!({ "supported": false });
        let page = |item: Value, more: bool| json!({ "data": [item.clone()], "has_more": more, "last_id": item["id"] }).to_string();
        let (url, asked) =
            fake::server(vec![fake::answer(200, "", &page(described(), true)), fake::answer(200, "", &page(small, false))]).await;
        let models = discover_anthropic_models(&provider(url)).await.unwrap();
        assert_eq!(models[0]["context_window"], 1_000_000);
        assert_eq!(models[0]["reasoning_efforts"], json!(["low", "medium", "high"]));
        assert_eq!((&models[1]["id"], &models[1]["reasoning_efforts"]), (&json!("claude-small"), &json!([])));
        assert_eq!(asked.await.unwrap()[1].0, "/v1/models?limit=1000&after_id=claude-x");
    }

    #[tokio::test]
    async fn fast_mode_gives_way_when_its_limit_is_reached() {
        assert_eq!(speeds("https://api.anthropic.com/v1/models", "claude-fable-5-2").len(), 1);
        assert!(speeds("https://api.anthropic.com/v1", "claude-opus-5-6").is_empty());
        assert!(speeds("https://proxy.example.net/v1", "claude-fable-5-2").is_empty());

        let text = [start(0, json!({ "type": "text", "text": "" })), delta(0, json!({ "type": "text_delta", "text": "Done." }))];
        let end = [&text[..], &stop("end_turn")[..]].concat();
        let limit = r#"{"type":"error","error":{"type":"rate_limit_error","message":"Fast mode limit reached"}}"#;
        let (url, asked) = fake::server(vec![fake::answer(404, "", ""), fake::answer(429, "", limit), fake::stream(&end)]).await;
        let (tx, _rx) = mpsc::channel(256);
        let request = ModelRequest { speed: "fast".into(), ..fake::request("claude-opus-5-5", "ping") };
        let outcome = run_anthropic_turn(&provider(url), request, None, tx).await.unwrap();
        let asked = asked.await.unwrap();
        assert_eq!((&asked[1].1["speed"], &asked[2].1["speed"]), (&json!("fast"), &Value::Null));
        assert_eq!(outcome.assistant_text, "Done.");
        assert!(outcome.reasoning_text.contains("usual speed"));
    }

    #[test]
    fn the_conversation_starts_with_the_user_and_takes_turns() {
        let mut request = fake::request("claude-x", "one");
        let say = |role: &str, content: &str| ChatMessage { role: role.into(), content: content.into(), ..request.messages[0].clone() };
        request.messages = vec![
            say("assistant", "Welcome"),
            say("user", "one"),
            say("assistant", " "),
            say("user", "two"),
            say("assistant", "ok"),
            say("user", "three"),
        ];
        assert_eq!(
            json!(wire_history(&request, false)),
            json!([{ "role": "user", "content": "one\n\ntwo" }, { "role": "assistant", "content": "ok" }, { "role": "user", "content": "three" }])
        );
    }

    #[tokio::test]
    async fn executes_more_than_32_tool_rounds_without_round_cap() {
        let round = |n: usize| {
            let call = start(0, json!({ "type": "tool_use", "id": format!("toolu_{n}"), "name": "list_subagents", "input": {} }));
            fake::stream(&[&[call][..], &stop("tool_use")[..]].concat())
        };
        let end = [start(0, json!({ "type": "text", "text": "All done" })), stop("end_turn")[0].clone(), stop("end_turn")[1].clone()];
        let mut answers = vec![fake::answer(404, "", "")];
        answers.extend((0..36).map(round));
        answers.push(fake::stream(&end));
        let outcome = turn(answers).await.0.unwrap();
        assert_eq!(outcome.tool_trace.len(), 36);
        assert!(outcome.tool_trace.iter().all(|t| t["is_error"] == false));
        assert_eq!(outcome.finish_reason, "end_turn");
    }

    #[tokio::test]
    async fn what_claude_read_includes_what_was_cached() {
        let (mut reply, mut outcome) = (Reply::default(), TurnOutcome::default());
        let (tx, _rx) = mpsc::channel(8);
        // The second count corrects the first.
        for usage in [
            json!({ "input_tokens": 50_000, "output_tokens": 1 }),
            json!({ "input_tokens": 2, "cache_read_input_tokens": 42_000, "cache_creation_input_tokens": 1_800, "output_tokens": 367 }),
        ] {
            reply.count(&usage, &mut outcome, &tx).await;
        }
        assert_eq!(outcome.tokens(), Tokens { read: 43_802, cached: 42_000, cache_writes: 1_800, written: 367 });
    }

    #[test]
    fn zero_copy_anthropic_body_matches_legacy_value_builder_byte_for_byte() {
        let model = "claude-opus-5-6";
        let max_tokens = 16_384u64;
        let system_prompt = "You are a careful engineer.";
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
        let tools = crate::tools::builtin_tool_defs_shared(&all_caps, false);
        let messages = vec![json!({
            "role": "user",
            "content": [
                { "type": "text", "text": "Inspect this screenshot" },
                { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "iVBORw0KGgo=" } }
            ]
        })];

        for (effort, speed, adaptive) in [(Some("high"), Some("fast"), true), (None, None, false), (Some("max"), None, true)] {
            let mut old_body = json!({
                "model": model,
                "max_tokens": max_tokens,
                "stream": true,
                "cache_control": { "type": "ephemeral" },
            });
            if !system_prompt.trim().is_empty() {
                old_body["system"] = json!([{ "type": "text", "text": system_prompt, "cache_control": { "type": "ephemeral" } }]);
            }
            if !tools.is_empty() {
                let tool = |tool: &ToolDef| json!({ "name": tool.name, "description": tool.description, "input_schema": tool.parameters });
                old_body["tools"] = tools.iter().map(|t| tool(t)).collect();
            }
            if let Some(effort) = effort {
                old_body["output_config"] = json!({ "effort": effort });
            }
            if let Some(speed) = speed {
                old_body["speed"] = json!(speed);
            }
            if adaptive {
                old_body["thinking"] = json!({ "type": "adaptive", "display": "summarized" });
            }
            old_body["messages"] = json!(messages);
            let old_bytes = serde_json::to_vec(&old_body).unwrap();

            let new_bytes =
                build_anthropic_body_bytes(model, max_tokens, system_prompt, &tools, &messages, effort, speed, adaptive).unwrap();
            assert_eq!(new_bytes, old_bytes, "Anthropic wire JSON bytes or key order diverged");
        }
    }
}
