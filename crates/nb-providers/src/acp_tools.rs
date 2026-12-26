//! The steps an agent reports: what each one is called, what it works on, what it changed and what came back.
//!
//! An agent announces a step early and fills it in later. The app already shows commands and changes of
//! other agents, so what comes in here is put the way those say it.

use crate::acp::steps;
use crate::acp_terminals::Terminals;
use crate::types::{PlanStepEntry, StreamEvent, TurnOutcome};
use serde_json::{Map, Value, json};
use tokio::sync::mpsc::Sender;

/// How much of a change is shown. The files themselves have all of it.
const MAX_DIFF_LINES: usize = 400;
const CONTEXT_LINES: usize = 3;

struct Call {
    id: String,
    /// Everything said about it so far.
    said: Value,
    shown: Option<(String, Value)>,
    finished: bool,
}

#[derive(Default)]
pub(crate) struct ToolCalls(Vec<Call>);

impl ToolCalls {
    pub(crate) fn any_running(&self) -> bool {
        self.0.iter().any(|call| !call.finished)
    }

    /// Whether a step of the agent's own is at work. A workflow and its helpers go on without it.
    pub(crate) fn any_running_outside_workflows(&self) -> bool {
        self.0.iter().any(|call| {
            let title = call.said["title"].as_str().unwrap_or("");
            !call.finished && !title.starts_with("Workflow ") && !title.contains("/workflow-agent/")
        })
    }

    pub(crate) fn knows(&self, id: &str) -> bool {
        self.0.iter().any(|call| call.id == id)
    }

    /// Takes in what an update says about a step. A to-do list comes back as a plan instead of a step.
    pub(crate) async fn patch_or_plan(
        &mut self,
        update: &Value,
        terminals: &Terminals,
        outcome: &mut TurnOutcome,
        tx: &Sender<StreamEvent>,
    ) -> Option<Vec<PlanStepEntry>> {
        let plan = Some(steps(&update["rawInput"]["todos"])).filter(|plan| !plan.is_empty());
        self.patch(update, terminals, outcome, tx).await;
        plan
    }

    pub(crate) async fn patch(&mut self, update: &Value, terminals: &Terminals, outcome: &mut TurnOutcome, tx: &Sender<StreamEvent>) {
        let id = update["toolCallId"].as_str().unwrap_or("acp_tool");
        let at = self.0.iter().position(|call| call.id == id).unwrap_or_else(|| {
            self.0.push(Call { id: id.into(), said: json!({}), shown: None, finished: false });
            self.0.len() - 1
        });
        let call = &mut self.0[at];
        if call.finished {
            return;
        }
        for (key, value) in update.as_object().into_iter().flatten().filter(|(_, value)| !value.is_null()) {
            // A question about a step says less than the step did.
            let emptied = value.as_object().is_some_and(Map::is_empty) || value.as_array().is_some_and(Vec::is_empty);
            if !(emptied && call.said.get(key).is_some()) {
                call.said[key] = value.clone();
            }
        }
        let (name, arguments) = (name_of(&call.said), arguments_of(&call.said));
        if call.shown.as_ref().is_none_or(|(known, given)| *known != name || *given != arguments) {
            let kind = call.said["kind"].as_str().unwrap_or("").trim();
            outcome.step_started(id, &name, kind, &arguments, tx).await;
            call.shown = Some((name, arguments));
        }
        let status = call.said["status"].as_str().unwrap_or("").to_lowercase();
        let failed = matches!(status.as_str(), "failed" | "cancelled" | "error");
        // Output that arrives earlier is only part of it.
        if failed || status == "completed" {
            call.finished = true;
            outcome.tool_finished(id, &output_of(&call.said, terminals), failed, tx).await;
        }
    }

    /// The turn is over, so nothing runs any more, whether the agent said so or not.
    pub(crate) async fn finish_all(&mut self, outcome: &mut TurnOutcome, tx: &Sender<StreamEvent>) {
        for call in self.0.iter_mut().filter(|call| !call.finished) {
            call.finished = true;
            outcome.tool_finished(&call.id, "", false, tx).await;
        }
    }
}

fn name_of(call: &Value) -> String {
    let kind = call["kind"].as_str().unwrap_or("").trim();
    let title = call["title"].as_str().unwrap_or("tool").trim();
    if kind.is_empty() || kind == "other" || title.to_lowercase().starts_with(&kind.to_lowercase()) {
        title.to_string()
    } else {
        format!("{kind}: {title}")
    }
}

fn parts<'a>(call: &'a Value, kind: &'a str) -> impl Iterator<Item = &'a Value> {
    call["content"].as_array().into_iter().flatten().filter(move |part| part["type"] == kind)
}

/// The names under which the app looks for a path. This one sorts first, so it survives when saved
/// arguments are cut short.
const PATH: &str = "Path";

fn arguments_of(call: &Value) -> Value {
    let raw = &call["rawInput"];
    let first_path = || call["locations"][0]["path"].as_str().or_else(|| raw["filePath"].as_str());
    let patch: Vec<String> = parts(call, "diff").filter_map(patch_of).collect();
    if !patch.is_empty() {
        let path = parts(call, "diff").next().and_then(|diff| diff["path"].as_str()).or_else(first_path);
        return json!({ PATH: path, "patch": patch.join("\n") });
    }
    let mut arguments = match raw {
        Value::Null => json!({}),
        Value::Object(_) => raw.clone(),
        other => json!({ "input": other }),
    };
    if call["kind"] == "execute" {
        let known = ["command", "cmd", "CommandLine"].iter().any(|key| !arguments[*key].is_null());
        if !known && let Some(title) = call["title"].as_str() {
            arguments["command"] = json!(title.trim_matches('`'));
        }
    } else if !["path", "file_path", PATH, "filename"].iter().any(|key| arguments[*key].is_string())
        && let Some(path) = first_path()
    {
        arguments[PATH] = json!(path);
    }
    arguments
}

/// What changed between two versions of a file: the lines from the first difference to the last, with
/// a few around them. Agents send whole files, of which people want to see only this.
fn patch_of(diff: &Value) -> Option<String> {
    let new = diff["newText"].as_str()?;
    let old = diff["oldText"].as_str().unwrap_or("");
    let (old, new): (Vec<&str>, Vec<&str>) = (old.lines().collect(), new.lines().collect());
    let same = |a: &mut dyn Iterator<Item = (&&str, &&str)>| a.take_while(|(a, b)| a == b).count();
    let before = same(&mut old.iter().zip(&new));
    let after = same(&mut old[before..].iter().rev().zip(new[before..].iter().rev()));
    let (removed, added) = (&old[before..old.len() - after], &new[before..new.len() - after]);
    if removed.is_empty() && added.is_empty() {
        return None;
    }
    let lead = &old[before.saturating_sub(CONTEXT_LINES)..before];
    let tail = &old[old.len() - after..(old.len() - after + CONTEXT_LINES).min(old.len())];
    let start = before - lead.len() + 1;
    let size = |changed: &[&str]| lead.len() + changed.len() + tail.len();
    let lines = |mark: char, lines: &[&str]| lines.iter().map(|line| format!("{mark}{line}")).collect::<Vec<_>>();
    let mut patch = vec![format!("@@ -{start},{} +{start},{} @@", size(removed), size(added))];
    for (mark, group) in [(' ', lead), ('-', removed), ('+', added), (' ', tail)] {
        patch.extend(lines(mark, group));
    }
    if patch.len() > MAX_DIFF_LINES {
        let left = patch.len() - MAX_DIFF_LINES;
        patch.truncate(MAX_DIFF_LINES);
        patch.push(format!(" … {left} more lines"));
    }
    Some(patch.join("\n"))
}

fn output_of(call: &Value, terminals: &Terminals) -> String {
    let texts = parts(call, "content").filter_map(|part| part["content"]["text"].as_str());
    let printed = parts(call, "terminal").filter_map(|part| part["terminalId"].as_str()).map(|id| terminals.shown(id));
    // Some leave out the type, as earlier versions of the protocol did.
    let untyped =
        call["content"].as_array().into_iter().flatten().filter(|part| part["type"].is_null()).filter_map(|part| part["text"].as_str());
    let shown = texts
        .chain(untyped)
        .map(|text| unfenced(text).to_string())
        .chain(printed)
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    if !shown.is_empty() {
        return shown;
    }
    match &call["rawOutput"] {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        raw => ["output", "stdout", "text"].iter().find_map(|key| raw[*key].as_str()).map_or_else(|| raw.to_string(), String::from),
    }
}

/// Some agents wrap what a command printed in a code block, which is shown as one here anyway.
fn unfenced(text: &str) -> &str {
    let inside = text.trim().strip_prefix("```").and_then(|rest| rest.strip_suffix("```")).and_then(|rest| rest.split_once('\n'));
    inside.map_or(text, |(_, inside)| inside.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc;

    async fn play(updates: &[Value]) -> TurnOutcome {
        let (tx, _rx) = mpsc::channel(64);
        let (mut calls, mut outcome) = (ToolCalls::default(), TurnOutcome::default());
        for update in updates {
            if let Some(plan) = calls.patch_or_plan(update, &Terminals::held_to(None), &mut outcome, &tx).await {
                outcome.plan_changed(plan, &tx).await;
            }
        }
        outcome
    }

    fn arguments(outcome: &TurnOutcome, at: usize) -> Value {
        serde_json::from_str(outcome.tool_trace[at]["arguments"].as_str().unwrap()).unwrap()
    }

    #[tokio::test]
    async fn a_step_is_filled_in_as_the_agent_learns_what_it_does() {
        // What OpenCode 1.19.6 sends for a command and for an edit.
        let outcome = play(&[
            json!({ "sessionUpdate": "tool_call", "toolCallId": "c", "title": "bash", "kind": "execute", "status": "pending", "rawInput": { "cwd": "/p" } }),
            json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c", "status": "in_progress", "title": "echo hi; ls", "rawInput": { "command": "echo hi; ls", "cwd": "/p" } }),
            json!({ "toolCallId": "c", "title": "echo hi; ls", "status": "pending", "locations": [], "rawInput": {} }),
            json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c", "status": "completed", "content": [{ "type": "content", "content": { "type": "text", "text": "hi\n" } }], "rawOutput": { "output": "hi\n", "metadata": {} } }),
            json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c", "status": "failed", "title": "something else" }),
            json!({ "sessionUpdate": "tool_call", "toolCallId": "e", "title": "edit", "kind": "edit", "rawInput": {} }),
            json!({ "sessionUpdate": "tool_call_update", "toolCallId": "e", "status": "completed", "content": [
                { "type": "content", "content": { "type": "text", "text": "Edit applied successfully." } },
                { "type": "diff", "path": "/p/a.txt", "oldText": "one\ntwo\nthree", "newText": "one\n2\nthree" },
            ] }),
        ]).await;
        assert_eq!(outcome.tool_trace.len(), 2);
        assert_eq!(
            (outcome.tool_trace[0]["name"].as_str(), outcome.tool_trace[0]["status"].as_str()),
            (Some("execute: echo hi; ls"), Some("done"))
        );
        assert_eq!(
            (arguments(&outcome, 0)["command"].as_str(), outcome.tool_trace[0]["output"].as_str()),
            (Some("echo hi; ls"), Some("hi\n"))
        );
        assert_eq!(arguments(&outcome, 1), json!({ "Path": "/p/a.txt", "patch": "@@ -1,3 +1,3 @@\n one\n-two\n+2\n three" }));
    }

    #[tokio::test]
    async fn a_to_do_list_is_a_plan_and_a_step_without_details_still_says_something() {
        let outcome = play(&[
            json!({ "sessionUpdate": "tool_call", "toolCallId": "t", "title": "todowrite", "kind": "other", "rawInput": { "todos": [{ "content": "Look", "status": "in_progress" }] } }),
            json!({ "sessionUpdate": "tool_call", "toolCallId": "x", "title": "`npm test`", "kind": "execute" }),
            json!({ "sessionUpdate": "tool_call", "toolCallId": "r", "title": "Read file", "kind": "read", "locations": [{ "path": "/p/src/a.ts" }] }),
        ]).await;
        assert_eq!((outcome.plan[0].content.as_str(), outcome.plan[0].status.as_str()), ("Look", "in_progress"));
        assert_eq!(arguments(&outcome, 1)["command"], "npm test");
        assert_eq!(arguments(&outcome, 2)["Path"], "/p/src/a.ts");
    }

    #[test]
    fn a_change_in_a_large_file_shows_only_what_changed() {
        let old: Vec<String> = (1..=2000).map(|n| format!("line {n}")).collect();
        let mut new = old.clone();
        new[999] = "changed".into();
        new.insert(1000, "added".into());
        let patch = patch_of(&json!({ "oldText": old.join("\n"), "newText": new.join("\n") })).unwrap();
        assert_eq!(
            patch,
            "@@ -997,7 +997,8 @@\n line 997\n line 998\n line 999\n-line 1000\n+changed\n+added\n line 1001\n line 1002\n line 1003"
        );
        let created = patch_of(&json!({ "oldText": null, "newText": "a\nb\n" })).unwrap();
        assert_eq!(created, "@@ -1,0 +1,2 @@\n+a\n+b");
        assert_eq!(patch_of(&json!({ "oldText": "same", "newText": "same" })), None);
        let rewritten = patch_of(&json!({ "oldText": "", "newText": old.join("\n") })).unwrap();
        assert!(rewritten.ends_with(" … 1601 more lines"), "{}", &rewritten[rewritten.len() - 60..]);
    }

    #[test]
    fn output_is_taken_from_wherever_the_agent_puts_it() {
        let nothing = Terminals::held_to(None);
        let output = |call: Value| output_of(&call, &nothing);
        assert_eq!(
            output(
                json!({ "content": [{ "type": "content", "content": { "type": "text", "text": "```sh\nhi\n```" } }], "rawOutput": "raw" })
            ),
            "hi"
        );
        assert_eq!(output(json!({ "content": [{ "type": "diff" }], "rawOutput": { "stdout": "out" } })), "out");
        assert_eq!(output(json!({ "rawOutput": { "ok": true } })), r#"{"ok":true}"#);
        assert_eq!(output(json!({ "content": [{ "text": "older" }] })), "older");
        assert_eq!(output(json!({})), "");
    }
}
