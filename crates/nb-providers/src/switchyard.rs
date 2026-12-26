use crate::usage::{ClusterAndSubStatus, PoolQuota};
use nb_core::{AgentRole, ModelGovernanceConfig, ProviderDriverKind, ProviderInstanceConfig};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RouteRecommendation {
    pub provider_id: String,
    pub model: String,
    pub effort: String,
    pub tier: String, // "local" | "open_router" | "frontier"
    pub reason: String,
}

/// Every model a provider is known to have, its default first.
pub fn candidate_models_for(p: &ProviderInstanceConfig) -> Vec<String> {
    let mut list: Vec<String> = Vec::new();
    if !p.default_model.trim().is_empty() {
        list.push(p.default_model.clone());
    }
    for m in &p.allowed_models {
        if !m.trim().is_empty() && !list.iter().any(|x| x == m) {
            list.push(m.clone());
        }
    }
    // Add complete verified frontier/router fallbacks if provider config didn't enumerate all models
    let defaults: &[&str] = match (p.id.as_str(), &p.driver) {
        ("antigravity", _) => &[
            "gemini-4-neon",
            "gemini-4-carbon",
            "gemini-helium",
            "gemini-4-hydrogen",
            "gemini-pro-orchestrator-neon",
            "gemini-pro-orchestrator",
            "claude-opus-5-5",
            "claude-sonnet-5-5",
        ],
        ("claude-code" | "anthropic-api", _) | (_, ProviderDriverKind::ClaudeCli) => &[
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
        ],
        ("muse", _) => &["muse-wonder-1.0", "muse-wonder-full-1.0", "muse-ember-1.1", "muse-ember-1.0", "muse-spark-1.3", "muse-spark-1.2"],
        ("codex", _) | (_, ProviderDriverKind::CodexCli) => &[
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
        ],
        ("cursor", _) => &[
            "auto",
            "grok-4.7",
            "grok-4.6",
            "grok-4.5",
            "composer-2.5",
            "claude-opus-5-5",
            "claude-sonnet-5-5",
            "claude-fable-5",
            "gpt-5.6-sol",
            "gpt-6-luna",
            "gemini-3.1-pro",
            "muse-ember-1.1",
            "kimi-k3",
            "glm-5.3",
            "deepseek-v4.1-flash",
        ],
        ("fleet-trustedrouter", _) => &[
            "benthecarman/deepseek-v4.1-flash-1214-uncensored",
            "deepseek/deepseek-v4.1-flash",
            "deepseek/deepseek-v4.1-flash-1017",
            "z-ai/glm-5.3-flash",
        ],
        _ => &[],
    };
    for &d in defaults {
        if !list.iter().any(|x| x == d) {
            list.push(d.to_string());
        }
    }
    list
}

/// The first model of a provider that is switched on and has something left, its default before all others.
pub fn first_model_with_quota(
    provider: &ProviderInstanceConfig,
    gov: &ModelGovernanceConfig,
    pool: Option<&PoolQuota>,
    now: chrono::DateTime<chrono::Utc>,
) -> Option<String> {
    let is_used_up = |model: &str| pool.is_some_and(|pool| pool.is_model_used_up(model, now));
    candidate_models_for(provider).into_iter().find(|model| gov.is_model_enabled(&provider.id, model) && !is_used_up(model))
}

/// Resolves `Frontier Orchestrator` dynamically to the highest-priority healthy, ENABLED Frontier
/// provider + model, strictly honoring every user provider, model, and effort toggle!
pub fn resolve_frontier_orchestrator(
    status: &ClusterAndSubStatus,
    providers: &[ProviderInstanceConfig],
    gov: &ModelGovernanceConfig,
    requested_effort: &str,
) -> Result<RouteRecommendation, String> {
    let effort = gov.resolve_effort(requested_effort);
    let now = chrono::Utc::now();

    // Build ordered frontier candidate IDs: user priority first, then any additional enabled frontier providers
    let mut order: Vec<String> = gov.frontier_orchestrator_priority.clone();
    for p in providers {
        if p.enabled && p.provider_tier == "frontier" && !order.iter().any(|x| x == &p.id) {
            order.push(p.id.clone());
        }
    }

    // Score healthy frontier providers by priority + remaining headroom (skip exhausted/disabled!)
    let mut best: Option<(i32, f64, &ProviderInstanceConfig, String, String)> = None;
    for (idx, pid) in order.iter().enumerate() {
        let Some(p) = providers.iter().find(|x| &x.id == pid && x.enabled && x.provider_tier == "frontier") else {
            continue;
        };
        let pool = status.pool_of(&p.id);
        let pct = pool.and_then(|q| q.left_now(now));
        if pool.is_some_and(|q| q.is_used_up(now)) {
            continue;
        }
        let Some(model) = first_model_with_quota(p, gov, pool, now) else {
            continue;
        };

        // Prefer pools with healthy headroom (>15% left), then honor configured priority order
        let healthy_tier = if pct.unwrap_or(100.0) >= 15.0 { 2 } else { 1 };
        let pct_val = pct.unwrap_or(80.0);
        let pct_txt = pct.map(|v| format!("{}% remaining", v.round() as i64)).unwrap_or_else(|| "ready".into());
        let should_take = match &best {
            None => true,
            Some((b_tier, b_pct, _, _, _)) => {
                healthy_tier > *b_tier
                    || (healthy_tier == *b_tier && idx == 0 && pct_val >= 25.0 && *b_pct < 25.0)
                    || (healthy_tier == *b_tier && pct_val > *b_pct + 20.0)
            }
        };
        if should_take {
            best = Some((healthy_tier, pct_val, p, model, pct_txt));
        }
    }

    if let Some((_, _, p, model, pct_txt)) = best {
        return Ok(RouteRecommendation {
            provider_id: p.id.clone(),
            model: model.clone(),
            effort,
            tier: "frontier".into(),
            reason: format!("Frontier Orchestrator -> {} / {} ({pct_txt}).", p.display_name, model),
        });
    }

    // Models on the person's own computers and those of routers are only used when the person picks them.
    if providers.iter().any(|p| p.enabled && p.provider_tier != "orchestrator") {
        return Err("Frontier Orchestrator has no agent to choose right now. Pick your model below the message box, or check in Settings, Providers that your agent is on and has quota left.".into());
    }
    Err("no agent is ready. Set one up first.".into())
}

/// Unified cluster-first adaptive router:
/// - Local work ALWAYS routes through `fleet-local` ("Local Cluster" — NEVER targets a single PC directly!)
/// - Strictly obeys ALL user toggles (disabled providers, disabled models, disabled effort levels)
/// - Escalates to Open-Source Routers (`TrustedRouter`/`OpenRouter`) or Frontier when needed.
pub fn recommend_route(
    role: AgentRole,
    prompt: &str,
    failed_attempts: u32,
    status: &ClusterAndSubStatus,
    providers: &[ProviderInstanceConfig],
    gov: &ModelGovernanceConfig,
) -> RouteRecommendation {
    let lower = prompt.to_lowercase();
    let needs_audio = lower.contains("audio") || lower.contains("transcribe") || lower.contains(".wav") || lower.contains("voice");
    let needs_vision = role == AgentRole::Operator || lower.contains("screenshot") || lower.contains("visual") || lower.contains("image");
    let is_complex_frontier = failed_attempts >= 2
        || lower.contains("architect")
        || lower.contains("cross-repo")
        || lower.contains("security audit")
        || lower.contains("migration plan")
        || prompt.len() > 2500;
    let is_light_format = matches!(role, AgentRole::Verifier | AgentRole::Switchyard)
        || lower.contains("format")
        || lower.contains("summarize")
        || lower.contains("triage")
        || lower.contains("digest");

    let local_cluster_on = providers.iter().any(|p| p.id == "fleet-local" && p.enabled);

    // 1. Unified Local Cluster (handles all local GPUs/devices together via fleet-harness :4100!)
    if !is_complex_frontier && status.local_router_ok && local_cluster_on {
        let preferred: &[(&str, &str, &str)] = if needs_audio {
            &[
                ("local-audio", "low", "Audio routed via Local Cluster (:4100 auto-dispatch)."),
                ("auto", "low", "Audio routed via Local Cluster auto route."),
            ]
        } else if needs_vision {
            &[
                ("local-coder", "high", "Vision task routed via Local Cluster."),
                ("auto", "high", "Vision task routed via Local Cluster auto route."),
            ]
        } else if is_light_format {
            &[
                ("local-fast", "low", "Fast triage/formatting routed via Local Cluster."),
                ("auto", "low", "Triage routed via Local Cluster auto route."),
                ("local-coder", "medium", "Bounded task routed via Local Cluster."),
            ]
        } else {
            &[
                ("local-coder", "high", "Bounded code/review routed across Local Cluster."),
                ("auto", "high", "Bounded task routed via Local Cluster auto route."),
                ("local-fast", "medium", "Bounded task routed via Local Cluster."),
            ]
        };

        for (mdl, eff, reason) in preferred {
            if gov.is_model_enabled("fleet-local", mdl) {
                return RouteRecommendation {
                    provider_id: "fleet-local".into(),
                    model: (*mdl).into(),
                    effort: gov.resolve_effort(eff),
                    tier: "local".into(),
                    reason: (*reason).into(),
                };
            }
        }
    }

    // 2. Enabled Open-Source Routers (TrustedRouter, OpenRouter, etc.) for bounded/overflow tasks.
    // NBRouter spends prepaid credit, so it runs only when someone picks it.
    if !is_complex_frontier {
        for p in providers
            .iter()
            .filter(|p| p.enabled && p.provider_tier == "open_router")
            .filter(|p| p.id != crate::nbrouter::NBROUTER_PROVIDER_ID)
        {
            if let Some(mdl) = candidate_models_for(p).into_iter().find(|m| gov.is_model_enabled(&p.id, m)) {
                return RouteRecommendation {
                    provider_id: p.id.clone(),
                    model: mdl,
                    effort: gov.resolve_effort("high"),
                    tier: "open_router".into(),
                    reason: format!("Routed to Open-Source Router ({}).", p.display_name),
                };
            }
        }
    }

    // 3. Frontier escalation (strictly respects every provider, model, and effort toggle!)
    if let Ok(frontier) = resolve_frontier_orchestrator(status, providers, gov, "high") {
        return frontier;
    }

    // 4. Whatever is switched on, starting with the Local Cluster
    let fallback = providers.iter().filter(|p| p.enabled && p.id != "fleet-local").find_map(|p| {
        let model = candidate_models_for(p).into_iter().find(|m| gov.is_model_enabled(&p.id, m))?;
        Some(RouteRecommendation {
            provider_id: p.id.clone(),
            model,
            effort: gov.resolve_effort("high"),
            tier: p.provider_tier.clone(),
            reason: format!("{} is the only provider available for this.", p.display_name),
        })
    });
    if !local_cluster_on && let Some(fallback) = fallback {
        return fallback;
    }
    let fallback_model =
        ["auto", "local-coder", "local-fast"].into_iter().find(|m| gov.is_model_enabled("fleet-local", m)).unwrap_or("auto");
    RouteRecommendation {
        provider_id: "fleet-local".into(),
        model: fallback_model.into(),
        effort: gov.resolve_effort("high"),
        tier: "local".into(),
        reason: "Fallback to Local Cluster (no eligible Frontier models enabled).".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::{LocalNodeHealth, QuotaWindowSummary};

    fn sample_providers() -> Vec<ProviderInstanceConfig> {
        [
            ("fleet-local", "local", "local-coder"),
            ("fleet-trustedrouter", "open_router", "deepseek-v4.1-flash"),
            ("antigravity", "frontier", "gemini-4-neon"),
            ("claude-code", "frontier", "claude-fable-5-2"),
            ("muse", "frontier", "muse-wonder-1.0"),
            ("codex", "frontier", "gpt-6.3-astra"),
        ]
        .into_iter()
        .map(|(id, tier, def)| ProviderInstanceConfig {
            id: id.into(),
            display_name: id.into(),
            driver: nb_core::ProviderDriverKind::OpenAiCompat,
            enabled: true,
            is_open_weight: tier != "frontier",
            provider_tier: tier.into(),
            base_url: None,
            binary_path: None,
            home_path: None,
            api_key_ref: None,
            default_model: def.into(),
            allowed_models: vec![def.into()],
            extra_body: None,
        })
        .collect()
    }

    fn healthy_status() -> ClusterAndSubStatus {
        ClusterAndSubStatus {
            observed_pacific: None,
            pools: vec![
                PoolQuota {
                    pool: "antigravity".into(),
                    status: "exhausted".into(),
                    left_percent: Some(0.0),
                    healthy_accounts: Some(0),
                    total_accounts: Some(1),
                    reset_pacific: None,
                    ..Default::default()
                },
                PoolQuota {
                    pool: "claude-code".into(),
                    status: "healthy".into(),
                    left_percent: Some(62.0),
                    healthy_accounts: Some(1),
                    total_accounts: Some(2),
                    reset_pacific: None,
                    ..Default::default()
                },
                PoolQuota {
                    pool: "codex".into(),
                    status: "healthy".into(),
                    left_percent: Some(88.0),
                    healthy_accounts: Some(2),
                    total_accounts: Some(2),
                    reset_pacific: None,
                    ..Default::default()
                },
            ],
            local_router_ok: true,
            local_models_count: 8,
            local_nodes: vec![LocalNodeHealth {
                name: "Local Cluster".into(),
                endpoint: "http://127.0.0.1:4100/v1".into(),
                ok: true,
                slots: 14,
                context_window: "262K".into(),
                detail: "ok".into(),
            }],
        }
    }

    #[test]
    fn routes_bounded_local_vision_and_skips_exhausted_frontier() {
        let providers = sample_providers();
        let status = healthy_status();
        let gov = ModelGovernanceConfig::default();

        // Vision routes via Local Cluster (never targeting a single PC directly!)
        let vis = recommend_route(AgentRole::Operator, "Inspect screenshot for clipping", 0, &status, &providers, &gov);
        assert_eq!(vis.provider_id, "fleet-local");
        assert_eq!(vis.model, "local-coder");

        // Escalation skips exhausted antigravity and picks healthy frontier
        let esc = recommend_route(AgentRole::Builder, "Design cross-repo migration plan", 2, &status, &providers, &gov);
        assert_eq!(esc.tier, "frontier");
        assert_ne!(esc.provider_id, "antigravity");
    }

    #[test]
    fn frontier_orchestrator_obeys_disabled_models_and_efforts() {
        let mut providers = sample_providers();
        // Disable codex & muse so claude-code wins cleanly
        for p in &mut providers {
            if p.id == "codex" || p.id == "muse" {
                p.enabled = false;
            }
        }
        let status = healthy_status();
        let gov = ModelGovernanceConfig {
            disabled_models: vec!["claude-code::claude-fable-5-2".into()],
            disabled_efforts: vec!["xhigh".into()],
            ..Default::default()
        };

        let res = resolve_frontier_orchestrator(&status, &providers, &gov, "xhigh").unwrap();
        assert_eq!(res.provider_id, "claude-code");
        assert_eq!(res.model, "claude-opus-5-6");
        assert!(!res.model.contains("t3-oauth"));
        assert_eq!(res.effort, "high"); // clamped away from disabled xhigh!
    }

    #[test]
    fn muse_and_antigravity_full_catalogs_respect_model_toggles() {
        let mut providers = sample_providers();
        let mut status = healthy_status();
        status.pools[0].status = "healthy".into();
        status.pools[0].left_percent = Some(95.0);

        // Antigravity falls back through all 8 real models when neon is toggled off
        let mut gov = ModelGovernanceConfig { disabled_models: vec!["antigravity::gemini-4-neon".into()], ..Default::default() };
        let res = resolve_frontier_orchestrator(&status, &providers, &gov, "high").unwrap();
        assert_eq!(res.provider_id, "antigravity");
        assert_eq!(res.model, "gemini-4-carbon");

        // Muse Code is a first-class Frontier provider with 6 models and obeys toggles
        for p in &mut providers {
            if p.id != "muse" && p.provider_tier == "frontier" {
                p.enabled = false;
            }
        }
        gov.disabled_models = vec!["muse::muse-wonder-1.0".into()];
        let muse_res = resolve_frontier_orchestrator(&status, &providers, &gov, "high").unwrap();
        assert_eq!(muse_res.provider_id, "muse");
        assert_eq!(muse_res.model, "muse-wonder-full-1.0");
    }

    #[test]
    fn unknown_quota_is_not_an_empty_one() {
        let providers: Vec<_> = sample_providers().into_iter().filter(|p| p.id == "muse").collect();
        let mut status = healthy_status();
        status.pools = vec![PoolQuota { pool: "muse".into(), ..Default::default() }];
        let found = resolve_frontier_orchestrator(&status, &providers, &ModelGovernanceConfig::default(), "high");
        assert_eq!(found.unwrap().provider_id, "muse");
    }

    #[test]
    fn a_week_with_plenty_left_is_no_use_while_the_five_hours_are_used_up() {
        let window = |label: &str, model: Option<&str>, left_percent| QuotaWindowSummary {
            label: label.into(),
            model: model.map(String::from),
            left_percent,
            ..Default::default()
        };
        let mut status = healthy_status();
        status.pools[2].windows = vec![window("Weekly", None, 88.0), window("5-hour", None, 0.0)];
        status.pools[1].windows = vec![window("Weekly", None, 62.0), window("Weekly (Fable)", Some("Fable"), 0.0)];
        let providers: Vec<_> = sample_providers().into_iter().filter(|p| p.id != "muse").collect();
        let found = resolve_frontier_orchestrator(&status, &providers, &ModelGovernanceConfig::default(), "high").unwrap();
        assert_eq!((found.provider_id.as_str(), found.model.as_str()), ("claude-code", "claude-opus-5-6"));
    }

    #[test]
    fn says_what_to_do_when_there_is_nothing_to_choose() {
        let refusal = |providers: &[ProviderInstanceConfig]| {
            resolve_frontier_orchestrator(&healthy_status(), providers, &ModelGovernanceConfig::default(), "high").unwrap_err()
        };
        assert!(refusal(&[]).contains("Set one up"));
        let mut own = sample_providers().swap_remove(0);
        own.id = "ollama".into();
        assert!(refusal(&[own]).contains("Pick your model"), "a model that works is there already");
    }

    #[test]
    fn without_a_cluster_work_goes_to_what_the_user_has() {
        let mut providers: Vec<_> = sample_providers().into_iter().filter(|p| p.id == "muse").collect();
        providers[0].id = "ollama".into();
        providers[0].provider_tier = "custom".into();
        let route = recommend_route(AgentRole::Builder, "Fix the bug", 0, &healthy_status(), &providers, &ModelGovernanceConfig::default());
        assert_eq!(route.provider_id, "ollama");
    }
}
