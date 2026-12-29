//! What NB Code knows about each model, whichever provider runs it, and the names of the reasoning levels.
//!
//! A provider that says less than this about a model is filled in from here. One that allows less counts as it is.

use crate::sanitize_model_id;

#[derive(Debug, PartialEq)]
pub struct ModelSpec {
    pub id: &'static str,
    pub name: &'static str,
    pub context_window: u64,
    /// The sizes someone can choose between. Empty when there is one.
    pub context_window_options: &'static [u64],
    /// The longest reply, where its maker says so.
    pub output_limit: Option<u64>,
    pub vision: bool,
    /// From the least to the most. Empty for a model without levels.
    pub reasoning_efforts: &'static [&'static str],
}

impl ModelSpec {
    const fn new(id: &'static str, name: &'static str, context_window: u64, reasoning_efforts: &'static [&'static str]) -> Self {
        Self { id, name, context_window, context_window_options: &[], output_limit: None, vision: true, reasoning_efforts }
    }

    const fn sizes(self, context_window_options: &'static [u64]) -> Self {
        Self { context_window_options, ..self }
    }

    const fn writes(self, output_limit: u64) -> Self {
        Self { output_limit: Some(output_limit), ..self }
    }

    const fn text_only(self) -> Self {
        Self { vision: false, ..self }
    }

    /// The window in Claude Code while nobody chose one. Some start with the smaller size there, and have all of
    /// theirs under a name that ends in `[1m]`.
    pub fn window_in_claude_code(&self) -> u64 {
        let starts_small = ["claude-fable-5-2", "claude-fable-5-1", "claude-fable-5", "claude-sonnet-4-6"].contains(&self.id);
        if starts_small { 200_000 } else { self.context_window }
    }

    /// The window where a provider says `told`: it can allow less than the model takes, but not more.
    pub fn window(&self, told: Option<u64>) -> u64 {
        told.filter(|told| *told > 0).map_or(self.context_window, |told| told.min(self.context_window))
    }
}

/// What NB Code itself makes of any model, from the least to the most.
pub const ALL_EFFORTS: &[&str] = &["turbo", "low", "medium", "high", "xhigh", "max", "ultra"];
const LOW_TO_HIGH: &[&str] = &["low", "medium", "high"];
const LOW_TO_XHIGH: &[&str] = &["low", "medium", "high", "xhigh"];
const LOW_TO_MAX: &[&str] = &["low", "medium", "high", "xhigh", "max"];
const LOW_TO_ULTRA: &[&str] = &["low", "medium", "high", "xhigh", "max", "ultra"];
const LOW_HIGH_MAX: &[&str] = &["low", "high", "max"];
const MINIMAL_TO_ULTRA: &[&str] = &["minimal", "low", "medium", "high", "xhigh", "max", "ultra"];

const MILLION: u64 = 1_000_000;
const UP_TO_A_MILLION: &[u64] = &[200_000, MILLION];
const MUSE: u64 = 1_007_997;

const fn claude(id: &'static str, name: &'static str, efforts: &'static [&'static str]) -> ModelSpec {
    ModelSpec::new(id, name, MILLION, efforts).sizes(UP_TO_A_MILLION).writes(128_000)
}

/// Starts with the smaller size, as in Claude Code, where the name has to end in `[1m]` for all of it.
const fn glm(id: &'static str, name: &'static str) -> ModelSpec {
    ModelSpec::new(id, name, 200_000, LOW_HIGH_MAX).sizes(UP_TO_A_MILLION)
}

const fn gemini(id: &'static str, name: &'static str, efforts: &'static [&'static str]) -> ModelSpec {
    ModelSpec::new(id, name, MILLION, efforts).sizes(UP_TO_A_MILLION)
}

const fn muse(id: &'static str, name: &'static str, efforts: &'static [&'static str]) -> ModelSpec {
    ModelSpec::new(id, name, MUSE, efforts).sizes(&[200_000, MUSE]).writes(128_000)
}

const fn codex(id: &'static str, name: &'static str, efforts: &'static [&'static str]) -> ModelSpec {
    ModelSpec::new(id, name, 272_000, efforts).sizes(&[272_000, 872_000])
}

const fn large_codex(id: &'static str, name: &'static str) -> ModelSpec {
    ModelSpec::new(id, name, 500_000, LOW_TO_ULTRA).sizes(&[500_000, 872_000])
}

const fn confidential(id: &'static str, name: &'static str) -> ModelSpec {
    ModelSpec::new(id, name, 131_072, LOW_TO_XHIGH).text_only()
}

static MODELS: &[ModelSpec] = &[
    claude("claude-fable-5-2", "Claude Fable 5.2", LOW_TO_MAX),
    claude("claude-opus-5-6", "Claude Opus 5.6", LOW_TO_MAX),
    claude("claude-sonnet-5-6", "Claude Sonnet 5.6", LOW_TO_MAX),
    claude("claude-opus-5-5", "Claude Opus 5.5", LOW_TO_MAX),
    claude("claude-sonnet-5-5", "Claude Sonnet 5.5", LOW_TO_MAX),
    claude("claude-haiku-5-5", "Claude Haiku 5.5", LOW_TO_MAX),
    claude("claude-fable-5-1", "Claude Fable 5.1", LOW_TO_MAX),
    claude("claude-fable-5", "Claude Fable 5", LOW_TO_MAX),
    claude("claude-opus-5", "Claude Opus 5", LOW_TO_MAX),
    claude("claude-opus-4-8", "Claude Opus 4.8", LOW_TO_MAX),
    claude("claude-opus-4-7", "Claude Opus 4.7", LOW_TO_MAX),
    claude("claude-opus-4-6", "Claude Opus 4.6", &["low", "medium", "high", "max"]),
    claude("claude-sonnet-5", "Claude Sonnet 5", LOW_TO_MAX),
    claude("claude-sonnet-4-6", "Claude Sonnet 4.6", &["low", "medium", "high", "max"]),
    ModelSpec::new("claude-haiku-4-5", "Claude Haiku 4.5", 200_000, &[]),
    gemini("gemini-4-neon", "Gemini Neon", LOW_TO_XHIGH),
    gemini("gemini-4-carbon", "Gemini Carbon", LOW_TO_HIGH),
    gemini("gemini-helium", "Gemini Helium", LOW_TO_XHIGH),
    gemini("gemini-4-hydrogen", "Gemini Hydrogen", LOW_TO_XHIGH),
    gemini("gemini-pro-orchestrator-neon", "Orchestrator (Neon)", &[]),
    gemini("gemini-pro-orchestrator", "Orchestrator (Carbon)", &[]),
    muse("muse-wonder-1.0", "Muse Wonder 1.0", MINIMAL_TO_ULTRA),
    muse("muse-wonder-full-1.0", "Muse Wonder Full 1.0", MINIMAL_TO_ULTRA),
    muse("muse-ember-1.1", "Muse Ember 1.1", MINIMAL_TO_ULTRA),
    muse("muse-ember-1.0", "Muse Ember 1.0", MINIMAL_TO_ULTRA),
    muse("muse-spark-1.3", "Muse Spark 1.3", MINIMAL_TO_ULTRA),
    muse("muse-spark-1.2", "Muse Spark 1.2", &["minimal", "low", "medium", "high", "xhigh", "ultra"]),
    codex("gpt-6.3-astra", "GPT-6.3 Astra", &["low", "medium", "high", "xhigh", "max", "ultra", "persistent"]),
    codex("gpt-6.2-astra", "GPT-6.2 Astra", LOW_TO_ULTRA),
    large_codex("gpt-6.2-sol", "GPT-6.2 Sol"),
    large_codex("gpt-6.1-sol", "GPT-6.1 Sol"),
    large_codex("gpt-6.1-terra", "GPT-6.1 Terra"),
    codex("gpt-6-astra", "GPT-6 Astra", LOW_TO_ULTRA),
    codex("gpt-6-sol", "GPT-6 Sol", LOW_TO_ULTRA),
    codex("gpt-6-luna", "GPT-6 Luna", LOW_TO_MAX),
    codex("gpt-5.6-sol", "GPT-5.6 Sol", LOW_TO_ULTRA),
    codex("gpt-5.6-terra", "GPT-5.6 Terra", LOW_TO_ULTRA),
    codex("gpt-5.6-luna", "GPT-5.6 Luna", LOW_TO_MAX),
    ModelSpec::new("grok-4.7", "Grok 4.7", 256_000, LOW_TO_XHIGH),
    ModelSpec::new("grok-4.7-high", "Grok 4.7 High", 256_000, &["high"]),
    ModelSpec::new("grok-4.7-build-fast", "Grok 4.7 Fast", 256_000, &["medium", "high"]),
    ModelSpec::new("grok-4.6", "Grok 4.6", 256_000, LOW_TO_XHIGH),
    ModelSpec::new("grok-4.5", "Grok 4.5", 256_000, &["high"]),
    ModelSpec::new("composer-2.5", "Composer 2.5", 200_000, &["high"]),
    ModelSpec::new("auto", "Auto", 200_000, LOW_TO_XHIGH),
    ModelSpec::new("kimi-k3", "Kimi K3", 256_000, &["low", "high"]),
    // The names the makers use themselves, from their pages on December 28, 2026.
    ModelSpec::new("kimi-k3.1-pro", "Kimi K3.1 Pro", MILLION, LOW_HIGH_MAX),
    ModelSpec::new("kimi-k3.1-pro-highspeed", "Kimi K3.1 Pro Highspeed", MILLION, LOW_HIGH_MAX),
    ModelSpec::new("kimi-k3.2-flash", "Kimi K3.2 Flash", MILLION, LOW_TO_MAX),
    ModelSpec::new("k3.1-pro", "Kimi K3.1 Pro", MILLION, LOW_HIGH_MAX),
    ModelSpec::new("k3.1-pro-highspeed", "Kimi K3.1 Pro Highspeed", MILLION, LOW_HIGH_MAX),
    ModelSpec::new("k3.2-flash", "Kimi K3.2 Flash", MILLION, LOW_TO_MAX),
    glm("glm-5.4", "GLM 5.4"),
    glm("glm-5.3", "GLM 5.3").text_only(),
    glm("glm-5.3-flash", "GLM 5.3 Flash"),
    ModelSpec::new("deepseek-flash", "DeepSeek Flash", MILLION, LOW_HIGH_MAX),
    ModelSpec::new("deepseek-v4-pro", "DeepSeek V4 Pro", MILLION, LOW_HIGH_MAX).text_only(),
    ModelSpec::new("deepseek-v4.1-flash", "DeepSeek V4.1 Flash", 131_072, LOW_TO_HIGH).text_only(),
    // The ids are the ones the service uses.
    confidential("benthecarman/deepseek-v4.1-flash-1214-uncensored", "DeepSeek V4.1 Flash · Maple (Private)"),
    confidential("deepseek/deepseek-v4.1-flash", "DeepSeek V4.1 Flash · Confidential (Backup)"),
    confidential("deepseek/deepseek-v4.1-flash-1017", "DeepSeek V4.1 Flash 1017 · Confidential"),
    confidential("z-ai/glm-5.3-flash", "GLM 5.3 Flash · Confidential"),
    ModelSpec::new("open-router", "Local models, then TrustedRouter", 131_072, LOW_TO_XHIGH),
];

/// What is known about a model, by any of the names providers give it.
pub fn model_spec(id: &str) -> Option<&'static ModelSpec> {
    let clean = sanitize_model_id(id).to_lowercase();
    let clean = clean.strip_suffix("[1m]").unwrap_or(&clean);
    let find = |id: &str| MODELS.iter().find(|model| model.id == id);
    find(clean).or_else(|| {
        // Claude's older models are also named with the day they came out.
        let (name, day) = clean.rsplit_once('-')?;
        find(name).filter(|_| name.starts_with("claude-") && day.len() == 8 && day.bytes().all(|byte| byte.is_ascii_digit()))
    })
}

/// The name of a reasoning level, the same for every provider. `None` for a level only its agent knows.
pub fn effort_label(id: &str) -> Option<&'static str> {
    Some(match id.to_lowercase().as_str() {
        "none" => "None",
        "turbo" => "Turbo",
        "minimal" => "Minimal",
        "low" => "Low",
        "medium" => "Medium",
        "high" => "High",
        "xhigh" => "Extra High",
        "max" => "Max",
        "ultra" => "Ultra",
        "persistent" => "Persistent ∞",
        _ => return None,
    })
}

pub fn effort_description(id: &str) -> &'static str {
    match id.to_lowercase().as_str() {
        "none" => "Answers without thinking first",
        "turbo" => "Fastest low-latency response",
        "minimal" => "Near-instant reply with minimal thinking",
        "low" => "Fast responses with lighter reasoning",
        "medium" => "Balances speed and reasoning depth for everyday tasks",
        "high" => "Greater reasoning depth for complex problems",
        "xhigh" => "Extra high reasoning depth for complex problems",
        "max" => "Maximum reasoning depth for the hardest problems",
        "ultra" => "Maximum reasoning with automatic task delegation",
        "persistent" => "Keeps working until it's done",
        _ => "Reasoning depth",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_model_is_there_once_with_levels_that_have_a_name() {
        for (at, model) in MODELS.iter().enumerate() {
            assert!(MODELS[..at].iter().all(|other| other.id != model.id), "{} is there twice", model.id);
            assert_eq!(model_spec(model.id), Some(model), "{} can't be found by its own name", model.id);
            assert!(model.reasoning_efforts.iter().all(|level| effort_label(level).is_some()), "{}", model.id);
            assert!(model.context_window_options.is_empty() || model.context_window_options.contains(&model.context_window));
        }
    }

    #[test]
    fn a_model_is_found_by_the_names_providers_give_it() {
        for id in ["claude-fable-5-2", "t3-oauth-claude-fable-5-2", "claude-fable-5-2[1m]", "Claude-Fable-5-2"] {
            assert_eq!(model_spec(id).map(|model| model.context_window), Some(1_000_000), "{id}");
        }
        assert_eq!(model_spec("claude-haiku-4-5-20251001").unwrap().name, "Claude Haiku 4.5");
        assert_eq!(model_spec("claude-opus-9"), None);
        assert_eq!(model_spec("grok-4.7-20251001"), None);
    }

    #[test]
    fn a_provider_can_allow_less_but_not_more() {
        let neon = model_spec("gemini-4-neon").unwrap();
        assert_eq!(
            [None, Some(0), Some(262_144), Some(2_000_000)].map(|told| neon.window(told)),
            [1_000_000, 1_000_000, 262_144, 1_000_000]
        );
    }
}
