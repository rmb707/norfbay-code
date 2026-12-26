//! What the owner's own machines can run: jobs that their router finds a machine for, and the models they trained.
use nb_core::OwnModels;
use nb_providers::DiscoveredModel;
use serde_json::{Value, json};
use std::time::Duration;

/// What to ask the router for by the job. Machines are never named.
const JOBS: [(&str, &str); 5] = [
    ("local-auto", "Auto · Balanced Cluster"),
    ("local-coder", "Local Coder · 30B"),
    ("local-fast", "Local Fast"),
    ("local-vision", "Local Vision"),
    ("local-audio", "Local Audio"),
];
/// How much every machine that takes long prompts reads at once.
pub const USUAL_WINDOW: u64 = 131_072;

/// How long a model may be silent before it probably waits for one of the owner's computers to be free. The local cluster
/// also hands out subscription models, which don't.
pub fn queued_after(provider_id: &str, model: &str) -> Option<Duration> {
    (provider_id == "fleet-local" && (model.starts_with("local-") || nb_core::own_models().include(model)))
        .then_some(Duration::from_secs(20))
}

/// What a job or an own model is called in the menus.
pub fn name(model: &str) -> Option<String> {
    let job = JOBS.iter().find(|(id, _)| *id == model).map(|(_, name)| name.to_string());
    job.or_else(|| nb_core::own_models().name(model))
}

/// The models to choose from, with what the router says about each. `served` is empty while it can't be reached.
pub fn choices(served: &[DiscoveredModel], own: &OwnModels) -> Vec<Value> {
    let find = |id: &str| served.iter().find(|model| model.id == id);
    let entry = |id: &str, name: String, about: Option<&DiscoveredModel>| {
        let levels = about.map_or_else(|| json!(["low", "medium", "high", "xhigh"]), |model| json!(model.reasoning_efforts));
        let audio = id == "local-audio";
        json!({
            "id": id,
            "name": name,
            "context_window": about.and_then(|model| model.context_window).unwrap_or(if audio { 16_384 } else { USUAL_WINDOW }),
            "reasoning_efforts": levels,
            "supports_vision": about.map_or(!audio, |model| model.supports_vision),
            "supports_audio": audio,
        })
    };

    let mut models = Vec::new();
    for (id, name) in JOBS {
        // The router picks among all machines for `local-auto`, and doesn't list it.
        let about = find(if id == "local-auto" { "local-coder" } else { id });
        let offered = about.is_some() || id == "local-auto" || (served.is_empty() && id != "local-vision");
        if offered {
            models.push(entry(id, name.into(), about));
        }
        if id == "local-auto" {
            let mut seen: Vec<String> = vec![];
            for (model, name) in served.iter().filter_map(|model| Some((model, own.name(&model.id)?))) {
                // The router knows some under two spellings.
                if !seen.contains(&model.id.to_lowercase()) {
                    seen.push(model.id.to_lowercase());
                    models.push(entry(&model.id, name, Some(model)));
                }
            }
        }
    }
    models
}

#[cfg(test)]
mod tests {
    use super::*;

    fn served(id: &str, window: u64, sees: bool) -> DiscoveredModel {
        serde_json::from_value(json!({
            "id": id, "name": id, "context_window": window, "reasoning_efforts": ["low", "high", "persistent"], "supports_vision": sees,
        }))
        .unwrap()
    }

    fn ids(models: &[Value]) -> Vec<&str> {
        models.iter().filter_map(|model| model["id"].as_str()).collect()
    }

    #[test]
    fn only_the_owners_computers_have_a_line() {
        let waits = |provider, model| queued_after(provider, model).is_some();
        assert!(waits("fleet-local", "local-auto") && waits("fleet-local", "local-coder"));
        assert!(!waits("fleet-local", "claude-opus-5-6") && !waits("claude-second", "local-auto"));
    }

    #[test]
    fn local_models_are_what_the_router_can_run() {
        let router = [
            served("Acme-30b-Tuned", 131_072, true),
            served("acme-30b-tuned", 131_072, true),
            served("local-audio", 16_384, true),
            served("local-coder", 131_072, true),
            served("local-fast", 65_536, false),
            served("pc-7-glimmer", 131_072, true),
        ];
        let models = choices(&router, &OwnModels { prefix: "acme-".into(), ..Default::default() });
        // No machine is named, and "local-vision", which this router has nothing for, is not offered.
        assert_eq!(ids(&models), ["local-auto", "Acme-30b-Tuned", "local-coder", "local-fast", "local-audio"]);
        assert_eq!(
            (&models[1]["name"], &models[1]["context_window"], &models[1]["supports_vision"]),
            (&json!("ACME 30B Tuned"), &json!(131_072), &json!(true))
        );
        assert_eq!((&models[3]["context_window"], &models[3]["supports_vision"]), (&json!(65_536), &json!(false)));
        assert_eq!(models[1]["reasoning_efforts"], json!(["low", "high", "persistent"]));
        assert_eq!((&models[4]["context_window"], &models[4]["supports_audio"]), (&json!(16_384), &json!(true)));
    }

    #[test]
    fn without_the_router_the_usual_jobs_stay_to_choose() {
        let models = choices(&[], &OwnModels::default());
        assert_eq!(ids(&models), ["local-auto", "local-coder", "local-fast", "local-audio"]);
        assert_eq!(models[0]["context_window"], json!(USUAL_WINDOW));
    }

    #[test]
    fn jobs_have_a_readable_name() {
        assert_eq!(name("local-fast").as_deref(), Some("Local Fast"));
        assert_eq!(name("somebody-else"), None);
    }
}
