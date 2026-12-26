//! What an agent that keeps a session of its own still has to be told.

use nb_core::TimelineItem;
use serde_json::Value;

/// How much of it is told.
const MOST: usize = 24_000;

/// What an agent that goes on with its own conversation has not heard, without the newest message, which it gets
/// anyway: replies by others, and messages whose reply failed before it began, for example because the agent was
/// signed out. `driver` is whose conversation it is, and `driver_of` finds that for a provider.
pub fn missed(items: &[TimelineItem], driver: &str, driver_of: impl Fn(&str) -> Option<String>) -> Option<String> {
    let (_, earlier) = items.split_last()?;
    let details = |item: &TimelineItem| serde_json::from_str::<Value>(&item.metadata_json).unwrap_or_default();
    let heard = |details: &Value| details["session"]["driver"] == driver;
    // Only some agents say how far they got. A cut off reply of the others may have been read.
    let says_how_far = earlier.iter().any(|item| item.role == "assistant" && heard(&details(item)));
    let mut missed = Vec::new();
    let mut budget = MOST;
    for item in earlier.iter().rev() {
        let who = match item.role.as_str() {
            "assistant" => {
                let details = details(item);
                if heard(&details) {
                    break;
                }
                let by = item.provider_id.as_deref().and_then(&driver_of);
                if by.is_none_or(|by| by == driver) {
                    let never_began = item.content.starts_with('⚠') && details["tool_calls"] == 0;
                    if never_began || says_how_far && details["interrupted"] == true {
                        continue;
                    }
                    break;
                }
                "Reply by another model"
            }
            "user" => "User",
            "receipt" => &crate::crew::said_by(item).unwrap_or_else(|| "Subagent report".into()),
            "summary" => "Summary of what came before",
            _ => continue,
        };
        let said = nb_core::clip(&item.content, budget.min(4000));
        budget -= said.len().min(budget);
        missed.push(format!("{who}:\n{said}"));
        if budget == 0 {
            break;
        }
    }
    missed.reverse();
    (!missed.is_empty()).then(|| missed.join("\n\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use nb_core::new_id;
    use serde_json::json;

    #[test]
    fn a_message_that_never_reached_the_session_is_brought_along() {
        let item = |role: &str, content: &str, details: Value| TimelineItem {
            id: new_id("msg"),
            project_id: "p".into(),
            epoch_id: "e".into(),
            thread_id: Some("t".into()),
            lane_id: None,
            role: role.into(),
            content: content.into(),
            metadata_json: details.to_string(),
            tokens_in: 0,
            tokens_out: 0,
            cached_tokens: 0,
            provider_id: None,
            model: None,
            node: None,
            latency_ms: None,
            created_at: Utc::now(),
        };
        let heard = json!({ "session": { "driver": "codex", "at": "s#1" } });
        let mut items = vec![
            item("user", "one", json!({})),
            item("assistant", "ok", heard.clone()),
            item("user", "two", json!({})),
            item("assistant", "⚠ signed out", json!({ "interrupted": true, "session": null })),
            item("user", "three", json!({})),
        ];
        let missed = |items: &[TimelineItem], driver: &str| super::missed(items, driver, |id| Some(id.to_string()));
        assert_eq!(missed(&items, "codex").as_deref(), Some("User:\ntwo"));
        assert_eq!(missed(&items, "claudeAgent"), None, "it doesn't say what it heard");
        items[3] = item("assistant", "⚠ usage limit", json!({ "interrupted": true, "session": heard["session"] }));
        assert_eq!(missed(&items, "codex"), None, "the session has it");
        items[3] = item("assistant", "⚠ signed out", json!({ "interrupted": true, "tool_calls": 0 }));
        assert_eq!(missed(&items[2..], "claudeAgent").as_deref(), Some("User:\ntwo"), "nothing began");
        items[3].provider_id = Some("cursor".into());
        items[3].content = "done".into();
        assert_eq!(missed(&items, "codex").as_deref(), Some("User:\ntwo\n\nReply by another model:\ndone"));
    }
}
