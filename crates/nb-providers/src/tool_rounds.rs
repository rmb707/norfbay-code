//! Runs the tool calls in a model's reply, for the providers that leave that to NB Code.

use crate::tools::{ToolContext, execute_tool};
use crate::types::*;
use serde_json::json;
use tokio::sync::mpsc::Sender;

/// Remembers earlier rounds of a turn, to notice a model that keeps repeating itself.
#[derive(Default)]
pub(crate) struct ToolRounds {
    recent: Vec<String>,
    failed_in_a_row: usize,
}

pub(crate) struct Round {
    pub(crate) results: Vec<ToolOutput>,
    /// What the model should read after the results.
    pub(crate) follow_up: Vec<String>,
    /// Why the turn ends here, if it does.
    pub(crate) ended: Option<&'static str>,
}

pub(crate) struct ToolOutput {
    pub(crate) call_id: String,
    pub(crate) output: String,
    pub(crate) is_error: bool,
}

impl ToolRounds {
    pub(crate) async fn run(
        &mut self,
        ctx: &ToolContext,
        calls: Vec<ToolCallSpec>,
        inbox: &Option<SteeringInbox>,
        outcome: &mut TurnOutcome,
        tx: &Sender<StreamEvent>,
    ) -> Round {
        let mut round = Round { results: Vec::new(), follow_up: Vec::new(), ended: None };
        if calls.iter().any(|call| asks_the_user(&call.name)) {
            outcome.keep_reply();
        } else {
            outcome.take_note(tx).await;
        }
        let mut repeated = 0;
        for call in calls {
            if round.ended.is_some() {
                let output = "Skipped: waiting for owner approval on preceding tool call.".to_string();
                let _ = tx
                    .send(StreamEvent::ToolResult {
                        call_id: call.id.clone(),
                        name: call.name,
                        output: output.clone(),
                        is_error: false,
                        call_digest: String::new(),
                        observation_digest: None,
                    })
                    .await;
                round.results.push(ToolOutput { call_id: call.id, output, is_error: false });
                continue;
            }
            let _ =
                tx.send(StreamEvent::ToolCall { id: call.id.clone(), name: call.name.clone(), arguments: call.arguments.clone() }).await;
            // Who listens can end the turn here, before the tool changes anything: at a spending limit, for example.
            tokio::task::yield_now().await;
            let done = execute_tool(ctx, &call).await;
            // Waiting for subagents means asking the same question again and again.
            if !matches!(call.name.as_str(), "list_subagents" | "wait_subagents") {
                let signature = format!("{}:{}", call.name, done.call_digest);
                repeated += usize::from(self.recent.iter().rev().take(6).any(|seen| *seen == signature));
                self.recent.push(signature);
            }
            // Nothing has gone wrong while it waits for an answer.
            let is_error = done.is_error && done.pending_approval.is_none();
            if let Some(approval) = done.pending_approval {
                round.ended = Some("awaiting_approval");
                let _ = tx.send(StreamEvent::ApprovalRequired { approval }).await;
            }
            outcome.spawned_lanes.extend(done.spawned_lane_id);
            outcome.tool_trace.push(json!({
                "call_id": call.id,
                "name": call.name,
                "arguments": call.arguments,
                "output": done.output,
                "is_error": is_error,
                "call_digest": done.call_digest,
                "observation_digest": done.observation_digest,
            }));
            let _ = tx
                .send(StreamEvent::ToolResult {
                    call_id: call.id.clone(),
                    name: call.name,
                    output: done.output.clone(),
                    is_error,
                    call_digest: done.call_digest,
                    observation_digest: done.observation_digest,
                })
                .await;
            round.results.push(ToolOutput { call_id: call.id, output: done.output, is_error });
        }
        let failed = round.results.iter().any(|result| result.is_error);
        self.failed_in_a_row = if failed { self.failed_in_a_row + 1 } else { 0 };
        if round.ended.is_some() {
            if outcome.assistant_text.trim().is_empty() {
                outcome.say("I stopped here because this needs your approval.", tx).await;
            }
            return round;
        }
        round.follow_up.extend(take_steering(inbox, outcome, tx).await);
        // Read each time, so switching the check off in Settings works during a turn.
        let guard = nb_core::load_user_settings().harness.doom_loop_guard;
        match evaluate_doom_loop(guard, self.failed_in_a_row, repeated) {
            DoomLoopAction::Halt => {
                outcome.say("\n\nStopped: the same tool call kept failing. Tell me what to try next, or turn this check off in Settings → Behavior.", tx).await;
                round.ended = Some("doom_loop_halted");
            }
            DoomLoopAction::StrategyBreak => round.follow_up.push(
                "[NB Harness Strategy-Break]: You repeated an identical or failing tool call. Stop repeating the same hypothesis — re-read the exact error, inspect surrounding call sites with `search_files` or `read_file`, or change approach.".into(),
            ),
            DoomLoopAction::None => {}
        }
        round
    }
}

/// Takes what the user typed while the model was working, worded for the model.
pub(crate) async fn take_steering(inbox: &Option<SteeringInbox>, outcome: &mut TurnOutcome, tx: &Sender<StreamEvent>) -> Option<String> {
    let steers = drain_steering_inbox(inbox);
    if steers.is_empty() {
        return None;
    }
    outcome.keep_reply();
    let _ = tx.send(StreamEvent::SteerApplied { messages: steers.len() }).await;
    Some(format_live_steer_injection(&steers))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DoomLoopAction {
    None,
    StrategyBreak,
    Halt,
}

fn evaluate_doom_loop(guard_enabled: bool, consecutive_errors: usize, repeated_sig_hits: usize) -> DoomLoopAction {
    if !guard_enabled {
        return DoomLoopAction::None;
    }
    if consecutive_errors >= 5 || repeated_sig_hits >= 3 {
        DoomLoopAction::Halt
    } else if consecutive_errors == 3 || repeated_sig_hits >= 1 {
        DoomLoopAction::StrategyBreak
    } else {
        DoomLoopAction::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doom_loop_guard_respects_settings_toggle() {
        assert_eq!(evaluate_doom_loop(true, 0, 0), DoomLoopAction::None);
        assert_eq!(evaluate_doom_loop(true, 3, 0), DoomLoopAction::StrategyBreak);
        assert_eq!(evaluate_doom_loop(true, 0, 1), DoomLoopAction::StrategyBreak);
        assert_eq!(evaluate_doom_loop(true, 5, 0), DoomLoopAction::Halt);
        assert_eq!(evaluate_doom_loop(true, 0, 3), DoomLoopAction::Halt);

        // When Settings -> Harness -> doom_loop_guard is off, never interrupt or halt
        assert_eq!(evaluate_doom_loop(false, 3, 0), DoomLoopAction::None);
        assert_eq!(evaluate_doom_loop(false, 0, 1), DoomLoopAction::None);
        assert_eq!(evaluate_doom_loop(false, 5, 3), DoomLoopAction::None);
    }
}
