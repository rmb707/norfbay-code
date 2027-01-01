//! The models of each provider. The menus, the checks and agents all get the same list from here.

use crate::local_servers;
use nb_core::makers::{Service, service_at};
use nb_core::{ProviderDriverKind, ProviderInstanceConfig, effort_description, effort_label, model_spec, sanitize_model_id};
use nb_providers::{ClusterAndSubStatus, DiscoveredModel, PoolQuota, Speed};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// How long a list is good for. Several places ask at once, and a server's new model should show up soon.
const FRESH: Duration = Duration::from_secs(10);
const A_MOMENT: Duration = Duration::from_secs(2);

/// The levels of a model NB Code doesn't know, and of providers that offer fewer than a model has.
const LOW_TO_XHIGH: &[&str] = &["low", "medium", "high", "xhigh"];
const LOW_TO_HIGH: &[&str] = &["low", "medium", "high"];

#[derive(Clone)]
pub(crate) struct Listed {
    pub models: Vec<Value>,
    /// Whether the provider named them just now.
    pub live: bool,
    pub error: Option<String>,
}

type Kept = Arc<tokio::sync::Mutex<Option<(Instant, Listed)>>>;

static KEPT: LazyLock<Mutex<HashMap<String, Kept>>> = LazyLock::new(Mutex::default);

/// Another address, program or account offers other models.
fn kept(p: &ProviderInstanceConfig) -> Kept {
    let mut all = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
    all.entry(serde_json::to_string(p).unwrap_or_default()).or_default().clone()
}

/// For when someone may have signed in or out.
pub(crate) fn forget() {
    KEPT.lock().unwrap_or_else(PoisonError::into_inner).clear();
    nb_providers::forget_cli_models();
}

/// The models of a provider. Whoever asks meanwhile gets the same answer. `describe` is a model to find out more
/// about, when its agent has not described it yet.
pub(crate) async fn list(p: &ProviderInstanceConfig, describe: Option<&str>) -> Listed {
    let kept = kept(p);
    let mut kept = kept.lock().await;
    if let Some((asked, listed)) = &*kept
        && asked.elapsed() < FRESH
        && listed.error.is_none()
        // What an added agent said is kept with the agent.
        && p.driver != ProviderDriverKind::AcpAgent
    {
        return listed.clone();
    }
    let mut listed = ask(p, describe).await;
    // The last list is better than none while a server is away.
    if let (Some(_), Some((_, before))) = (&listed.error, &*kept) {
        listed.models = before.models.clone();
    }
    *kept = Some((Instant::now(), listed.clone()));
    listed
}

/// The names of a provider's models without asking for them now: from the last list, or else what NB Code knows.
pub(crate) fn known(p: &ProviderInstanceConfig) -> Vec<String> {
    let last = kept(p).try_lock().ok().and_then(|kept| kept.as_ref().map(|(_, listed)| listed.models.clone()));
    let models = last.unwrap_or_else(|| match p.id.as_str() {
        "frontier-orchestrator" => frontier(None, &ClusterAndSubStatus::default(), std::slice::from_ref(p)),
        _ => with_chosen(usual(p), p),
    });
    models.iter().filter_map(|model| model["id"].as_str()).filter(|id| !id.is_empty()).map(String::from).collect()
}

/// Checks that a provider works. Returns what to show and how many models it has.
pub(crate) async fn check(p: &ProviderInstanceConfig) -> anyhow::Result<(String, usize)> {
    let found = nb_providers::check_provider(p).await?;
    let listed = list(p, None).await;
    // Without an answer these are only the usual ones.
    let models = if listed.live { listed.models.len() } else { 0 };
    Ok((found.with_models(models), models))
}

async fn ask(p: &ProviderInstanceConfig, describe: Option<&str>) -> Listed {
    let as_values = |models: Vec<DiscoveredModel>| models.into_iter().map(|model| json!(model)).collect::<Vec<_>>();
    let asked = match p.driver {
        _ if p.id == "persistent-orchestrator" => Ok(usual(p)),
        _ if p.id == "fleet-local" => {
            nb_providers::discover_openai_models(p).await.map(|served| crate::local_models::choices(&served, &nb_core::own_models()))
        }
        // Its address lists everything the service has. These are the ones that stay private.
        ProviderDriverKind::OpenAiCompat if p.id == "fleet-trustedrouter" => Ok(vec![]),
        ProviderDriverKind::OpenAiCompat => nb_providers::discover_openai_models(p).await.map(as_values),
        ProviderDriverKind::AnthropicApi => nb_providers::discover_anthropic_models(p).await,
        ProviderDriverKind::AcpAgent => Ok(crate::coding_agents::models(&p.id, describe).await),
        _ => nb_providers::list_cli_models(p).await.map(|models| said_by_cli(usual(p), models, p)),
    };
    let (asked, error) = match asked {
        Ok(models) => (models, None),
        Err(error) => (vec![], Some(format!("{error:#}"))),
    };
    let live = !asked.is_empty();
    let own = if live { asked } else { usual(p) };
    let own = if p.id == "fleet-local" { with_routed(own, &crate::fleet_harness::fleet_control_plane().await) } else { own };
    // A server that names its models has named them all.
    let mut models = if live && p.driver.cli().is_none() { own } else { with_chosen(own, p) };
    if ["local", "open_router"].contains(&p.provider_tier.as_str()) || p.is_open_weight || p.driver == ProviderDriverKind::OpenAiCompat {
        for model in models.iter_mut().filter_map(Value::as_object_mut) {
            model.entry("supports_custom_max_tokens").or_insert(json!(true));
            model.entry("default_max_tokens").or_insert(Value::Null);
        }
    }
    // Whether they fit in memory can only be said of a server on this computer.
    if p.provider_tier == "local"
        && p.id != "fleet-local"
        && let Some(root) = p.base_url.as_deref().and_then(local_servers::root_here)
    {
        let memory = local_servers::memory_at(&root).await;
        for model in &mut models {
            let known = model["id"].as_str().and_then(|id| memory.get(id).copied());
            model["memory"] = json!(known.unwrap_or_else(|| local_servers::Memory::of(None, false)));
        }
    }
    Listed { models: as_run_by(&p.driver, settled(models)), live, error }
}

/// The models chosen by hand come after the provider's own.
fn with_chosen(mut models: Vec<Value>, p: &ProviderInstanceConfig) -> Vec<Value> {
    // These have names of their own for what they choose between, not those of single computers.
    if ["fleet-local", "persistent-orchestrator"].contains(&p.id.as_str()) {
        return models;
    }
    for id in p.allowed_models.iter().map(|raw| sanitize_model_id(raw)).filter(|id| !id.is_empty()) {
        if !models.iter().any(|model| model["id"].as_str().is_some_and(|known| known.eq_ignore_ascii_case(&id))) {
            models.push(entry(&id, None));
        }
    }
    models
}

/// A model as the menus want it. `efforts` are the levels of a provider that offers fewer than the model has.
fn entry(id: &str, efforts: Option<&[&str]>) -> Value {
    let spec = model_spec(id);
    let mut model = json!({
        "id": id,
        "name": name(id),
        "reasoning_efforts": efforts.or(spec.map(|spec| spec.reasoning_efforts)).unwrap_or(LOW_TO_XHIGH),
    });
    if let Some(spec) = spec {
        model["context_window"] = json!(spec.context_window);
        model["context_window_options"] = json!(spec.context_window_options);
        model["output_limit"] = json!(spec.output_limit);
        model["supports_vision"] = json!(spec.vision);
    }
    model
}

/// The last step for a list: one size for a model, whoever runs it, and one name for each level.
fn settled(mut models: Vec<Value>) -> Vec<Value> {
    for model in &mut models {
        if let Some(spec) = model["id"].as_str().and_then(model_spec) {
            let window = spec.window(model["context_window"].as_u64());
            let own: Vec<u64> = model["context_window_options"].as_array().into_iter().flatten().filter_map(Value::as_u64).collect();
            // A plan can include more than a model starts with.
            let most = spec.context_window_options.last().copied().unwrap_or(window);
            let mut sizes = if own.is_empty() { spec.context_window_options.to_vec() } else { own };
            let limit = if window < spec.context_window { window } else { most };
            sizes.retain(|size| *size <= limit);
            model["context_window"] = json!(window);
            model["context_window_options"] = json!(sizes);
            // The menus offer sizes of their own for a local model without any.
            if sizes.len() < 2
                && let Some(fields) = model.as_object_mut()
            {
                fields.remove("context_window_options");
            }
        }
    }
    with_levels(models)
}

/// What the program that runs the models makes of their sizes.
fn as_run_by(driver: &ProviderDriverKind, mut models: Vec<Value>) -> Vec<Value> {
    for model in &mut models {
        match (driver, model["id"].as_str().and_then(model_spec), model.as_object_mut()) {
            // It has no way to choose the size.
            (ProviderDriverKind::CursorCli, _, Some(fields)) => drop(fields.remove("context_window_options")),
            (ProviderDriverKind::ClaudeCli, Some(spec), Some(fields)) => {
                let window = fields["context_window"].as_u64().map(|window| window.min(spec.window_in_claude_code()));
                fields.insert("context_window".into(), json!(window));
            }
            _ => {}
        }
    }
    models
}

/// How many tokens a model reads at once, as the menus show it. The end of a reply waits for this, so a provider that
/// isn't asked yet, or is slow right now, gets no more than a moment.
pub(crate) async fn window(p: &ProviderInstanceConfig, model: &str) -> Option<u64> {
    let id = sanitize_model_id(model);
    let find =
        |models: &[Value]| models.iter().find(|model| model["id"].as_str().is_some_and(|known| known.eq_ignore_ascii_case(&id))).cloned();
    let last = kept(p).try_lock().ok().and_then(|kept| find(&kept.as_ref()?.1.models));
    let model = match last {
        Some(model) => model,
        None => find(&tokio::time::timeout(A_MOMENT, list(p, None)).await.ok()?.models)?,
    };
    model["context_window"].as_u64()
}

fn with_levels(mut models: Vec<Value>) -> Vec<Value> {
    for model in &mut models {
        model["supports_persistent"] = json!(true);
        let mut levels: Vec<String> =
            model["reasoning_efforts"].as_array().into_iter().flatten().filter_map(|level| level.as_str().map(String::from)).collect();
        if !levels.iter().any(|level| level == "persistent") {
            levels.push("persistent".into());
        }
        let said = model["effort_options"].as_array().cloned().unwrap_or_default();
        let options = levels.iter().map(|level| {
            let said = said.iter().find(|option| option["id"] == *level);
            let words = |field: &str| said.and_then(|option| option[field].as_str()).filter(|text| !text.is_empty());
            json!({
                "id": level,
                "label": effort_label(level).or(words("label")).unwrap_or(level),
                "description": words("description").unwrap_or_else(|| effort_description(level)),
            })
        });
        model["effort_options"] = options.collect();
        model["reasoning_efforts"] = json!(levels);
    }
    models
}

/// Puts what a CLI says about its models over what NB Code knows about them.
fn said_by_cli(mut known: Vec<Value>, listed: Vec<DiscoveredModel>, p: &ProviderInstanceConfig) -> Vec<Value> {
    if listed.is_empty() {
        return vec![];
    }
    let mut models: Vec<Value> = Vec::new();
    for model in listed {
        let at = known.iter().position(|entry| entry["id"].as_str().is_some_and(|id| id.eq_ignore_ascii_case(&model.id)));
        let mut said = at.map_or_else(|| json!({ "id": model.id }), |at| known.remove(at));
        let label = name(&model.id);
        said["name"] = json!(if label == model.id { &model.name } else { &label });
        if model.context_window.is_some() {
            said["context_window"] = json!(model.context_window);
            said["context_window_options"] = json!(model.context_window_options);
        }
        said["supports_vision"] = json!(model.supports_vision);
        // Muse takes more than it reports: its levels are in its own catalog and in its help.
        let silent = model.undescribed || (p.driver == ProviderDriverKind::MuseCli && model.reasoning_efforts.is_empty());
        if !silent || at.is_none() {
            said["effort_options"] = json!(model.effort_options);
            said["reasoning_efforts"] = json!(model.reasoning_efforts);
        }
        said["speeds"] = json!(model.speeds);
        said["modes"] = json!(model.modes);
        models.push(said);
    }
    // Muse can name only the model in use, but keeps a catalog of all it has. Claude Code lists the current models
    // only, but still runs the older ones.
    if matches!(p.driver, ProviderDriverKind::MuseCli | ProviderDriverKind::ClaudeCli) {
        models.append(&mut known);
    }
    if p.driver == ProviderDriverKind::ClaudeCli {
        // Nor does it say that it runs these faster too.
        for older in models.iter_mut().filter(|older| ["claude-opus-5-5", "claude-opus-5"].iter().any(|id| older["id"] == *id)) {
            older["speeds"] = json!([Speed::claude_fast(true)]);
        }
    }
    models
}

fn has_glm_plan(p: &ProviderInstanceConfig) -> bool {
    nb_providers::cli_bridges::claude_address(p).and_then(|url| service_at(&url)).is_some_and(|(service, _)| service == Service::GlmPlan)
}

/// What a provider has as far as NB Code knows, before or instead of asking it.
fn usual(p: &ProviderInstanceConfig) -> Vec<Value> {
    let all = |ids: &[&str]| ids.iter().map(|id| entry(id, None)).collect::<Vec<_>>();
    let fewer = |models: &[(&str, &[&str])]| models.iter().map(|(id, efforts)| entry(id, Some(efforts))).collect::<Vec<_>>();
    match p.driver {
        _ if p.id == "persistent-orchestrator" => all(&["open-router"]),
        _ if p.id == "fleet-local" => crate::local_models::choices(&[], &nb_core::own_models()),
        // It takes no other levels, and quietly lowers one it doesn't know.
        _ if p.id == "fleet-trustedrouter" => all(&[
            "benthecarman/deepseek-v4.1-flash-1214-uncensored",
            "deepseek/deepseek-v4.1-flash",
            "deepseek/deepseek-v4.1-flash-1017",
            "z-ai/glm-5.3-flash",
        ]),
        ProviderDriverKind::AntigravityAcp => {
            let mut models = all(&[
                "gemini-4-neon",
                "gemini-4-carbon",
                "gemini-helium",
                "gemini-4-hydrogen",
                "gemini-pro-orchestrator-neon",
                "gemini-pro-orchestrator",
            ]);
            models.extend(fewer(&[("claude-opus-5-5", LOW_TO_HIGH), ("claude-sonnet-5-5", LOW_TO_HIGH)]));
            models
        }
        // "All plans support GLM-5.4, GLM-5.3 and GLM-5.3-Flash": docs.z.ai/devpack/faq, December 28, 2026.
        ProviderDriverKind::ClaudeCli if has_glm_plan(p) => all(&["glm-5.4", "glm-5.3", "glm-5.3-flash"]),
        ProviderDriverKind::ClaudeCli | ProviderDriverKind::AnthropicApi => {
            let mut models = all(&[
                "claude-fable-5-2",
                "claude-opus-5-6",
                "claude-sonnet-5-6",
                "claude-opus-5-5",
                "claude-sonnet-5-5",
                "claude-haiku-5-5",
                "claude-fable-5-1",
                "claude-fable-5",
                "claude-opus-5",
                "claude-opus-4-8",
                "claude-sonnet-5",
                "claude-sonnet-4-6",
                "claude-haiku-4-5-20251001",
            ]);
            // Claude Code has a level of its own on top.
            for model in models.iter_mut().filter(|_| p.driver == ProviderDriverKind::ClaudeCli) {
                if let Some(levels) = model["reasoning_efforts"].as_array_mut().filter(|levels| levels.contains(&json!("xhigh"))) {
                    levels.push(json!("ultra"));
                }
            }
            models
        }
        ProviderDriverKind::MuseCli => {
            let folder = std::env::home_dir().unwrap_or_default().join(".local/share/muse/model-catalog");
            muse_catalog(&folder).unwrap_or_else(|| {
                all(&["muse-wonder-1.0", "muse-wonder-full-1.0", "muse-ember-1.1", "muse-ember-1.0", "muse-spark-1.3", "muse-spark-1.2"])
            })
        }
        ProviderDriverKind::CodexCli => all(&[
            "gpt-6.3-astra",
            "gpt-6.2-astra",
            "gpt-6.2-sol",
            "gpt-6.1-sol",
            "gpt-6.1-terra",
            "gpt-6-astra",
            "gpt-6-sol",
            "gpt-6-luna",
            "gpt-5.6-sol",
            "gpt-5.6-terra",
            "gpt-5.6-luna",
        ]),
        ProviderDriverKind::CursorCli => fewer(&[
            ("auto", LOW_TO_XHIGH),
            ("grok-4.7", LOW_TO_XHIGH),
            ("grok-4.6", LOW_TO_XHIGH),
            ("grok-4.5", &["high"]),
            ("composer-2.5", &["high"]),
            ("claude-fable-5-2", LOW_TO_XHIGH),
            ("claude-opus-5-6", LOW_TO_XHIGH),
            ("claude-sonnet-5-6", LOW_TO_XHIGH),
            ("claude-opus-5-5", LOW_TO_XHIGH),
            ("claude-sonnet-5-5", LOW_TO_XHIGH),
            ("gemini-4-neon", LOW_TO_XHIGH),
            ("gemini-4-carbon", LOW_TO_HIGH),
            ("gpt-5.6-sol", &["high", "xhigh"]),
            ("gpt-6-luna", LOW_TO_XHIGH),
            ("muse-ember-1.1", LOW_TO_XHIGH),
            ("kimi-k3", &["low", "high"]),
            ("glm-5.3", &["low", "high"]),
            ("deepseek-v4.1-flash", LOW_TO_HIGH),
        ]),
        ProviderDriverKind::GrokAcp => fewer(&[
            ("grok-4.7", &["high"]),
            ("grok-4.7-build-fast", &["medium", "high"]),
            ("grok-4.6", &["high"]),
            ("grok-4.5", &["high"]),
        ]),
        _ => all(&[&sanitize_model_id(&p.default_model)]),
    }
}

/// Meta Muse Code writes down every model it has, with its real size and levels.
fn muse_catalog(folder: &Path) -> Option<Vec<Value>> {
    let mut files: Vec<_> = std::fs::read_dir(folder).ok()?.flatten().map(|file| file.path()).collect();
    files.retain(|file| file.extension().is_some_and(|kind| kind == "json"));
    files.sort();
    files.iter().rev().find_map(|file| {
        let catalog: Value = serde_json::from_str(&std::fs::read_to_string(file).ok()?).ok()?;
        let rows = catalog["rows"].as_array()?.iter().filter(|row| row["visibility"] == "visible");
        let models: Vec<Value> = rows.filter_map(muse_model).collect();
        (!models.is_empty()).then_some(models)
    })
}

fn muse_model(row: &Value) -> Option<Value> {
    let mut model = entry(row["model_id"].as_str()?, None);
    if let Some(size) = row["context_limit"].as_u64().filter(|size| *size > 0) {
        model["context_window"] = json!(size);
    }
    if let Some(limit) = row["output_limit"].as_u64() {
        model["output_limit"] = json!(limit);
    }
    model["supports_vision"] = json!(true);
    let mut options: Vec<Value> = Vec::new();
    for variant in row["reasoning_effort_variants"].as_array().into_iter().flatten() {
        let level = variant["tier"].as_str().unwrap_or_default().trim().to_lowercase();
        if !level.is_empty() && !options.iter().any(|option| option["id"] == level) {
            options.push(json!({ "id": level, "description": variant["description"] }));
        }
    }
    if !options.is_empty() {
        // It takes this one as well, though the catalog doesn't have it.
        if !options.iter().any(|option| option["id"] == "ultra") {
            options.push(json!({ "id": "ultra" }));
        }
        model["reasoning_efforts"] = options.iter().map(|option| option["id"].clone()).collect();
        model["effort_options"] = json!(options);
    }
    Some(model)
}

/// Adds the subscriptions that the owner's router can use with NB Code's own tools instead of the maker's.
fn with_routed(mut models: Vec<Value>, router: &Value) -> Vec<Value> {
    for routed in router.pointer("/tiers/subscription").and_then(Value::as_array).into_iter().flatten() {
        let Some(id) = routed["model"].as_str().filter(|id| !id.is_empty() && routed["enabled"] == true) else { continue };
        if models.iter().any(|model| model["id"] == id) {
            continue;
        }
        let mut model = entry(id, None);
        model["name"] = json!(format!("{} (via NB)", name(id)));
        if let Some(limit) = routed["maxInputTokens"].as_u64() {
            model["context_window"] = json!(limit);
        }
        if let Some(sees) = routed["vision"].as_bool() {
            model["supports_vision"] = json!(sees);
        }
        model["supports_custom_max_tokens"] = json!(false);
        model["routed_via_harness"] = json!(true);
        model["protocol"] = routed["protocol"].clone();
        models.push(model);
    }
    models
}

/// What the Frontier Orchestrator can choose between: each plan with what is left of it, as the usage page shows it.
/// The router's `catalog` says which there are and which model each would use.
pub(crate) fn frontier(catalog: Option<&Value>, status: &ClusterAndSubStatus, providers: &[ProviderInstanceConfig]) -> Vec<Value> {
    // An account the person turned on goes before the one that was found here.
    let of = |driver, found: &str| {
        let on = providers.iter().find(|p| p.enabled && p.driver == driver);
        on.map_or_else(|| found.to_string(), |p| p.id.clone())
    };
    let usual = [
        json!({ "id": "auto" }),
        json!({ "id": "claude", "providerId": of(ProviderDriverKind::ClaudeCli, "claude-code") }),
        json!({ "id": "antigravity" }),
        json!({ "id": "cursor" }),
        json!({ "id": "codex", "providerId": of(ProviderDriverKind::CodexCli, "codex") }),
    ];
    let offered = catalog.and_then(|catalog| catalog["frontierOptions"].as_array()).filter(|offered| !offered.is_empty());
    let mut options: Vec<Value> = Vec::new();
    let mut used_up: Vec<String> = Vec::new();
    for offer in offered.map_or(&usual[..], Vec::as_slice) {
        let Some(id) = offer["pool"].as_str().or(offer["id"].as_str()).map(str::trim).filter(|id| !id.is_empty()) else { continue };
        let provider = offer["providerId"].as_str().unwrap_or(id);
        let auto = id.eq_ignore_ascii_case("auto");
        let model = sanitize_model_id(offer["model"].as_str().unwrap_or_default());
        let plan = match provider {
            "claude-code" => "Claude Code",
            "codex" => "OpenAI Codex",
            "antigravity" => "Antigravity",
            "cursor" => "Cursor",
            "muse" => "Muse Code",
            _ => providers.iter().find(|p| p.id == provider).map_or("Frontier", |p| p.display_name.as_str()),
        };
        let label = match model.as_str() {
            _ if auto => "Auto (Highest Headroom)".to_string(),
            "" => plan.to_string(),
            model => format!("{plan} · {}", name(model)),
        };
        let used = if model.is_empty() {
            providers.iter().find(|p| p.id == provider).map(|p| sanitize_model_id(&p.default_model)).unwrap_or_default()
        } else {
            model
        };
        let pool = status.pool_of(provider).filter(|_| !auto);
        if pool.is_some_and(|pool| pool.is_used_up(chrono::Utc::now())) {
            used_up.push(id.to_string());
        }
        let left = pool.and_then(|pool| pool.left_percent).map(|left| json!(left));
        let said = |pool: &PoolQuota| (!pool.status.is_empty() && pool.status != "unknown").then(|| json!(pool.status));
        options.push(json!({
            "id": id,
            "name": label,
            "context_window": model_spec(&used).map(|spec| spec.context_window),
            "reasoning_efforts": nb_core::model_catalog::ALL_EFFORTS,
            "supports_vision": true,
            "preferred_pool": (!auto).then_some(id),
            "quota_pool": pool.map(|pool| &pool.pool),
            "remaining_percent": left.unwrap_or_else(|| offer["remainingPercent"].clone()),
            "status": pool.and_then(said).or_else(|| offer["status"].as_str().map(|status| json!(status))).unwrap_or(json!("unknown")),
            "routed_via_harness": offer["routedViaHarness"].as_bool().unwrap_or(false),
            "protocol": offer["protocol"],
        }));
    }
    // It goes to the plan with the most left, so what holds for that one holds for it.
    let left = |option: &Value| option["remaining_percent"].as_f64().unwrap_or(-1.0);
    // One whose 5 hours are used up comes last, however much of its week is left.
    let open = |option: &Value| !used_up.iter().any(|id| option["id"] == id.as_str());
    let order = |a: &&Value, b: &&Value| open(a).cmp(&open(b)).then_with(|| left(a).total_cmp(&left(b)));
    let best = options.iter().filter(|option| option["id"] != "auto").max_by(order).cloned();
    if let (Some(auto), Some(best)) = (options.iter_mut().find(|option| option["id"] == "auto"), best) {
        // Whoever shows the figure has to know whose it is. Nothing is routed by this.
        if auto["remaining_percent"].is_null() {
            auto["quota_pool"] = best["quota_pool"].clone();
        }
        for field in ["context_window", "remaining_percent"] {
            if auto[field].is_null() {
                auto[field] = best[field].clone();
            }
        }
        if auto["status"] == "unknown" {
            auto["status"] = json!("available");
        }
    }
    with_levels(options)
}

/// What a model is called in the menus.
pub(crate) fn name(id: &str) -> String {
    let id = sanitize_model_id(id);
    model_spec(&id).map_or_else(|| name_from(&id), |spec| spec.name.to_string())
}

/// A name for a model that came out after this version of NB Code.
fn name_from(raw: &str) -> String {
    let base = raw.rsplit('/').next().unwrap_or(raw).trim();
    if let Some(name) = crate::local_models::name(base) {
        return name;
    }
    if let Some(rest) = base.strip_prefix("claude-") {
        let mut parts: Vec<String> = Vec::new();
        let toks: Vec<&str> = rest.split('-').collect();
        let mut i = 0;
        while i < toks.len() {
            let t = toks[i];
            if t.chars().all(|c| c.is_ascii_digit())
                && i + 1 < toks.len()
                && toks[i + 1].len() <= 2
                && toks[i + 1].chars().all(|c| c.is_ascii_digit())
            {
                parts.push(format!("{t}.{}", toks[i + 1]));
                i += 2;
            } else if t.len() == 8 && t.chars().all(|c| c.is_ascii_digit()) {
                i += 1;
            } else {
                let mut ch = t.chars();
                if let Some(first) = ch.next() {
                    parts.push(format!("{}{}", first.to_ascii_uppercase(), ch.as_str()));
                }
                i += 1;
            }
        }
        return format!("Claude {}", parts.join(" "));
    }
    base.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn provider(id: &str, driver: &str) -> ProviderInstanceConfig {
        serde_json::from_value(json!({
            "id": id, "display_name": id, "driver": driver, "enabled": true, "is_open_weight": false,
            "default_model": "", "allowed_models": [],
        }))
        .unwrap()
    }

    fn of<'a>(models: &'a [Value], id: &str) -> &'a Value {
        models.iter().find(|model| model["id"] == id).unwrap_or_else(|| panic!("{id} is not there"))
    }

    /// A server that names these models and nothing else about them.
    async fn hub(models: &[&str]) -> ProviderInstanceConfig {
        let data: Vec<Value> = models.iter().map(|id| json!({ "id": id })).collect();
        let list = json!({ "data": data });
        let app = axum::Router::new().route("/v1/models", axum::routing::get(move || async move { axum::Json(list) }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut hub = provider(&nb_core::new_id("test-hub"), "claude_cli");
        hub.base_url = Some(format!("http://{}", listener.local_addr().unwrap()));
        // Claude Code itself has nothing to add.
        hub.binary_path = Some(if cfg!(windows) { r"C:\Windows\System32\find.exe" } else { "/usr/bin/false" }.into());
        tokio::spawn(async move { axum::serve(listener, app).await });
        hub
    }

    #[tokio::test]
    async fn an_own_server_offers_every_level_of_the_older_models_too() {
        let hub = hub(&["t3-oauth-claude-opus-5-5", "claude-sonnet-5-5", "claude-fable-5-1", "claude-opus-5", "claude-sonnet-5"]).await;
        let listed = list(&hub, None).await;
        assert!(listed.live && listed.error.is_none(), "{:?}", listed.error);
        for id in ["claude-opus-5-5", "claude-sonnet-5-5", "claude-fable-5-1", "claude-opus-5", "claude-sonnet-5", "claude-opus-4-8"] {
            let efforts = &of(&listed.models, id)["reasoning_efforts"];
            assert_eq!(*efforts, json!(["low", "medium", "high", "xhigh", "max", "ultra", "persistent"]), "{id}");
        }
        let (said, count) = check(&hub).await.unwrap();
        assert_eq!((count, known(&hub).len()), (listed.models.len(), listed.models.len()));
        assert_eq!(said, format!("Connected to your server · {count} models"));
        assert_eq!(nb_providers::signed_in(&hub).await, Some(true));
    }

    #[tokio::test]
    async fn a_glm_plan_has_its_own_models_in_claude_code_and_none_of_claudes() {
        let mut plan = provider(&nb_core::new_id("glm"), "claude_cli");
        plan.base_url = Some("https://api.z.ai/api/anthropic".into());
        let listed = list(&plan, None).await;
        assert!(listed.error.is_none(), "{:?}", listed.error);
        let ids: Vec<&str> = listed.models.iter().filter_map(|model| model["id"].as_str()).collect();
        assert_eq!(ids, ["glm-5.4", "glm-5.3", "glm-5.3-flash"]);
        let model = of(&listed.models, "glm-5.4");
        assert_eq!((&model["context_window"], &model["context_window_options"]), (&json!(200_000), &json!([200_000, 1_000_000])));
        assert_eq!(model["reasoning_efforts"], json!(["low", "high", "max", "persistent"]));
    }

    #[test]
    fn a_model_has_one_size_and_a_level_one_name_with_every_provider() {
        let routed = json!({ "tiers": { "subscription": [
            { "model": "gemini-4-neon", "enabled": true },
            { "model": "claude-fable-5-2", "enabled": true, "maxInputTokens": 2_000_000 },
            { "model": "someone-else-1", "enabled": true, "maxInputTokens": 90_000 },
            { "model": "gemini-helium", "enabled": false },
        ] } });
        let options = json!({ "frontierOptions": [
            { "id": "antigravity", "model": "gemini-4-neon" }, { "id": "claude", "providerId": "claude-code", "model": "claude-fable-5-2" },
        ] });
        let usual = |id: &str, driver: &str| settled(usual(&provider(id, driver)));
        let local = settled(with_routed(usual("fleet-local", "open_ai_compat"), &routed));
        assert_eq!(of(&local, "someone-else-1")["context_window"], 90_000);
        assert_eq!(of(&local, "gemini-4-neon")["name"], "Gemini Neon (via NB)");
        assert_eq!(local.len(), 7);
        let frontier = frontier(Some(&options), &ClusterAndSubStatus::default(), &[]);
        let lists = [
            usual("antigravity", "antigravity_acp"),
            usual("claude-code", "claude_cli"),
            usual("anthropic-api", "anthropic_api"),
            usual("cursor", "cursor_cli"),
            local,
            frontier.clone(),
            usual("work-codex", "codex_cli"),
            usual("fleet-trustedrouter", "open_ai_compat"),
            usual("persistent-orchestrator", "open_ai_compat"),
        ];
        assert_eq!(of(&frontier, "antigravity")["context_window"], 1_000_000);
        assert_eq!(of(&frontier, "claude")["context_window"], 1_000_000);
        for (id, times) in [("gemini-4-neon", 3), ("claude-fable-5-2", 4), ("claude-opus-5-5", 4), ("claude-sonnet-5-5", 4)] {
            let sizes: Vec<_> = lists.iter().flatten().filter(|model| model["id"] == id).map(|model| &model["context_window"]).collect();
            assert_eq!(sizes, vec![&json!(1_000_000); times], "{id}");
        }
        let names = HashMap::from([
            ("low", "Low"),
            ("medium", "Medium"),
            ("high", "High"),
            ("xhigh", "Extra High"),
            ("max", "Max"),
            ("ultra", "Ultra"),
            ("persistent", "Persistent ∞"),
        ]);
        for model in lists.iter().flatten() {
            let options = model["effort_options"].as_array().unwrap();
            let ids: Vec<_> = options.iter().map(|option| option["id"].clone()).collect();
            assert_eq!(json!(ids), model["reasoning_efforts"], "{}", model["id"]);
            assert_eq!(ids.last(), Some(&json!("persistent")));
            for option in options {
                if let Some(name) = names.get(option["id"].as_str().unwrap()) {
                    assert_eq!(option["label"], *name, "{}", model["id"]);
                }
            }
        }
    }

    #[test]
    fn claude_code_starts_some_models_with_the_smaller_size() {
        let claude = provider("claude-code", "claude_cli");
        let models = as_run_by(&claude.driver, settled(usual(&claude)));
        for id in ["claude-fable-5", "claude-fable-5-1", "claude-fable-5-2", "claude-sonnet-4-6"] {
            let model = of(&models, id);
            // The menu sends a size only when it is not the one the model starts with.
            assert_eq!(
                (&model["context_window"], &model["context_window_options"]),
                (&json!(200_000), &json!([200_000, 1_000_000])),
                "{id}"
            );
        }
        assert_eq!(of(&models, "claude-opus-5-6")["context_window"], 1_000_000);
        let told = as_run_by(
            &claude.driver,
            settled(vec![json!({ "id": "claude-opus-5-6", "context_window": 150_000 }), json!({ "id": "own-1" })]),
        );
        assert_eq!((&told[0]["context_window"], &told[1]["context_window"]), (&json!(150_000), &Value::Null));
    }

    #[tokio::test]
    async fn the_routers_smaller_limit_counts_in_the_menus_and_for_compaction() {
        let routed = json!({ "tiers": { "subscription": [
            { "model": "gemini-4-neon", "enabled": true, "maxInputTokens": 262_144 },
            { "model": "claude-fable-5-2", "enabled": true, "maxInputTokens": 200_000 },
            { "model": "claude-opus-5-6", "enabled": true, "maxInputTokens": 2_000_000 },
            { "model": "newcomer-1", "enabled": true },
        ] } });
        let mut router = provider(&nb_core::new_id("test-router"), "open_ai_compat");
        router.base_url = Some("http://127.0.0.1:1/v1".into());
        let models = settled(with_routed(vec![], &routed));
        for (id, limit) in [("gemini-4-neon", 262_144), ("claude-fable-5-2", 200_000), ("claude-opus-5-6", 1_000_000)] {
            assert_eq!(of(&models, id)["context_window"], limit, "{id} in the menus");
            // An older list does: nobody answers at this address.
            let asked = Instant::now().checked_sub(FRESH * 6).unwrap_or_else(Instant::now);
            *kept(&router).lock().await = Some((asked, Listed { models: models.clone(), live: true, error: None }));
            assert_eq!(crate::api::said_context_window(&router, id, None).await, limit, "{id} for compaction");
            assert_eq!(crate::api::said_context_window(&router, id, Some(1_000_000)).await, limit, "{id} after a reply");
        }
        assert_eq!(crate::api::said_context_window(&router, "gemini-4-neon", Some(100_000)).await, 100_000);
        assert_eq!(of(&models, "newcomer-1")["context_window"], Value::Null, "nobody said what it takes");
        assert_eq!(crate::api::said_context_window(&router, "newcomer-1", Some(1_000_000)).await, 1_000_000, "its reply knows best");
        assert_eq!(crate::api::said_context_window(&router, "newcomer-1", None).await, 262_144);
        let (kept, at) = (kept(&router), Instant::now());
        let _asking = kept.lock().await;
        assert_eq!(window(&router, "gemini-4-neon").await, None);
        assert!(at.elapsed() < Duration::from_secs(20), "somebody else's question to a slow server holds nobody up");
    }

    #[test]
    fn a_provider_that_allows_less_is_believed() {
        let models = settled(vec![
            json!({ "id": "claude-sonnet-4-6", "context_window": 200_000 }),
            json!({ "id": "gpt-6.3-astra", "context_window": 272_000, "context_window_options": [272_000, 872_000] }),
            json!({ "id": "own-1", "context_window": 32_000, "effort_options": [{ "id": "deep", "label": "Deep", "description": "Slow" }], "reasoning_efforts": ["deep"] }),
        ]);
        let sizes = |at: usize| (&models[at]["context_window"], &models[at]["context_window_options"]);
        assert_eq!(sizes(0), (&json!(200_000), &Value::Null));
        assert_eq!(sizes(1), (&json!(272_000), &json!([272_000, 872_000])));
        assert_eq!((sizes(2).0, &models[2]["effort_options"][0]["label"]), (&json!(32_000), &json!("Deep")));
    }

    #[test]
    fn the_orchestrator_shows_what_the_usage_page_shows() {
        let status = ClusterAndSubStatus {
            pools: serde_json::from_value(json!([
                { "pool": "antigravity", "left_percent": 81.5, "status": "healthy" },
                { "pool": "cursor", "left_percent": 12.0, "status": "low" },
                { "pool": "codex", "left_percent": null, "status": "unknown" },
            ]))
            .unwrap(),
            ..Default::default()
        };
        let catalog = json!({ "frontierOptions": [
            { "id": "auto", "status": null, "remainingPercent": null },
            { "id": "antigravity", "providerId": "antigravity", "model": "gemini-4-neon", "remainingPercent": null, "status": "unknown" },
            { "id": "cursor", "providerId": "cursor", "model": "grok-4.7-high", "remainingPercent": null, "status": "unknown" },
            { "id": "codex", "providerId": "work-codex", "model": "gpt-6.3-astra", "remainingPercent": 40, "status": "healthy" },
        ] });
        // With the router away, NB Code offers the same.
        for catalog in [Some(&catalog), None] {
            let options = frontier(catalog, &status, &[]);
            let quota = |id: &str| (of(&options, id)["remaining_percent"].as_f64(), of(&options, id)["status"].as_str().unwrap());
            assert_eq!(quota("antigravity"), (Some(81.5), "healthy"));
            assert_eq!(quota("cursor"), (Some(12.0), "low"));
            assert_eq!(quota("auto"), (Some(81.5), "available"));
            assert_eq!(quota("codex"), if catalog.is_some() { (Some(40.0), "healthy") } else { (None, "unknown") });
        }
        let options = frontier(Some(&catalog), &status, &[]);
        assert_eq!((&of(&options, "auto")["context_window"], &of(&options, "auto")["preferred_pool"]), (&json!(1_000_000), &Value::Null));
        // Auto has its figure from the best one and says so, but stays free to go anywhere.
        assert_eq!(of(&options, "auto")["quota_pool"], "antigravity");
        assert_eq!(of(&options, "antigravity")["preferred_pool"], "antigravity");
        // Its 5 hours are used up, which an old reading doesn't say in its status.
        for said in ["exhausted", "stale"] {
            let mut waits = status.clone();
            waits.pools[0].status = said.into();
            let hours = json!([{ "label": "5-hour", "used_percent": 100.0, "left_percent": 0.0, "duration_minutes": 300, "will_deplete_before_reset": false, "pace_state": "exhausted" }]);
            waits.pools[0].windows = serde_json::from_value(hours).unwrap();
            let auto = of(&frontier(Some(&catalog), &waits, &[]), "auto").clone();
            assert_eq!((&auto["remaining_percent"], &auto["quota_pool"]), (&json!(40), &Value::Null), "{said}");
        }
        let said = json!({ "frontierOptions": [{ "id": "auto", "remainingPercent": 50 }, { "id": "cursor" }] });
        let own = frontier(Some(&said), &status, &[]);
        assert_eq!((&of(&own, "auto")["remaining_percent"], &of(&own, "auto")["quota_pool"]), (&json!(50), &Value::Null));
        assert_eq!(of(&options, "cursor")["name"], "Cursor · Grok 4.7 High");
        assert_eq!(of(&options, "cursor")["context_window"], 256_000);
    }

    #[test]
    fn known_models_are_there_before_anyone_asked() {
        for (id, driver) in [
            ("antigravity", "antigravity_acp"),
            ("claude-code", "claude_cli"),
            ("work-codex", "codex_cli"),
            ("muse", "muse_cli"),
            ("frontier-orchestrator", "open_ai_compat"),
        ] {
            assert!(known(&provider(id, driver)).len() > 3, "{id}");
        }
        let mut local = provider("fleet-local", "open_ai_compat");
        local.allowed_models = vec!["one-computer".into()];
        assert_eq!(known(&local).len(), 4);
        let mut codex = provider("codex", "codex_cli");
        codex.allowed_models = vec!["GPT-6-sol".into(), "gpt-chosen".into()];
        assert_eq!(known(&codex).iter().filter(|id| id.contains("sol") || *id == "gpt-chosen").count(), 5);
    }

    #[test]
    fn muse_reads_its_own_catalog() {
        let folder = nb_core::files::Temporary::at(std::env::temp_dir().join(nb_core::new_id("muse")));
        std::fs::create_dir_all(&*folder).unwrap();
        assert!(muse_catalog(&folder).is_none());
        let catalog = json!({ "rows": [
            { "model_id": "muse-new-2", "visibility": "visible", "context_limit": 500_000,
              "reasoning_effort_variants": [{ "tier": "Low", "description": "Quick" }, { "tier": "xhigh" }] },
            { "model_id": "muse-wonder-1.0", "visibility": "visible", "context_limit": 1_007_997, "reasoning_effort_variants": [] },
            { "model_id": "muse-secret", "visibility": "hidden" },
        ] });
        std::fs::write(folder.join("1.json"), catalog.to_string()).unwrap();
        std::fs::write(folder.join("2.json"), "half a fi").unwrap();
        let models = settled(muse_catalog(&folder).unwrap());
        assert_eq!(models.len(), 2);
        assert_eq!(
            (&models[0]["context_window"], &models[0]["reasoning_efforts"]),
            (&json!(500_000), &json!(["low", "xhigh", "ultra", "persistent"]))
        );
        assert_eq!(
            (&models[0]["effort_options"][0]["description"], &models[0]["effort_options"][1]["label"]),
            (&json!("Quick"), &json!("Extra High"))
        );
        assert_eq!(models[1]["reasoning_efforts"].as_array().unwrap().len(), 8);
    }

    #[test]
    fn a_new_model_gets_a_readable_name() {
        assert_eq!(name("claude-opus-5-7"), "Claude Opus 5.7");
        assert_eq!(name("claude-sonnet-5-9-20271221"), "Claude Sonnet 5.9");
        assert_eq!(name("t3-oauth-claude-opus-5-6"), "Claude Opus 5.6");
        assert_eq!(name("vendor/custom-model-v2"), "custom-model-v2");
        assert_eq!(name("local-auto"), "Auto · Balanced Cluster");
    }

    #[test]
    fn a_cli_decides_what_its_models_can_do() {
        let listed = |id: &str, name: &str, window: Option<u64>, efforts: &[&str]| -> nb_providers::DiscoveredModel {
            serde_json::from_value(json!({
                "id": id, "name": name, "context_window": window, "context_window_options": [], "reasoning_efforts": efforts,
                "supports_vision": true,
            }))
            .unwrap()
        };
        let known = || {
            vec![
                json!({ "id": "claude-old", "name": "Claude Old" }),
                json!({ "id": "claude-haiku-5-5", "name": "x", "context_window": 200_000, "reasoning_efforts": ["low"] }),
            ]
        };
        let provider = |driver: &str| provider("p", driver);
        let fresh =
            || vec![listed("claude-new-9", "New", None, &[]), listed("claude-haiku-5-5", "claude-haiku-5-5", None, &["low", "max"])];
        let models = said_by_cli(known(), fresh(), &provider("claude_cli"));
        let ids: Vec<&str> = models.iter().filter_map(|model| model["id"].as_str()).collect();
        assert_eq!(ids, ["claude-new-9", "claude-haiku-5-5", "claude-old"]);
        assert_eq!(models[1]["reasoning_efforts"], json!(["low", "max"]));
        assert_eq!((&models[1]["name"], &models[1]["context_window"]), (&json!("Claude Haiku 5.5"), &json!(200_000)));
        assert!(models[0]["context_window"].is_null());
        // Codex lists everything it runs, so a model it left out is gone.
        assert_eq!(said_by_cli(known(), fresh(), &provider("codex_cli")).len(), 2);
        // Older models have a fast mode as well, whether this version of Claude Code or an own server names them.
        let models =
            said_by_cli(vec![json!({ "id": "claude-opus-5" })], vec![listed("claude-opus-5-5", "", None, &[])], &provider("claude_cli"));
        assert_eq!((&models[0]["speeds"][0]["id"], &models[1]["speeds"][0]["id"]), (&json!("fast"), &json!("fast")));
        assert!(said_by_cli(known(), vec![], &provider("codex_cli")).is_empty());

        // An agent that says nothing about a model leaves what is known, and its own words for a level count.
        let said = |id: &str, undescribed: bool, efforts: &[&str]| {
            let options =
                efforts.iter().map(|id| nb_providers::EffortOption { id: id.to_string(), label: "Own".into(), description: "".into() });
            nb_providers::DiscoveredModel { undescribed, effort_options: options.collect(), ..listed(id, id, None, efforts) }
        };
        let known = || {
            vec![
                json!({ "id": "muse-wonder-1.0", "reasoning_efforts": ["low", "ultra"], "effort_options": [{ "id": "low" }, { "id": "ultra" }] }),
            ]
        };
        for (driver, model, efforts) in [
            ("grok_acp", said("muse-wonder-1.0", false, &["high"]), json!(["high"])),
            ("grok_acp", said("muse-wonder-1.0", false, &[]), json!([])),
            ("grok_acp", said("muse-wonder-1.0", true, &[]), json!(["low", "ultra"])),
            ("muse_cli", said("muse-wonder-1.0", false, &[]), json!(["low", "ultra"])),
            ("muse_cli", said("muse-wonder-1.0", false, &["high"]), json!(["high"])),
            ("muse_cli", said("muse-new-2", false, &[]), json!([])),
        ] {
            let models = said_by_cli(known(), vec![model], &provider(driver));
            assert_eq!(models[0]["reasoning_efforts"], efforts, "{driver}");
            assert_eq!(settled(models)[0]["effort_options"].as_array().unwrap().len(), efforts.as_array().unwrap().len() + 1);
        }
        // Muse can name only the model in use.
        let models = said_by_cli(
            vec![json!({ "id": "other" }), json!({ "id": "in-use" })],
            vec![listed("in-use", "", None, &[])],
            &provider("muse_cli"),
        );
        assert_eq!((&models[0]["id"], &models[1]["id"]), (&json!("in-use"), &json!("other")));
    }
}
