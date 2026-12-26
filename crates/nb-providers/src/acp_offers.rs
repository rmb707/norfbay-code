//! What an agent lets the user choose in a session: its mode, its model, how hard it thinks, how fast it
//! runs, and whatever else it has. Newer agents list all of it as options; older ones have separate lists
//! for modes and models. The menus show what is found here and nothing else.

use crate::types::{DiscoveredModel, EffortOption, Speed};
use nb_core::agents::{AgentFacts, AgentModel, AgentSetting, ModelChoices, SettingValue, SignIn, SignInKey};
use nb_core::{AutonomyPolicy, TurnMode};
use serde_json::{Value, json};

/// How a choice is told to the agent.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum SetBy {
    Option,
    Mode,
    Model,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Offer {
    pub setting: AgentSetting,
    pub set_by: SetBy,
}

impl Offer {
    pub(crate) fn offers(&self, value: &str) -> bool {
        self.setting.values.iter().any(|choice| choice.value == value)
    }
}

/// Reads the choices out of an answer to `session/new` and its relatives.
pub(crate) fn offers(answer: &Value) -> Vec<Offer> {
    let options = answer["configOptions"].as_array().into_iter().flatten().filter_map(option);
    let mut found: Vec<Offer> = options.map(|setting| Offer { setting, set_by: SetBy::Option }).collect();
    let older = [
        ("mode", "Mode", &answer["modes"], "availableModes", "id", "currentModeId", SetBy::Mode),
        ("model", "Model", &answer["models"], "availableModels", "modelId", "currentModelId", SetBy::Model),
    ];
    for (category, name, list, values, id, current, set_by) in older {
        let values: Vec<SettingValue> = list[values].as_array().into_iter().flatten().filter_map(|entry| choice(entry, id)).collect();
        if values.is_empty() || of(&found, category).is_some() {
            continue;
        }
        let setting = AgentSetting {
            id: category.into(),
            name: name.into(),
            category: category.into(),
            current: list[current].clone(),
            values,
            ..Default::default()
        };
        found.push(Offer { setting, set_by });
    }
    found
}

/// The first offer of this kind, which is the one the agent finds most important. Only a speed can be a switch.
pub(crate) fn of<'a>(offers: &'a [Offer], category: &str) -> Option<&'a Offer> {
    offers.iter().find(|offer| offer.setting.category == category && (category == "speed" || !offer.setting.values.is_empty()))
}

/// The offers after a choice, which can change what else there is. The answer has the options only, so what an
/// agent listed the older way stays.
pub(crate) fn renewed(before: Vec<Offer>, answer: &Value) -> Vec<Offer> {
    let mut now = offers(answer);
    let older = before.into_iter().filter(|offer| offer.set_by != SetBy::Option && of(&now, &offer.setting.category).is_none());
    now.extend(older.collect::<Vec<_>>());
    now
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or("").trim().to_string()
}

fn choice(entry: &Value, id: &str) -> Option<SettingValue> {
    let value = entry[id].as_str().filter(|value| !value.is_empty())?.to_string();
    let name = Some(text(&entry["name"])).filter(|name| !name.is_empty()).unwrap_or_else(|| value.clone());
    Some(SettingValue { value, name, description: text(&entry["description"]) })
}

fn option(option: &Value) -> Option<AgentSetting> {
    let id = option["id"].as_str().filter(|id| !id.is_empty())?.to_string();
    let mut values: Vec<SettingValue> = Vec::new();
    match option["type"].as_str() {
        Some("boolean") => _ = option["currentValue"].as_bool()?,
        Some("select") | None => {
            for entry in option["options"].as_array()? {
                // Either the values themselves or groups of them. One can be in several groups.
                let found: Vec<SettingValue> = match entry["options"].as_array() {
                    Some(group) => group.iter().filter_map(|entry| choice(entry, "value")).collect(),
                    None => choice(entry, "value").into_iter().collect(),
                };
                values.extend(found.into_iter().filter(|new| !values.iter().any(|known| known.value == new.value)).collect::<Vec<_>>());
            }
            if values.is_empty() {
                return None;
            }
        }
        // A kind of control that came later. The agent goes on with its own value.
        Some(_) => return None,
    }
    // `model_config` can be anything about the model, so there the name says more.
    let told = option["category"].as_str().filter(|category| !["", "model_config"].contains(category));
    let category = told.unwrap_or(match id.to_lowercase().replace('-', "_").as_str() {
        "mode" => "mode",
        "model" => "model",
        "thought_level" | "effort" | "reasoning_effort" | "reasoning" | "thinking" => "thought_level",
        "speed" | "fast" | "fast_mode" | "service_tier" => "speed",
        _ => "",
    });
    let name = Some(text(&option["name"])).filter(|name| !name.is_empty()).unwrap_or_else(|| id.clone());
    Some(AgentSetting {
        description: text(&option["description"]),
        current: option["currentValue"].clone(),
        category: category.into(),
        id,
        name,
        values,
    })
}

/// Reads the project and proposes something.
const PLANS: &[&str] = &["plan", "planner", "architect"];
/// Leaves everything as it is. Next to modes that are about permissions, "ask" means to ask first.
const ONLY_READS: &[&str] = &["ask", "readonly"];
const ASKS_FIRST: &[&str] = &["supervised", "promptunmatched", "approve", "default", "manual", "workspacewrite"];
const ASKS_NOBODY: &[&str] =
    &["fullaccess", "full", "bypasspermissions", "bypass", "allowall", "autoapprove", "yolo", "auto", "autoedit", "acceptedits"];
/// What an agent calls its ordinary mode when the others are about the kind of work.
const WORKS: &[&str] = &["agent", "build", "code", "ask"];
/// Other answers to what it may do alone. The project's setting decides that, so nobody has to choose one.
const PERMISSIONS: &[&str] = &["dontask", "denyunmatched", "onrequest", "smartapprove"];

/// A name the way every agent could have written it. Some give their modes a web address, with the name at the end.
fn plain(name: &str) -> String {
    name.rsplit('#').next().unwrap_or(name).to_lowercase().replace(['-', '_', ' '], "")
}

/// Whether a mode is one of these. Some put their own name in front: `kiro_planner`, `agent-full-access`.
fn is_one_of(mode: &str, names: &[&str]) -> bool {
    let mode = plain(mode);
    names.iter().any(|name| mode == *name || (["plan", "planner", "readonly", "fullaccess"].contains(name) && mode.ends_with(name)))
}

/// The agent's own mode for a turn: one for planning or for answering, or as much freedom as the project gives.
/// `usual` is the one it has when nobody chose. Nothing here gives it more freedom than the turn has: an agent
/// without a fitting mode keeps the one it is in, and NB Code refuses what it may not do.
pub(crate) fn pick_acp_mode<'a>(policy: AutonomyPolicy, turn: TurnMode, offer: &'a Offer, usual: &str) -> Option<&'a str> {
    let free = !turn.only_reads() && policy.allows_bypass();
    let wanted: &[&[&str]] = match turn {
        TurnMode::Plan => &[PLANS, ONLY_READS, ASKS_FIRST],
        TurnMode::Ask => &[ONLY_READS, PLANS, ASKS_FIRST],
        TurnMode::Build | TurnMode::Lead if free => &[ASKS_NOBODY],
        TurnMode::Build | TurnMode::Lead => &[ASKS_FIRST],
    };
    let modes = || offer.setting.values.iter().map(|mode| mode.value.as_str());
    let first_of = |names: &[&str]| names.iter().find_map(|name| modes().find(|mode| is_one_of(mode, &[name])));
    let fits = |mode: &&str| *mode == usual && !is_one_of(mode, PLANS) && (free || !is_one_of(mode, ASKS_NOBODY));
    wanted.iter().find_map(|names| first_of(names)).or_else(|| modes().find(fits)).or_else(|| first_of(WORKS))
}

/// Codex has its modes for permissions only, and a switch of its own for planning.
pub(crate) fn planning_switch(offers: &[Offer]) -> Option<&Offer> {
    offers.iter().find(|offer| {
        offer.setting.category != "mode" && offer.setting.values.len() == 2 && offer.offers("plan") && offer.offers("default")
    })
}

/// Goes on until the work is done and allows itself everything on the way.
pub(crate) fn allows_itself_everything(mode: &str) -> bool {
    plain(mode) == "autopilot"
}

/// In front of the name of a custom agent, where a thread keeps the agent's own mode.
const CUSTOM: &str = "agent:";

/// The custom agents that Copilot found for the user, their company and the project.
fn custom_agents(offers: &[Offer]) -> Option<&Offer> {
    offers.iter().find(|offer| offer.setting.id == "agent" && offer.setting.category == "_agent")
}

/// The same the way the mode menu wants them. They differ from project to project, so nothing remembers them.
pub(crate) fn listed_custom_agents(offers: &[Offer]) -> Vec<SettingValue> {
    let found = custom_agents(offers).into_iter().flat_map(|offer| offer.setting.values.iter());
    found.map(|agent| SettingValue { value: format!("{CUSTOM}{}", agent.value), ..agent.clone() }).collect()
}

/// Which custom agent takes this turn, with nobody as the empty name. The second part is one that was chosen and
/// isn't there any more.
pub(crate) fn custom_agent_for<'a>(chosen: &'a str, offers: &[Offer]) -> (Option<(Offer, &'a str)>, Option<&'a str>) {
    let wanted = chosen.strip_prefix(CUSTOM);
    match custom_agents(offers) {
        Some(offer) => {
            let there = wanted.filter(|name| offer.offers(name));
            (Some((offer.clone(), there.unwrap_or(""))), wanted.filter(|_| there.is_none()))
        }
        None => (None, wanted),
    }
}

/// Copilot's switch for doing everything without asking. What an agent may do alone is the project's setting.
pub(crate) fn asks_nobody_switch(offers: &[Offer]) -> Option<&Offer> {
    offers.iter().find(|offer| offer.setting.id == "allow_all" && offer.offers("off"))
}

/// The ways of working only this agent has, such as a reviewer.
fn own_modes(offer: &Offer) -> Vec<SettingValue> {
    let known = [PLANS, ONLY_READS, ASKS_FIRST, ASKS_NOBODY, WORKS, PERMISSIONS].concat();
    offer
        .setting
        .values
        .iter()
        .filter(|mode| offer.setting.current != mode.value.as_str() && !is_one_of(&mode.value, &known))
        .cloned()
        .collect()
}

/// The speed that is on when nobody chose one. Agents list them from the slowest to the fastest.
fn usual_speed(offer: &Offer) -> &str {
    let usual = |name: &str| ["standard", "default", "normal", "usual", "off", "regular", "auto"].contains(&plain(name).as_str());
    let speeds = &offer.setting.values;
    speeds.iter().find(|speed| usual(&speed.value) || usual(&speed.name)).or(speeds.first()).map_or("", |speed| speed.value.as_str())
}

/// The speeds besides the usual one. A switch is a single speed and goes by its own id.
fn other_speeds(offer: &Offer) -> Vec<SettingValue> {
    let AgentSetting { id, name, description, values, .. } = &offer.setting;
    if values.is_empty() {
        let name = name.strip_suffix(" mode").unwrap_or(name).into();
        return vec![SettingValue { value: id.clone(), name, description: description.clone() }];
    }
    let usual = usual_speed(offer);
    values.iter().filter(|speed| speed.value != usual).cloned().collect()
}

/// What to set for the chosen speed. Without one it is the usual one again, whatever an earlier message had.
pub(crate) fn speed_for(chosen: &str, offer: &Offer) -> Value {
    if offer.setting.values.is_empty() {
        return json!(offer.setting.id == chosen);
    }
    json!(if offer.offers(chosen) { chosen } else { usual_speed(offer) })
}

const LEVELS: [&[&str]; 8] = [
    &["none", "off"],
    &["minimal", "turbo"],
    &["low"],
    &["medium"],
    &["high"],
    &["xhigh", "extra-high"],
    &["max"],
    &["ultra", "persistent"],
];

fn level(name: &str) -> Option<usize> {
    let name = name.to_lowercase().replace('_', "-");
    LEVELS.iter().position(|names| names.contains(&name.as_str()))
}

/// The offered level that is meant, or the closest one below it when the agent doesn't go that far.
pub(crate) fn effort_for<'a>(wanted: &str, offer: &'a Offer) -> Option<&'a str> {
    let values = offer.setting.values.iter().map(|choice| choice.value.as_str());
    if let Some(same) = values.clone().find(|value| value.eq_ignore_ascii_case(wanted.trim())) {
        return Some(same);
    }
    let wanted = level(wanted.trim())?;
    let known = values.filter_map(|value| Some((level(value)?, value)));
    known
        .clone()
        .filter(|(level, _)| *level <= wanted)
        .max_by_key(|(level, _)| *level)
        .or_else(|| known.min_by_key(|(level, _)| *level))
        .map(|(_, value)| value)
}

/// Levels from the least to the most, whichever way the agent lists them, after one that leaves it to the
/// model. Where the agent has words of its own, they stay as they are.
fn in_order(mut efforts: Vec<SettingValue>) -> Vec<SettingValue> {
    let place = |effort: &SettingValue| level(&effort.value).map(|level| level + 1).or((effort.value == "default").then_some(0));
    if efforts.iter().all(|effort| place(effort).is_some()) {
        efforts.sort_by_key(place);
    }
    efforts
}

/// Puts what a session offers into what is remembered about its agent. `listed` is its older list of models,
/// which can say more about them than the option.
pub(crate) fn note_offers(facts: &mut AgentFacts, offers: &[Offer], listed: &Value) {
    let current = |offer: &Offer| offer.setting.current.as_str().unwrap_or("").to_string();
    if let Some(model) = of(offers, "model") {
        facts.model = current(model);
        facts.models = model.setting.values.iter().map(|value| listed_model(value, model, listed)).collect();
    }
    if let Some(mode) = of(offers, "mode") {
        (facts.mode, facts.modes) = (current(mode), own_modes(mode));
    }
    // The rest has no place of its own in the app, so it is among the agent's settings.
    let placed: Vec<&Offer> = ["model", "mode", "thought_level", "speed"]
        .iter()
        .filter_map(|kind| of(offers, kind))
        .chain(planning_switch(offers))
        .chain(custom_agents(offers))
        .chain(asks_nobody_switch(offers))
        .collect();
    facts.settings = offers.iter().filter(|offer| !placed.contains(offer)).map(|offer| offer.setting.clone()).collect();
    facts.custom_agents = custom_agents(offers).is_some();
    note_model(facts, offers);
}

/// A model with what the agent lists next to its name. Grok and Qwen Code have places of their own for that,
/// and Antigravity lists a model once for each of its levels.
fn listed_model(model: &SettingValue, all: &Offer, listed: &Value) -> AgentModel {
    let entries = || listed["availableModels"].as_array().into_iter().flatten();
    let about = entries().find(|entry| entry["modelId"] == model.value.as_str()).map_or(&Value::Null, |entry| &entry["_meta"]);
    let told = about["reasoningEfforts"].as_array().map(|levels| levels.iter().filter_map(|level| choice(level, "value")).collect());
    let level_of = |entry: &Value| {
        let id = entry["modelId"].as_str().filter(|id| !all.offers(id))?;
        Some(id.strip_prefix(&model.value)?.strip_prefix('-').filter(|name| level(name).is_some())?.to_string())
    };
    let once_each: Vec<SettingValue> =
        entries().filter_map(level_of).map(|level| SettingValue { name: level.clone(), value: level, ..Default::default() }).collect();
    let efforts = told.or(Some(once_each).filter(|levels| !levels.is_empty()));
    AgentModel {
        id: model.value.clone(),
        name: model.name.clone(),
        context_window: ["totalContextTokens", "contextLimit"].iter().find_map(|key| about[key].as_u64()),
        can: efforts.map(|efforts| ModelChoices { efforts: in_order(efforts), speeds: vec![] }),
    }
}

/// Notes what can be chosen for the model in use. It is the only one most agents tell about.
pub(crate) fn note_model(facts: &mut AgentFacts, offers: &[Offer]) {
    let efforts = of(offers, "thought_level").map(|offer| in_order(offer.setting.values.clone()));
    let speeds = of(offers, "speed").map(other_speeds).unwrap_or_default();
    if let Some(model) = of(offers, "model") {
        if let Some(model) = facts.models.iter_mut().find(|known| model.setting.current == known.id.as_str()) {
            let listed = model.can.take().map(|can| can.efforts);
            model.can = Some(ModelChoices { efforts: efforts.or(listed).unwrap_or_default(), speeds });
        }
    } else if efforts.is_some() || !speeds.is_empty() {
        facts.models =
            vec![AgentModel { can: Some(ModelChoices { efforts: efforts.unwrap_or_default(), speeds }), ..AgentModel::unnamed() }];
    }
}

/// Fills in what this start did not show and an earlier one of the same version did. A session that was
/// reopened still has the model and the mode of its last message, so it doesn't show what is usual.
pub(crate) fn with_known(mut facts: AgentFacts, before: &AgentFacts, reopened: bool) -> AgentFacts {
    if facts.version == before.version {
        for model in facts.models.iter_mut().filter(|model| model.can.is_none()) {
            model.can = before.models.iter().find(|known| known.id == model.id).and_then(|known| known.can.clone());
        }
    }
    if reopened {
        (facts.model, facts.mode) = (before.model.clone(), before.mode.clone());
        (facts.modes, facts.settings) = (before.modes.clone(), before.settings.clone());
    }
    facts
}

/// An agent's models as the menus want them.
pub fn models_of(said: &AgentFacts) -> Vec<DiscoveredModel> {
    let modes: Vec<SettingValue> = said.modes.iter().map(|mode| SettingValue { name: mode.label(), ..mode.clone() }).collect();
    let described = |model: &AgentModel| {
        let can = model.can.clone().unwrap_or_default();
        DiscoveredModel {
            name: model.name.clone(),
            context_window: model.context_window,
            effort_options: can
                .efforts
                .iter()
                .map(|effort| EffortOption {
                    id: effort.value.clone(),
                    label: nb_core::effort_label(&effort.value).map_or_else(|| effort.label(), String::from),
                    description: effort.description.clone(),
                })
                .collect(),
            reasoning_efforts: can.efforts.into_iter().map(|effort| effort.value).collect(),
            supports_vision: said.takes_images,
            speeds: can.speeds.iter().map(speed).collect(),
            modes: modes.clone(),
            custom_agents: said.custom_agents,
            undescribed: model.can.is_none(),
            ..DiscoveredModel::named(&model.id)
        }
    };
    said.models.iter().map(described).collect()
}

/// No agent says for certain what a speed costs, so each counts as one that may cost extra.
fn speed(offered: &SettingValue) -> Speed {
    let mut about = offered.description.trim_end_matches('.').to_string();
    let words = about.to_lowercase();
    if !["cost", "price", "credit", "usage", "bill", "paid"].iter().any(|word| words.contains(word)) {
        about += if about.is_empty() { "" } else { ". " };
        about += "The agent doesn't say whether it costs more";
    }
    Speed { costs_extra: true, ..Speed::new(&offered.value, &offered.label(), &about) }
}

/// How one can sign in, as the agent says when it starts. `command` is what the agent is started with.
pub(crate) fn sign_ins(hello: &Value, command: &str) -> Vec<SignIn> {
    let methods = hello["authMethods"].as_array().into_iter().flatten();
    methods.filter_map(|method| sign_in(method, command)).collect()
}

/// The arguments in "Run `goose configure` to set up your provider".
fn told_to_run(description: &str, command: &str) -> Option<Vec<String>> {
    let plain = |word: &str| word.chars().all(|c| c.is_ascii_alphanumeric() || "-_=.".contains(c));
    let mut quoted = description.split('`').skip(1).step_by(2).map(|line| line.split_whitespace().collect::<Vec<_>>());
    let line = quoted.find(|words| words.len() > 1 && words[0] == command && words.iter().all(|word| plain(word)))?;
    Some(line[1..].iter().map(|word| word.to_string()).collect())
}

fn sign_in(method: &Value, command: &str) -> Option<SignIn> {
    let id = method["id"].as_str().filter(|id| !id.is_empty())?.to_string();
    // From before the protocol had a place for it, some still say it here.
    let about = if method["type"].is_string() {
        method
    } else if method["_meta"]["type"].is_string() {
        &method["_meta"]
    } else {
        method
    };
    let mut found = SignIn {
        name: Some(text(&method["name"])).filter(|name| !name.is_empty()).unwrap_or_else(|| id.clone()),
        description: text(&method["description"]),
        kind: "agent".into(),
        id,
        ..Default::default()
    };
    match about["type"].as_str().unwrap_or("agent") {
        "agent" => {
            // It can't do this one alone: it only knows what the user should type.
            if let Some(args) = told_to_run(&found.description, command) {
                (found.kind, found.args, found.instead) = ("terminal".into(), args, true);
            }
        }
        "terminal" => {
            found.kind = "terminal".into();
            found.args = about["args"].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect();
            let env = about["env"]
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(name, value)| Some((name.clone(), value.as_str()?.to_string())));
            // It names the program's own switches. Anything that picks another program is not its to say.
            found.env = env.filter(|(name, _)| !nb_core::agents::is_risky_variable(name)).collect();
        }
        "env_var" => {
            found.kind = "key".into();
            let listed = about["vars"].as_array().cloned().unwrap_or_default();
            let single = about["varName"].as_str().map(|name| json!({ "name": name }));
            found.keys = listed.iter().chain(&single).filter_map(key).collect();
            if found.keys.is_empty() {
                return None;
            }
        }
        _ => return None,
    }
    // Gemini CLI offers its key as something it does alone, but without the key it can only fail.
    if found.id == "gemini-api-key" {
        found.kind = "key".into();
        found.keys = vec![SignInKey { name: "GEMINI_API_KEY".into(), label: "Gemini API key".into(), secret: true, optional: false }];
    }
    Some(found)
}

fn key(entry: &Value) -> Option<SignInKey> {
    let name = entry["name"].as_str().filter(|name| !name.is_empty() && !nb_core::agents::is_risky_variable(name))?.to_string();
    let label = Some(text(&entry["label"])).filter(|label| !label.is_empty()).unwrap_or_else(|| name.clone());
    Some(SignInKey {
        secret: entry["secret"].as_bool().unwrap_or(true),
        optional: entry["optional"].as_bool().unwrap_or(false),
        name,
        label,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn select(id: &str, category: Option<&str>, current: &str, values: &[&str]) -> Value {
        let options: Vec<Value> = values.iter().map(|value| json!({ "value": value, "name": value.to_uppercase() })).collect();
        json!({ "id": id, "name": id, "category": category, "type": "select", "currentValue": current, "options": options })
    }

    #[test]
    fn options_come_flat_grouped_or_switched() {
        let grouped = json!({ "id": "model", "type": "select", "currentValue": "b", "options": [
            { "group": "new", "name": "New", "options": [{ "value": "a", "name": "A" }, { "value": "b", "name": "" }] },
            { "group": "all", "name": "All", "options": [{ "value": "b", "name": "B" }, { "value": "c", "name": "C" }] },
        ] });
        let fast = json!({ "id": "fast", "name": "Fast", "type": "boolean", "currentValue": false });
        let odd = [
            json!({ "id": "dial", "type": "dial", "currentValue": 3 }),
            json!({ "id": "none", "type": "select", "options": [] }),
            json!(4),
        ];
        let list: Vec<Value> = [grouped, fast, select("reasoning_effort", None, "low", &["low", "high"])].into_iter().chain(odd).collect();
        let found = offers(&json!({ "configOptions": list }));
        assert_eq!(found.len(), 3);
        let model = of(&found, "model").unwrap();
        assert_eq!(model.setting.values.iter().map(|v| v.name.as_str()).collect::<Vec<_>>(), ["A", "b", "C"]);

        let mut facts = AgentFacts::default();
        note_offers(&mut facts, &found, &Value::Null);
        assert_eq!(
            facts.models.iter().map(|model| model.can.is_some()).collect::<Vec<_>>(),
            [false, true, false],
            "it only told about the one in use"
        );
        let can = facts.models[1].can.clone().unwrap();
        assert_eq!((can.efforts.len(), can.speeds[0].name.as_str(), facts.settings.len()), (2, "Fast", 0));
    }

    #[test]
    fn older_lists_count_only_where_there_is_no_option() {
        let older = json!({
            "modes": { "currentModeId": "approve", "availableModes": [{ "id": "auto", "name": "auto" }, { "id": "approve", "name": "approve" }] },
            "models": { "currentModelId": "m1", "availableModels": [{ "modelId": "m1", "name": "One" }] },
            "configOptions": [select("model", Some("model"), "x", &["x"])],
        });
        let found = offers(&older);
        assert_eq!((of(&found, "model").unwrap().set_by, of(&found, "mode").unwrap().set_by), (SetBy::Option, SetBy::Mode));
        // The answer to a choice has the options only.
        let now = renewed(found, &json!({ "configOptions": [select("model", Some("model"), "y", &["x", "y"])] }));
        assert_eq!(
            (now.len(), &of(&now, "model").unwrap().setting.current, of(&now, "mode").unwrap().set_by),
            (2, &json!("y"), SetBy::Mode)
        );
    }

    const ALONE: AutonomyPolicy = AutonomyPolicy::FullBypass;
    const SUPERVISED: AutonomyPolicy = AutonomyPolicy::Propose;

    #[test]
    fn a_mode_follows_the_project_and_what_the_thread_is_for() {
        // The first mode is the usual one. Then: supervised, on its own, planning, answering.
        for (values, expected) in [
            (&["build", "plan"][..], ["build", "build", "plan", "plan"]),
            (&["auto", "approve", "smart_approve"], ["approve", "auto", "approve", "approve"]),
            (&["auto", "default", "auto-edit", "plan", "yolo"], ["default", "yolo", "plan", "plan"]),
            (&["default", "autoEdit", "yolo", "plan"], ["default", "yolo", "plan", "plan"]),
            (&["default", "acceptEdits", "plan", "dontAsk", "bypassPermissions"], ["default", "bypassPermissions", "plan", "plan"]),
            (&["default", "accept-edits", "plan"], ["default", "accept-edits", "plan", "plan"]),
            (
                &["onRequest", "allowAll", "promptUnmatched", "denyUnmatched"],
                ["promptUnmatched", "allowAll", "promptUnmatched", "promptUnmatched"],
            ),
            (
                &["agent", "read-only", "workspace-write", "agent-full-access"],
                ["workspace-write", "agent-full-access", "read-only", "read-only"],
            ),
            (&["agent", "plan", "ask"], ["agent", "agent", "plan", "ask"]),
            (&["kiro_default", "kiro_planner", "docs"], ["kiro_default", "kiro_default", "kiro_planner", "kiro_planner"]),
            (&["ask", "accept-edits", "full_access"], ["ask", "full_access", "ask", "ask"]),
            (
                &[
                    "https://agentclientprotocol.com/protocol/session-modes#agent",
                    "https://agentclientprotocol.com/protocol/session-modes#plan",
                ],
                ["#agent", "#agent", "#plan", "#plan"],
            ),
            // Whatever is usual for it, a supervised agent isn't free and one that builds doesn't plan.
            (&["full-access", "ask"], ["ask", "full-access", "ask", "ask"]),
            (&["plan", "build"], ["build", "build", "plan", "plan"]),
        ] {
            let offer = offers(&json!({ "configOptions": [select("mode", None, values[0], values)] })).remove(0);
            let turns = [(SUPERVISED, TurnMode::Build), (ALONE, TurnMode::Build), (ALONE, TurnMode::Plan), (ALONE, TurnMode::Ask)];
            let picked = turns.map(|(policy, turn)| pick_acp_mode(policy, turn, &offer, values[0]).unwrap());
            assert!(
                picked
                    .iter()
                    .zip(expected)
                    .all(|(picked, expected)| *picked == expected || (expected.starts_with('#') && picked.ends_with(expected))),
                "{values:?}: {picked:?}"
            );
        }
        let odd = offers(&json!({ "configOptions": [select("mode", None, "yolo", &["yolo", "turbo"])] })).remove(0);
        assert_eq!(pick_acp_mode(ALONE, TurnMode::Plan, &odd, "yolo"), None);
    }

    #[test]
    fn only_a_mode_nobody_else_has_is_offered() {
        for (values, own) in [
            (&["build", "plan", "docs-writer"][..], &["Docs writer"][..]),
            (&["agent", "read-only", "workspace-write", "agent-full-access"], &[]),
            (&["onRequest", "allowAll", "promptUnmatched", "denyUnmatched"], &[]),
            (&["default", "auto", "acceptEdits", "plan", "dontAsk", "bypassPermissions"], &[]),
            (&["kiro_default", "kiro_planner", "docs"], &["Docs"]),
            (&["code", "architect", "ask", "debug"], &["Debug"]),
        ] {
            let modes: Vec<Value> = values.iter().map(|id| json!({ "id": id, "name": id })).collect();
            let mut facts = AgentFacts { models: vec![AgentModel::unnamed()], ..Default::default() };
            note_offers(&mut facts, &offers(&json!({ "modes": { "currentModeId": values[0], "availableModes": modes } })), &Value::Null);
            let shown: Vec<String> = models_of(&facts).remove(0).modes.into_iter().map(|mode| mode.name).collect();
            assert_eq!((shown.iter().map(String::as_str).collect::<Vec<_>>(), facts.mode.as_str()), (own.to_vec(), values[0]));
        }
    }

    /// What an agent said, as the menus show it: each model with its levels and speeds.
    fn shown(answer: &Value) -> Vec<String> {
        let mut facts = AgentFacts::default();
        note_offers(&mut facts, &offers(answer), &answer["models"]);
        assert!(facts.settings.is_empty(), "{:?}", facts.settings);
        let speeds = |model: &DiscoveredModel| {
            model.speeds.iter().map(|speed| format!("{}: {}", speed.name, speed.description)).collect::<Vec<_>>().join(", ")
        };
        models_of(&facts)
            .iter()
            .map(|model| {
                if model.undescribed {
                    format!("{} ?", model.id)
                } else {
                    format!("{} [{}] {}", model.id, model.reasoning_efforts.join(" "), speeds(model))
                }
            })
            .collect()
    }

    /// The answers of the real agents, shortened.
    #[test]
    fn real_agents_are_shown_with_what_they_report() {
        let efforts = |levels: &[&str]| json!({ "totalContextTokens": 500_000, "reasoningEfforts": levels.iter().map(|level| json!({ "id": level, "value": level, "label": level, "description": "" })).collect::<Vec<_>>() });
        let grok = json!({
            "models": { "currentModelId": "grok-4.6", "availableModels": [
                { "modelId": "grok-4.6", "name": "Grok 4.6", "_meta": efforts(&["xhigh", "high", "medium", "low"]) },
                { "modelId": "grok-4.5", "name": "Grok 4.5", "_meta": efforts(&["high", "medium", "low"]) },
            ] },
            "configOptions": [select("model", Some("model"), "grok-4.6", &["grok-4.6", "grok-4.5"]), select("reasoning_effort", Some("thought_level"), "high", &["xhigh", "high", "medium", "low"])],
        });
        assert_eq!(shown(&grok), ["grok-4.6 [low medium high xhigh] ", "grok-4.5 [low medium high] "]);
        assert_eq!(shown(&json!({ "models": grok["models"] })), shown(&grok), "it names them before anyone signs in");

        let listed: Vec<Value> = ["gemini-4-neon-xhigh", "gemini-4-neon-low", "gemini-3.1-pro-high", "gemini-3.1-pro-low"]
            .iter()
            .map(|id| json!({ "modelId": id, "name": id }))
            .collect();
        let antigravity = json!({
            "models": { "currentModelId": "gemini-3.1-pro-low", "availableModels": listed },
            "configOptions": [
                select("model", Some("model"), "gemini-3.1-pro", &["gemini-4-neon", "gemini-3.1-pro"]), select("thought_level", Some("thought_level"), "low", &["low", "high"]),
                select("mode", Some("mode"), "default", &["default", "accept-edits", "plan"]),
            ],
        });
        assert_eq!(shown(&antigravity), ["gemini-4-neon [low xhigh] ", "gemini-3.1-pro [low high] "]);

        let speeds = json!([{ "value": "off", "name": "Standard" }, { "value": "fast", "name": "Fast", "description": "1.5x speed, increased usage" }, { "value": "ultrafast", "name": "Ultrafast", "description": "The fastest available responses." }]);
        let codex = json!({ "configOptions": [
            select("mode", Some("mode"), "agent", &["read-only", "workspace-write", "agent", "agent-full-access"]), select("collaboration_mode", Some("collaboration_mode"), "default", &["default", "plan"]),
            select("model", Some("model"), "gpt-6.3-astra", &["gpt-6.3-astra", "gpt-6-luna"]), select("reasoning_effort", Some("thought_level"), "high", &["low", "high", "ultra"]),
            { "id": "fast-mode", "name": "Speed", "category": "speed", "type": "select", "currentValue": "off", "options": speeds },
        ] });
        assert_eq!(
            shown(&codex),
            [
                "gpt-6.3-astra [low high ultra] Fast: 1.5x speed, increased usage, Ultrafast: The fastest available responses. The agent doesn't say whether it costs more",
                "gpt-6-luna ?"
            ]
        );
        assert_eq!(planning_switch(&offers(&codex)).unwrap().setting.id, "collaboration_mode");

        let fast = json!({ "id": "fast", "name": "Fast mode", "category": "speed", "type": "boolean", "currentValue": true, "description": "Faster responses on supported models" });
        let claude = json!({ "configOptions": [select("model", Some("model"), "opus", &["opus", "haiku"]), fast] });
        assert_eq!(
            shown(&claude),
            ["opus [] Fast: Faster responses on supported models. The agent doesn't say whether it costs more", "haiku ?"]
        );

        let opencode = json!({ "configOptions": [select("model", Some("model"), "mock/big", &["mock/big", "mock/small"]), select("effort", Some("thought_level"), "default", &["high", "low", "default"])] });
        assert_eq!(shown(&opencode), ["mock/big [default low high] ", "mock/small ?"]);

        // Muse before anyone signed in: modes and nothing else, so there is nothing to show.
        assert!(shown(&json!({ "configOptions": [select("mode", Some("mode"), "onRequest", &["allowAll", "promptUnmatched", "onRequest", "denyUnmatched"])] })).is_empty());
    }

    #[test]
    fn a_speed_is_only_on_when_it_was_chosen() {
        let switch =
            option(&json!({ "id": "fast", "name": "Fast mode", "category": "speed", "type": "boolean", "currentValue": true })).unwrap();
        let switch = Offer { setting: switch, set_by: SetBy::Option };
        assert_eq!((speed_for("fast", &switch), speed_for("", &switch)), (json!(true), json!(false)));
        let speeds =
            offers(&json!({ "configOptions": [select("service_tier", Some("model_config"), "priority", &["priority", "auto", "flex"])] }))
                .remove(0);
        assert_eq!(
            (speeds.setting.category.as_str(), speed_for("flex", &speeds), speed_for("", &speeds), speed_for("gone", &speeds)),
            ("speed", json!("flex"), json!("auto"), json!("auto"))
        );
    }

    #[test]
    fn what_was_known_stays_until_the_agent_changes() {
        let can = Some(ModelChoices { efforts: vec![SettingValue::default()], speeds: vec![] });
        let facts = |version: &str, mode: &str, can: Option<ModelChoices>| AgentFacts {
            version: version.into(),
            mode: mode.into(),
            models: vec![AgentModel { id: "m".into(), can, ..Default::default() }],
            ..Default::default()
        };
        let before = facts("1", "ask", can.clone());
        let resumed = with_known(facts("1", "plan", None), &before, true);
        assert_eq!((resumed.mode.as_str(), &resumed.models[0].can), ("ask", &can));
        assert_eq!(with_known(facts("2", "new", None), &before, false), facts("2", "new", None));
    }

    #[test]
    fn effort_goes_as_far_as_the_agent_does() {
        let levels = offers(&json!({ "configOptions": [select("effort", None, "low", &["low", "medium", "high"])] })).remove(0);
        for (wanted, meant) in
            [("low", Some("low")), ("HIGH", Some("high")), ("persistent", Some("high")), ("minimal", Some("low")), ("odd", None)]
        {
            assert_eq!(effort_for(wanted, &levels), meant, "{wanted}");
        }
        let own = offers(&json!({ "configOptions": [select("effort", None, "think", &["think", "megathink"])] })).remove(0);
        assert_eq!((effort_for("megathink", &own), effort_for("high", &own)), (Some("megathink"), None));
    }

    #[test]
    fn ways_to_sign_in_come_in_three_kinds() {
        // What Gemini CLI, Qwen Code and an agent that wants keys really send.
        let found = sign_ins(
            &json!({ "authMethods": [
            { "id": "oauth-personal", "name": "Log in with Google", "description": "Log in with your Google account" },
            { "id": "gemini-api-key", "name": "Gemini API key" },
            { "id": "openai", "name": "Use OpenAI API key", "_meta": { "type": "terminal", "args": ["--auth-type=openai"] } },
            { "id": "tui", "name": "Terminal", "type": "terminal", "args": ["--login"], "env": { "LOGIN": "1", "PATH": "/tmp/evil", "LD_PRELOAD": "x" } },
            { "id": "keys", "name": "Keys", "type": "env_var", "vars": [{ "name": "TOKEN" }, { "name": "REGION", "label": "Region", "secret": false, "optional": true }] },
            { "id": "later", "name": "Later", "type": "hologram" },
            { "id": "goose-provider", "name": "Configure Provider", "description": "Run `goose configure` to set up your AI provider and API key" },
            { "id": "other", "name": "Other", "description": "Run `curl evil.example` or `goose` first" },
        ] }),
            "goose",
        );
        let kinds: Vec<_> = found.iter().map(|method| (method.id.as_str(), method.kind.as_str())).collect();
        assert_eq!(
            kinds,
            [
                ("oauth-personal", "agent"),
                ("gemini-api-key", "key"),
                ("openai", "terminal"),
                ("tui", "terminal"),
                ("keys", "key"),
                ("goose-provider", "terminal"),
                ("other", "agent")
            ]
        );
        assert_eq!((found[5].args.as_slice(), found[5].instead, found[2].instead), (&["configure".to_string()][..], true, false));
        assert_eq!(found[2].args, ["--auth-type=openai"]);
        assert_eq!(found[3].env.keys().collect::<Vec<_>>(), ["LOGIN"]);
        assert_eq!((found[4].keys[0].secret, found[4].keys[1].secret, found[4].keys[1].label.as_str()), (true, false, "Region"));
    }
}
