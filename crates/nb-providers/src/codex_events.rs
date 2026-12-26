//! Turns what Codex reports during a reply into what the chat shows.

use crate::cli_bridges::{count_of, mcp_text, text_of};
use crate::codex_questions::plain_command;
use crate::own_tools;
use crate::types::{ContextSize, PlanStepEntry, StreamEvent, TurnOutcome};
use nb_core::prices::Tokens;
use nb_core::usage_log::{InputTokens, normalize_token_usage};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use tokio::sync::mpsc::Sender;

/// One thing Codex did, as the chat's list of steps shows it.
struct Step {
    id: String,
    name: String,
    kind: &'static str,
    arguments: Value,
    output: String,
}

#[derive(Default)]
pub(crate) struct CodexEvents {
    /// The message being written, and those that arrived in pieces. They also come as a whole afterwards.
    message: String,
    in_pieces: HashSet<String>,
    /// What Codex calls the message it wrote last, until it goes on: `commentary` or `final_answer`.
    phase: String,
    /// The part of the reasoning being written.
    thought: String,
    /// The files each step changes, with their patches.
    changes: HashMap<String, Vec<(String, String)>>,
    /// Helpers that still work, by their thread, with the name of the step that shows them.
    helpers: HashMap<String, String>,
    /// What the session had used before this reply.
    used_before: Option<Value>,
}

impl CodexEvents {
    /// The files a step wants to change, with their patches.
    pub(crate) fn changed_by(&self, step: &str) -> &[(String, String)] {
        self.changes.get(step).map_or(&[], Vec::as_slice)
    }

    /// Codex starts another turn by itself, so what it said last was not the answer yet.
    pub(crate) fn goes_on(&mut self) {
        self.phase = "commentary".into();
    }

    /// The sessions of the helpers that still work.
    pub(crate) fn helpers(self) -> HashSet<String> {
        self.helpers.into_keys().collect()
    }

    /// Reads one notification about this reply. Returns questions Codex asks without waiting for the answer.
    pub(crate) async fn read(
        &mut self,
        method: &str,
        params: &Value,
        outcome: &mut TurnOutcome,
        tx: &Sender<StreamEvent>,
    ) -> Option<Value> {
        match method {
            "item/started" => self.item(&params["item"], false, outcome, tx).await,
            "item/completed" => return self.finished(&params["item"], outcome, tx).await,
            "item/agentMessage/delta" | "item/plan/delta" => {
                self.in_pieces.insert(text_of(params, "itemId").into());
                self.write(text_of(params, "itemId"), text_of(params, "delta"), outcome, tx).await;
            }
            "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" => {
                let part = format!("{} {method} {} {}", text_of(params, "itemId"), params["summaryIndex"], params["contentIndex"]);
                self.think(part, text_of(params, "delta"), outcome, tx).await;
            }
            "turn/plan/updated" => {
                let steps = params["plan"].as_array().into_iter().flatten().map(|step| PlanStepEntry {
                    content: text_of(step, "step").into(),
                    status: if step["status"] == "inProgress" { "in_progress" } else { text_of(step, "status") }.into(),
                });
                outcome.plan_changed(steps.collect(), tx).await;
            }
            "thread/tokenUsage/updated" => self.count(&params["tokenUsage"], outcome, tx).await,
            "model/rerouted" => {
                let text = format!("{} answers instead of {} from here on.", text_of(params, "toModel"), text_of(params, "fromModel"));
                self.remark(&text, outcome, tx).await;
            }
            // Codex goes on by itself after these. The last one before it gives up ends the reply instead.
            "error" if params["willRetry"] == true => {
                let error = &params["error"];
                let details = Some(text_of(error, "additionalDetails")).filter(|details| !details.is_empty());
                let text = [text_of(error, "message")].into_iter().chain(details).collect::<Vec<_>>().join(": ");
                self.remark(&text, outcome, tx).await;
            }
            "warning" => self.remark(text_of(params, "message"), outcome, tx).await,
            "mcpServer/startupStatus/updated"
                if params["name"] == own_tools::NAME_IN_CODEX && matches!(text_of(params, "status"), "failed" | "cancelled") =>
            {
                let why = params["error"].as_str().unwrap_or(text_of(params, "status"));
                self.remark(&own_tools::missing("Codex", why), outcome, tx).await;
            }
            _ => {}
        }
        None
    }

    async fn write(&mut self, message: &str, text: &str, outcome: &mut TurnOutcome, tx: &Sender<StreamEvent>) {
        if self.message != message {
            self.message = message.into();
            match std::mem::take(&mut self.phase).as_str() {
                "commentary" => outcome.take_note(tx).await,
                "final_answer" => outcome.keep_reply(),
                _ => {}
            }
            outcome.new_paragraph(tx).await;
        }
        outcome.say(text, tx).await;
    }

    async fn think(&mut self, part: String, text: &str, outcome: &mut TurnOutcome, tx: &Sender<StreamEvent>) {
        if self.thought != part {
            self.thought = part;
            outcome.new_thought = true;
        }
        outcome.think(text, tx).await;
    }

    /// Adds a line of NB Code's own to the reasoning.
    async fn remark(&mut self, text: &str, outcome: &mut TurnOutcome, tx: &Sender<StreamEvent>) {
        self.think(format!("remark {}", outcome.reasoning_text.len()), &format!("{text}\n"), outcome, tx).await;
    }

    async fn finished(&mut self, item: &Value, outcome: &mut TurnOutcome, tx: &Sender<StreamEvent>) -> Option<Value> {
        match text_of(item, "type") {
            "agentMessage" if item["delivery"] == "async" && item["questions"].is_array() => return Some(item["questions"].clone()),
            "agentMessage" => {
                if !self.in_pieces.contains(text_of(item, "id")) {
                    self.write(text_of(item, "id"), text_of(item, "text"), outcome, tx).await;
                }
                self.phase = text_of(item, "phase").into();
            }
            // Comes inside of a message, which ends after it. It is the answer, whatever Codex says around it.
            "plan" => {
                if !self.in_pieces.contains(text_of(item, "id")) {
                    self.write(text_of(item, "id"), text_of(item, "text"), outcome, tx).await;
                }
                outcome.keep_reply();
            }
            "reasoning" => {
                let id = text_of(item, "id");
                if !self.thought.starts_with(id) {
                    let parts = ["summary", "content"].map(|key| crate::cli_status::texts(&item[key]).join("\n\n"));
                    let text = parts.into_iter().find(|text| !text.is_empty()).unwrap_or_default();
                    self.think(id.into(), &text, outcome, tx).await;
                }
            }
            "contextCompaction" => self.remark("Codex summarized the conversation to make room.", outcome, tx).await,
            _ => self.item(item, true, outcome, tx).await,
        }
        None
    }

    async fn item(&mut self, item: &Value, ended: bool, outcome: &mut TurnOutcome, tx: &Sender<StreamEvent>) {
        if self.phase == "final_answer" && !matches!(text_of(item, "type"), "userMessage" | "reasoning") {
            self.phase.clear();
            outcome.keep_reply();
        }
        if item["type"] == "subAgentActivity" {
            return self.helper(item, outcome, tx).await;
        }
        let steps = steps_of(item);
        if item["type"] == "fileChange" {
            let change = |step: &Step| (text_of(&step.arguments, "file_path").to_string(), text_of(&step.arguments, "patch").to_string());
            self.changes.insert(text_of(item, "id").into(), steps.iter().map(change).collect());
        }
        let declined = item["status"] == "declined";
        let failed =
            declined || item["status"] == "failed" || item["error"].is_object() || item["exitCode"].as_i64().is_some_and(|code| code != 0);
        for step in steps {
            outcome.step_started(&step.id, &step.name, step.kind, &step.arguments, tx).await;
            if ended {
                let output = if declined { "You did not allow this." } else { &step.output };
                outcome.tool_finished(&step.id, output, failed, tx).await;
            }
        }
    }

    /// A helper Codex started itself. It counts as one step from its start to its end.
    async fn helper(&mut self, item: &Value, outcome: &mut TurnOutcome, tx: &Sender<StreamEvent>) {
        let thread = text_of(item, "agentThreadId");
        let name = text_of(item, "agentPath").trim_start_matches("/root").trim_start_matches('/');
        match text_of(item, "kind") {
            "started" if !self.helpers.contains_key(thread) => {
                self.helpers.insert(thread.into(), text_of(item, "id").into());
                outcome.step_started(text_of(item, "id"), "subagent", "agent", &json!({ "name": name }), tx).await;
            }
            kind @ ("completed" | "interrupted") => {
                if let Some(step) = self.helpers.remove(thread) {
                    let output = if kind == "completed" { "Finished." } else { "Stopped before it was done." };
                    outcome.tool_finished(&step, output, kind == "interrupted", tx).await;
                }
            }
            _ => {}
        }
    }

    /// Codex counts for the whole session. The chat shows what this reply used.
    async fn count(&mut self, usage: &Value, outcome: &mut TurnOutcome, tx: &Sender<StreamEvent>) {
        let (total, last) = (&usage["total"], &usage["last"]);
        let before = self.used_before.get_or_insert_with(|| {
            let keys = ["inputTokens", "cachedInputTokens", "outputTokens", "reasoningOutputTokens"];
            keys.map(|key| (key.to_string(), json!(count_of(total, key) - count_of(last, key)))).into_iter().collect()
        });
        let used = |key: &str| (count_of(total, key) - count_of(before, key)).max(0);
        let counted =
            Tokens { read: used("inputTokens"), cached: used("cachedInputTokens"), cache_writes: 0, written: used("outputTokens") };
        outcome.set_tokens(normalize_token_usage(InputTokens::IncludeCached, counted));
        outcome.reasoning_tokens = used("reasoningOutputTokens");
        let size = ContextSize {
            tokens: count_of(last, "totalTokens"),
            cached: count_of(last, "cachedInputTokens"),
            window: count_of(usage, "modelContextWindow"),
            ..Default::default()
        };
        outcome.note_context(size, tx).await;
    }
}

fn steps_of(item: &Value) -> Vec<Step> {
    let id = text_of(item, "id");
    let step = |name: &str, kind: &'static str, arguments: Value, output: String| {
        vec![Step { id: id.into(), name: name.into(), kind, arguments, output }]
    };
    match text_of(item, "type") {
        "commandExecution" => {
            let command = plain_command(text_of(item, "command"));
            step("run_command", "command", json!({ "command": command }), text_of(item, "aggregatedOutput").into())
        }
        "fileChange" => {
            let changes = item["changes"].as_array().into_iter().flatten().enumerate();
            changes
                .map(|(n, change)| {
                    let (diff, path) = (text_of(change, "diff"), text_of(change, "path"));
                    let signed = |sign: &str| diff.lines().map(|line| format!("{sign}{line}\n")).collect::<String>();
                    let (patch, output) = match (text_of(&change["kind"], "type"), change["kind"]["move_path"].as_str()) {
                        ("add", _) => (signed("+"), "Added".into()),
                        ("delete", _) => (signed("-"), "Deleted".into()),
                        (_, Some(to)) => (diff.into(), format!("Moved to {to}")),
                        _ => (diff.into(), "Changed".into()),
                    };
                    let id = if n == 0 { id.into() } else { format!("{id}:{n}") };
                    Step { id, name: "edit_file".into(), kind: "edit", arguments: json!({ "file_path": path, "patch": patch }), output }
                })
                .collect()
        }
        "mcpToolCall" => {
            let output = item.pointer("/error/message").and_then(Value::as_str).map_or_else(|| mcp_text(&item["result"]), String::from);
            step(&format!("mcp__{}__{}", text_of(item, "server"), text_of(item, "tool")), "mcp", item["arguments"].clone(), output)
        }
        "webSearch" => match item["action"]["url"].as_str() {
            Some(url) => step("web_fetch", "web", json!({ "url": url }), String::new()),
            None => step("web_search", "web", json!({ "query": text_of(item, "query") }), String::new()),
        },
        "imageView" => step("view_image", "read", json!({ "path": text_of(item, "path") }), String::new()),
        "imageGeneration" => {
            step("image_generator", "image", json!({ "prompt": text_of(item, "revisedPrompt") }), text_of(item, "savedPath").into())
        }
        "collabAgentToolCall" => {
            let name = match text_of(item, "tool") {
                "spawnAgent" => "spawn_subagent",
                "wait" => "wait_subagents",
                "closeAgent" | "interruptAgent" => "cancel_subagent",
                "listAgents" => "list_subagents",
                _ => "message_subagent",
            };
            step(name, "agent", json!({ "prompt": text_of(item, "prompt") }), String::new())
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_chat_says_when_codex_has_none_of_nb_codes_tools() {
        let (tx, _rx) = tokio::sync::mpsc::channel(8);
        let said = async |name: &str, status: &str, error: Value| {
            let mut outcome = TurnOutcome::default();
            let told = json!({ "threadId": "s", "name": name, "status": status, "error": error });
            CodexEvents::default().read("mcpServer/startupStatus/updated", &told, &mut outcome, &tx).await;
            outcome.reasoning_text
        };
        assert!(said("nb_code", "failed", json!("No such file")).await.contains("without NB Code's tools in this reply"));
        assert!(said("nb_code", "failed", json!("No such file")).await.contains("(No such file)"));
        assert!(said("nb_code", "cancelled", Value::Null).await.contains("(cancelled)"));
        for (name, status) in [("nb_code", "starting"), ("nb_code", "ready"), ("notes", "failed")] {
            assert_eq!(said(name, status, Value::Null).await, "", "{name} {status}");
        }
    }

    #[tokio::test]
    async fn what_codex_read_includes_what_was_cached() {
        let (tx, _rx) = tokio::sync::mpsc::channel(8);
        // The totals are of the whole session, and the turn began before `last`.
        let usage = json!({
            "total": { "inputTokens": 10_000, "cachedInputTokens": 8_500, "outputTokens": 400 },
            "last": { "inputTokens": 5_000, "cachedInputTokens": 4_000, "outputTokens": 200, "totalTokens": 5_200 }
        });
        let mut outcome = TurnOutcome::default();
        CodexEvents::default().count(&usage, &mut outcome, &tx).await;
        assert_eq!(outcome.tokens(), Tokens { read: 5_000, cached: 4_000, cache_writes: 0, written: 200 });
    }
}
