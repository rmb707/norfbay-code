//! A Loop's automatic routes are subscriptions, never the general local helper pool.
//! Pair a provider with its model: the same model name may exist on several hosts.
use crate::{
    orchestrator::{AppState, loop_provider_allowed},
    quota_router::{self, AUTO, HeadroomReport},
};
use anyhow::{Context, Result, ensure};
use nb_core::{AgentRole, ModelGovernanceConfig, ProviderInstanceConfig, SubagentLane};
use serde::Deserialize;

pub(crate) fn in_loop(lane: &SubagentLane) -> bool {
    super::owns(lane) || lane.parent_thread_id.as_deref().is_some_and(|id| id.starts_with("thr_loop_"))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Preferences {
    routes: Vec<Route>,
    #[serde(default)]
    use_standard_routing: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Route {
    provider: String,
    work: String,
    review: String,
}

impl Preferences {
    fn read(project: &str) -> Result<Option<Self>> {
        let Some(home) = std::env::home_dir() else { return Ok(None) };
        let path = home.join(".config/nb-code/loop-models.json");
        let bytes = match std::fs::read(path) {
            Ok(data) => data,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).context("Cannot read loop-models.json"),
        };
        let prefs: Self = serde_json::from_slice(&bytes).context("Check the format of loop-models.json")?;
        ensure!(
            !prefs.routes.is_empty()
                && prefs
                    .routes
                    .iter()
                    .all(|r| [&r.provider, &r.work, &r.review].iter().all(|id| !id.trim().is_empty() && id.trim() != AUTO)),
            "Name a provider and both models in loop-models.json"
        );
        Ok((!prefs.use_standard_routing.iter().any(|id| id == project)).then_some(prefs))
    }
}

#[derive(Debug)]
pub(crate) struct Waiting;
impl std::fmt::Display for Waiting {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Waiting for frontier subscription capacity. No worker was launched.")
    }
}
impl std::error::Error for Waiting {}

struct Choices<'a> {
    // Only the computer owner can pin a provider in the board itself. Keep
    // that explicit choice separate from any model picked by an agent.
    board_pin: Option<&'a str>,
    report: &'a HeadroomReport,
    providers: &'a [ProviderInstanceConfig],
    gov: &'a ModelGovernanceConfig,
}

impl Choices<'_> {
    fn pick(
        &self,
        prefs: Option<&Preferences>,
        role: AgentRole,
        provider: Option<&str>,
        model: Option<&str>,
        tried: &[&str],
    ) -> Result<(ProviderInstanceConfig, String)> {
        let named = provider.map(str::trim).filter(|s| !matches!(*s, "" | AUTO | "frontier-orchestrator"));
        let model = model.map(str::trim).filter(|s| !s.is_empty() && *s != AUTO);
        let mut waiting = false;
        let mut try_pair = |id: &str, wanted: Option<&str>| {
            if tried.contains(&id) {
                return None;
            }
            let p = self.providers.iter().find(|p| p.id == id)?;
            let of = self.report.providers.iter().find(|of| of.provider_id == id)?;
            if !of.signed_in || (self.board_pin != Some(id) && !self.report.recommended_order.iter().any(|s| s == id)) {
                return None;
            }
            let candidates = nb_providers::candidate_models_for(p);
            let usable = |m: &str| loop_provider_allowed(p, m) && self.gov.is_model_enabled(id, m) && candidates.iter().any(|c| c == m);
            if !wanted.map_or_else(|| candidates.iter().any(|c| usable(c)), usable) {
                return None;
            }
            if of.status == "exhausted" {
                waiting = true;
                return None;
            }
            // Reuse the subscription router's model-specific quota checks, with
            // a single provider so another account cannot satisfy this pair.
            let one = HeadroomReport { providers: vec![of.clone()], recommended_order: vec![id.to_owned()] };
            match quota_router::pick_best_route(None, wanted, &[], &one, self.providers, self.gov) {
                Ok((_, m)) if usable(&m) => Some((p.clone(), m)),
                Err(_) => {
                    waiting = true;
                    None
                }
                _ => None,
            }
        };
        let picked = if let Some(id) = named {
            try_pair(id, model)
        } else if let Some(prefs) = prefs {
            prefs.routes.iter().find_map(|route| {
                let m = match role {
                    AgentRole::Scout | AgentRole::Builder | AgentRole::Operator => &route.work,
                    _ => &route.review,
                };
                if model.is_some_and(|requested| requested != m) {
                    return None;
                }
                try_pair(&route.provider, Some(m))
            })
        } else {
            self.report.recommended_order.iter().find_map(|id| try_pair(id, model))
        };
        if waiting && picked.is_none() {
            return Err(Waiting.into());
        }
        picked.context("Loops require an available frontier subscription and an enabled model. Check the provider, sign-in and Loop model preferences.")
    }
}

pub(crate) async fn route(
    state: &AppState,
    gov: &ModelGovernanceConfig,
    project: &str,
    role: AgentRole,
    board_pin: bool,
    requested: (Option<&str>, Option<&str>),
    tried: &[&str],
) -> Result<(ProviderInstanceConfig, String)> {
    let (provider, model) = requested;
    let prefs = Preferences::read(project)?;
    let report = quota_router::current_headroom(state).await;
    let providers = state.providers.read().expect("providers lock");
    Choices { board_pin: provider.filter(|_| board_pin), report: &report, providers: &providers, gov }.pick(
        prefs.as_ref(),
        role,
        provider,
        model,
        tried,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quota_router::{Accounts, HeadroomWindow, rank_frontier_providers};
    use serde_json::json;

    fn provider(id: &str) -> ProviderInstanceConfig {
        serde_json::from_value(json!({
            "id":id,"display_name":id,"driver":"cursor_cli","enabled":true,"provider_tier":"frontier",
            "is_open_weight":false,"default_model":"work","allowed_models":["work","check","local-auto"]
        }))
        .unwrap()
    }

    #[test]
    fn role_and_quota_are_matched_as_a_pair_even_when_another_host_lists_the_same_models() {
        let providers = ["another", "first", "second", "fleet-local", "signed-out", "metered"].map(provider);
        let mut gov = ModelGovernanceConfig::default();
        gov.disabled_models.push("second::check".into());
        let mut accounts = Accounts::default();
        accounts.signed_in.insert("signed-out".into(), Some(false));
        accounts.paid_by_key.insert("metered".into());
        let mut report = rank_frontier_providers(&providers, &Default::default(), &accounts, &gov, chrono::Utc::now());
        let prefs = Preferences {
            routes: ["fleet-local", "signed-out", "metered", "first", "second"]
                .map(|id| Route { provider: id.into(), work: "work".into(), review: "check".into() })
                .into(),
            use_standard_routing: vec![],
        };
        let first = report.providers.iter_mut().find(|p| p.provider_id == "first").unwrap();
        first.windows.push(HeadroomWindow { label: "Work".into(), model: Some("work".into()), remaining_pct: 0., reset_at: None });
        let choices = Choices { board_pin: None, report: &report, providers: &providers, gov: &gov };
        for role in [AgentRole::Scout, AgentRole::Builder, AgentRole::Operator] {
            let (p, m) = choices.pick(Some(&prefs), role, None, None, &[]).unwrap();
            assert_eq!((p.id.as_str(), m.as_str()), ("second", "work"));
        }
        for role in [AgentRole::Reviewer, AgentRole::Steward, AgentRole::Verifier] {
            let (p, m) = choices.pick(Some(&prefs), role, None, None, &[]).unwrap();
            assert_eq!((p.id.as_str(), m.as_str()), ("first", "check"));
            assert!(choices.pick(Some(&prefs), role, None, None, &["first"]).is_err());
        }
        for (p, m) in [
            ("metered", "work"),
            ("signed-out", "work"),
            ("fleet-local", "work"),
            ("second", "local-auto"),
            ("second", "check"),
            ("second", "missing"),
        ] {
            assert!(choices.pick(None, AgentRole::Builder, Some(p), Some(m), &[]).is_err());
        }
        let unavailable = choices.pick(Some(&prefs), AgentRole::Builder, None, None, &["second"]).unwrap_err();
        assert!(unavailable.is::<Waiting>());
        let named = choices.pick(None, AgentRole::Builder, Some("first"), Some("work"), &[]).unwrap_err();
        assert!(named.is::<Waiting>());
    }
}
