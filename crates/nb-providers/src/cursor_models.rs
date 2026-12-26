//! Cursor's model names.
//!
//! Cursor lists every combination of model, effort and speed on its own, such as `grok-4.7-high-fast`. NB Code shows
//! one model for them and lets the person choose the rest.

use crate::types::{DiscoveredModel, Speed};

/// From least to most thinking.
const EFFORTS: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];

/// Models that NB Code saved under a clearer name than Cursor's.
const RENAMED: [(&str, &str); 3] = [("cursor-grok-", "grok-"), ("glm-5p3", "glm-5.3"), ("deepseek-v41-flash-1017", "deepseek-v4.1-flash")];

/// One entry of Cursor's list, taken apart.
struct Entry {
    model: String,
    effort: Option<&'static str>,
    fast: bool,
}

impl Entry {
    fn read(id: &str) -> Self {
        let (rest, fast) = id.strip_suffix("-fast").map_or((id, false), |rest| (rest, true));
        let rest = rest.replace("-extra-high", "-xhigh");
        // Older models say `high-thinking`, newer ones `thinking-high`.
        let (rest, thinks) = rest.strip_suffix("-thinking").map_or((rest.as_str(), ""), |rest| (rest, "-thinking"));
        let effort = EFFORTS.into_iter().find(|level| rest.strip_suffix(level).is_some_and(|rest| rest.ends_with('-')));
        let model = effort.map_or(rest, |level| &rest[..rest.len() - level.len() - 1]);
        let renamed = RENAMED.iter().find_map(|(theirs, ours)| Some(format!("{ours}{}", model.strip_prefix(theirs)?)));
        Self { model: renamed.unwrap_or_else(|| model.into()) + thinks, effort, fast }
    }

    /// An entry that names no level, next to others that do, stands for the usual one.
    fn rank(&self) -> usize {
        rank(self.effort.unwrap_or("medium"))
    }
}

fn rank(effort: &str) -> usize {
    EFFORTS.iter().position(|level| *level == effort).unwrap_or_default()
}

/// Reads lines like `grok-4.7-high - Grok 4.7 High (current)`.
pub(crate) fn read_list(printed: &str) -> Vec<DiscoveredModel> {
    let mut models: Vec<DiscoveredModel> = Vec::new();
    for line in printed.lines() {
        let Some((id, name)) = line.trim().split_once(" - ").filter(|(id, _)| !id.contains(char::is_whitespace)) else {
            continue;
        };
        let entry = Entry::read(id);
        let at = models.iter().position(|model| model.id == entry.model).unwrap_or_else(|| {
            models.push(DiscoveredModel { name: plain_name(name), supports_vision: true, ..DiscoveredModel::named(&entry.model) });
            models.len() - 1
        });
        models[at].wire_ids.push(id.into());
    }
    for model in &mut models {
        let entries: Vec<Entry> = model.wire_ids.iter().map(|id| Entry::read(id)).collect();
        let mut levels: Vec<usize> = entries.iter().map(Entry::rank).collect();
        levels.sort_unstable();
        levels.dedup();
        if levels.len() > 1 {
            model.reasoning_efforts = levels.into_iter().map(|level| EFFORTS[level].into()).collect();
        }
        if entries.iter().any(|entry| entry.fast) && entries.iter().any(|entry| !entry.fast) {
            model.speeds = vec![Speed::new("fast", "Fast", "Faster replies for more of your Cursor usage")];
        }
    }
    models
}

/// The model's name without its effort, its speed and notes such as `(current)`.
fn plain_name(name: &str) -> String {
    let name: String = name.chars().filter(|c| !matches!(c, '\u{200b}'..='\u{200f}' | '\u{feff}')).collect();
    let notes = [" (current", " (default", " (NO ZDR"];
    let end = notes.iter().filter_map(|note| name.find(note)).min().unwrap_or(name.len());
    let extras = ["None", "Minimal", "Low", "Medium", "High", "Extra", "Max", "Fast", "1M"];
    name[..end].split_whitespace().filter(|word| !extras.contains(word)).collect::<Vec<_>>().join(" ")
}

/// Cursor's name for a model with the chosen effort and speed, or the closest it has.
pub(crate) fn wire_id(offered: &[DiscoveredModel], model: &str, effort: &str, speed: &str) -> String {
    let asked = model.trim();
    let Some(found) = offered.iter().find(|known| known.id == asked) else {
        return if asked == "default" { "auto".into() } else { asked.into() };
    };
    let wanted = match effort.trim().to_lowercase().as_str() {
        "turbo" => rank("low"),
        "ultra" | "persistent" => rank("max"),
        level if EFFORTS.contains(&level) => rank(level),
        _ => rank("high"),
    };
    let entries = found.wire_ids.iter().map(|id| (id, Entry::read(id)));
    let closest = entries.min_by_key(|(_, entry)| (entry.fast != (speed == "fast"), entry.rank() > wanted, entry.rank().abs_diff(wanted)));
    closest.map_or_else(|| asked.into(), |(id, _)| id.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lines as Cursor 2026.12.15 prints them, zero-width characters included.
    const LIST: &str = "Available models\n\nauto - Auto (default)\ncomposer-2.5 - Composer 2.5\ncomposer-2.5-fast - Composer 2.5 Fast\n\
        gpt-5.2-low - GPT-5.2 Low\ngpt-5.2 - GPT-5.2\ngpt-5.2-high - GPT-5.2 High\ngpt-5.2-high-fast - GPT-5.2 High Fast\n\
        grok-4.7-low - Grok 4.7 Low\ngrok-4.7-high-fast - Grok 4.7 High Fast\u{200b}\u{200b}\ngrok-4.7-high - Grok 4.7 High (current, default)\n\
        cursor-grok-4.6-high - Grok 4.6\ngpt-5.5-extra-high - GPT-5.5 Extra High\ngpt-5.5-high - GPT-5.5 High\nglm-5p3-flash-high - GLM 5.3 Flash\n\
        claude-4.6-opus-high-thinking - Opus 4.6 Thinking\nclaude-opus-5-thinking-max - Claude Opus 5 1M Max Thinking (NO ZDR)\n\
        nova-1 - Nova 1 (Preview) (current)\n\nTip: use --model <id> (or /model <id>) - to switch.\n";

    #[test]
    fn every_effort_and_speed_becomes_one_model() {
        let models = read_list(LIST);
        let seen: Vec<String> =
            models.iter().map(|m| format!("{} | {} | {} | {}", m.id, m.name, m.reasoning_efforts.join(" "), m.speeds.len())).collect();
        assert_eq!(
            seen,
            [
                "auto | Auto |  | 0",
                "composer-2.5 | Composer 2.5 |  | 1",
                "gpt-5.2 | GPT-5.2 | low medium high | 1",
                "grok-4.7 | Grok 4.7 | low high | 1",
                "grok-4.6 | Grok 4.6 |  | 0",
                "gpt-5.5 | GPT-5.5 | high xhigh | 0",
                "glm-5.3-flash | GLM 5.3 Flash |  | 0",
                "claude-4.6-opus-thinking | Opus 4.6 Thinking |  | 0",
                "claude-opus-5-thinking | Claude Opus 5 Thinking |  | 0",
                "nova-1 | Nova 1 (Preview) |  | 0",
            ]
        );
    }

    #[test]
    fn a_choice_finds_a_name_that_is_on_the_list() {
        let models = read_list(LIST);
        for (model, effort, speed, wire) in [
            ("grok-4.7", "high", "", "grok-4.7-high"),
            ("grok-4.7", "high", "fast", "grok-4.7-high-fast"),
            // The fast one only comes at another level, and the speed was asked for.
            ("grok-4.7", "low", "fast", "grok-4.7-high-fast"),
            ("grok-4.7", "medium", "", "grok-4.7-low"),
            ("grok-4.7", "persistent", "", "grok-4.7-high"),
            ("gpt-5.2", "medium", "", "gpt-5.2"),
            ("gpt-5.5", "xhigh", "", "gpt-5.5-extra-high"),
            ("grok-4.6", "low", "fast", "cursor-grok-4.6-high"),
            ("composer-2.5", "", "fast", "composer-2.5-fast"),
            ("default", "high", "", "auto"),
            ("brand-new", "high", "fast", "brand-new"),
        ] {
            assert_eq!(wire_id(&models, model, effort, speed), wire, "{model} {effort} {speed}");
        }
    }
}
