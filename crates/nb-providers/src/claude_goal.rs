//! Claude Code's own `/goal`: after each reply it checks whether the goal is met, and goes on until it is.
//! NB Code only counts along and ends it at the limit.

use crate::cli_bridges::{claude_message, log_tail, text_of};
use crate::types::*;
use anyhow::Result;
use nb_core::goals::GoalCheck;
use serde_json::{Value, json};
use std::path::Path;

/// What to do with a line Claude Code printed.
#[derive(Debug, PartialEq)]
pub(crate) enum Step {
    Read,
    Skip,
    /// The goal can't run here, so the agent gets the message without it.
    SendMessage,
    End,
}

#[derive(Default)]
pub(crate) struct ClaudeGoal {
    run: Option<GoalRun>,
    /// Messages sent for their effect only. Each still ends with a result of its own.
    quiet: usize,
    /// No reply to `/goal` yet.
    unanswered: bool,
    /// What the latest check missed, until Claude goes on with it.
    missing: Option<String>,
    ended: bool,
}

impl ClaudeGoal {
    /// The lines that start the turn. A goal takes the place of the message, so what else there is to say goes ahead
    /// of it without asking for a reply.
    pub(crate) async fn open(
        &mut self,
        home: &Path,
        req: &ModelRequest,
        resumed: Option<&str>,
        preface: String,
        message: String,
        only_sent: bool,
    ) -> Result<Vec<String>> {
        let Some(run) = &req.goal else {
            let mut lines = vec![claude_message(preface, message, only_sent).await?];
            // Stopped halfway, a goal stays in the session and would take over this message too.
            if resumed.and_then(|id| noted(home, id)).is_some_and(|goal| matches!(goal, Noted::Working(_))) {
                lines.insert(0, command("/goal clear"));
                self.quiet = 1;
            }
            return Ok(lines);
        };
        self.run = Some(run.clone());
        self.unanswered = true;
        let ahead = match (preface.is_empty(), run.only_goal) {
            (true, true) => None,
            (false, true) => Some((String::new(), preface)),
            (_, false) => Some((preface, message)),
        };
        let mut lines = Vec::new();
        if let Some((preface, message)) = ahead {
            let mut line: Value = serde_json::from_str(&claude_message(preface, message, only_sent).await?)?;
            line["shouldQuery"] = json!(false);
            lines.push(format!("{line}\n"));
            self.quiet = 1;
        }
        lines.push(command(&format!("/goal {}", run.text)));
        Ok(lines)
    }

    pub(crate) fn step(&mut self, event: &Value) -> Step {
        let kind = text_of(event, "type");
        if self.quiet > 0 && (kind == "result" || kind == "assistant" || event["isReplay"] == true) {
            if kind == "result" {
                self.quiet -= 1;
            }
            return Step::Skip;
        }
        if event["goal_not_met"] == true {
            let said = event.pointer("/message/content/0/text").and_then(Value::as_str).unwrap_or("");
            self.missing = Some(reason(said, self.run.as_ref().map_or("", |run| &run.text)));
            // A goal this thread doesn't have any more.
            return if self.run.is_none() { Step::End } else { Step::Skip };
        }
        let Some(run) = &self.run else { return Step::Read };
        match kind {
            // "Goal set: …", or why it can't be.
            "assistant" if self.unanswered && event.pointer("/message/model").is_some_and(|model| model == "<synthetic>") => {
                if text_of(event, "error").is_empty() { Step::Skip } else { Step::Read }
            }
            "assistant" | "stream_event" => {
                self.unanswered = false;
                if let Some(reason) = &self.missing {
                    if !(run.go_on)(reason) {
                        self.ended = true;
                        return Step::End;
                    }
                    self.missing = None;
                }
                Step::Read
            }
            "result" if self.unanswered && event["is_error"] != true => {
                self.run = None;
                Step::SendMessage
            }
            _ => Step::Read,
        }
    }

    /// How the goal stands at the end of the turn. `None` when Claude Code didn't check it.
    pub(crate) fn outcome(self, home: &Path, session_id: Option<&str>) -> Option<GoalCheck> {
        self.run?;
        if self.ended {
            return self.missing.map(GoalCheck::NotMet);
        }
        match noted(home, session_id?)? {
            Noted::Working(reason) => Some(GoalCheck::NotMet(self.missing.or(reason)?)),
            Noted::Checked(check) => Some(check),
            Noted::Cleared => None,
        }
    }
}

fn command(text: &str) -> String {
    format!("{}\n", json!({ "type": "user", "message": { "role": "user", "content": text } }))
}

/// "Stop hook feedback:\n[all tests pass]: 2 tests fail"
fn reason(said: &str, goal: &str) -> String {
    let after = said.split_once(&format!("[{goal}]: ")).or_else(|| said.split_once("]: "));
    after.map_or(said, |(_, reason)| reason).trim().to_string()
}

#[derive(Debug, PartialEq)]
enum Noted {
    Working(Option<String>),
    Checked(GoalCheck),
    Cleared,
}

/// What Claude Code last noted about a goal in its session log. What it prints is the same for a goal that was met
/// and for one it gave up on.
fn noted(home: &Path, session_id: &str) -> Option<Noted> {
    let name = format!("{session_id}.jsonl");
    let log = std::fs::read_dir(home.join("projects")).ok()?.flatten().map(|folder| folder.path().join(&name)).find(|log| log.is_file())?;
    log_tail(&log)?.lines().rev().filter(|line| line.contains("\"goal_status\"")).find_map(|line| {
        let entry = serde_json::from_str::<Value>(line).ok()?;
        let goal = entry.get("attachment").filter(|note| note["type"] == "goal_status")?;
        let (reason, sentinel) = (goal["reason"].as_str().map(String::from), goal["sentinel"] == true);
        Some(match (goal["met"] == true, goal["failed"] == true) {
            (true, _) if sentinel => Noted::Cleared,
            (true, _) => Noted::Checked(GoalCheck::Met(reason.unwrap_or_default())),
            (_, true) => Noted::Checked(GoalCheck::Impossible(reason.unwrap_or_default())),
            _ => Noted::Working(reason),
        })
    })
}

#[cfg(test)]
// Most of these run a shell script in place of the real tool.
#[cfg_attr(not(unix), allow(unused_imports, dead_code))]
mod tests {
    use super::*;
    use crate::cli_bridges::tests::{Fake, request, said, text_sent};
    use nb_core::ProviderDriverKind::ClaudeCli;
    use std::sync::{Arc, Mutex};

    /// Prints what Claude Code 2.1.354 prints for a goal: `checks` says what each check finds.
    fn claude(checks: &str) -> String {
        format!(
            r#"log() {{ mkdir -p config/projects/p; echo "{{\"type\":\"attachment\",\"attachment\":{{\"type\":\"goal_status\",$1}}}}" >> config/projects/p/s1.jsonl; }}
say() {{ echo "{{\"type\":\"assistant\",\"message\":{{\"model\":\"$1\",\"content\":[{{\"type\":\"text\",\"text\":\"$2\"}}]}},\"parent_tool_use_id\":null}}"; }}
while read -r line; do
    echo "$line" >> heard
    echo '{{"type":"system","subtype":"init","session_id":"s1","model":"m"}}'
    case "$line" in
    *'"shouldQuery":false'*) echo '{{"type":"user","isReplay":true}}'; echo '{{"type":"result","is_error":false,"result":""}}'; continue;;
    *'/goal clear'*) say '<synthetic>' 'Goal cleared'; log '"met":true,"sentinel":true'; echo '{{"type":"result","is_error":false,"result":"Goal cleared"}}'; continue;;
    *'/goal '*) {checks}
    *) say m 'just a reply';;
    esac
    echo '{{"type":"result","is_error":false,"result":"","usage":{{"output_tokens":3}}}}'
done"#
        )
    }

    const SET: &str = r#"say '<synthetic>' 'Goal set'; echo '{"type":"user","isReplay":true}'; log '"met":false,"sentinel":true'
missed() { log "\"met\":false,\"reason\":\"$1\""; echo "{\"type\":\"user\",\"isSynthetic\":true,\"goal_not_met\":true,\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"Stop hook feedback:\\n[all tests pass]: $1\"}]}}"; }
"#;

    struct Goal {
        fake: Fake,
        checked: Arc<Mutex<Vec<String>>>,
    }

    impl Goal {
        fn new(checks: &str) -> Self {
            let mut fake = Fake::new(ClaudeCli, &claude(checks));
            fake.provider.home_path = Some(fake.dir.join("config").display().to_string());
            Self { fake, checked: Arc::default() }
        }

        /// A turn for the goal that may go on after `most` checks.
        async fn run(&self, message: &str, only_goal: bool, most: usize) -> (TurnOutcome, String) {
            let checked = self.checked.clone();
            let go_on = Arc::new(move |reason: &str| {
                checked.lock().unwrap().push(reason.to_string());
                checked.lock().unwrap().len() <= most
            });
            let goal = Some(GoalRun { text: "all tests pass".into(), only_goal, go_on });
            self.send(ModelRequest { goal, ..request(message) }).await
        }

        async fn send(&self, req: ModelRequest) -> (TurnOutcome, String) {
            let (result, events) = self.fake.run(req, None).await;
            (result.unwrap(), text_sent(&events))
        }

        fn heard(&self) -> Vec<String> {
            self.fake.saw("heard").lines().map(String::from).collect()
        }
    }

    #[tokio::test]
    async fn claude_works_on_until_its_own_check_is_met() {
        let goal = Goal::new(&format!(
            "{SET} say m one; missed '2 fail'; say m two; missed '1 fails'; say m three; log '\"met\":true,\"reason\":\"all pass\"';;"
        ));
        let (outcome, text) = goal.run("Work towards the goal", true, 9).await;
        assert_eq!(outcome.goal, Some(GoalCheck::Met("all pass".into())));
        assert_eq!(*goal.checked.lock().unwrap(), ["2 fail", "1 fails"]);
        assert!(!text.contains("Goal set") && text.contains("one"), "{text}");
        assert_eq!(goal.heard().len(), 1, "nothing to say ahead of the goal");
        assert!(goal.heard()[0].contains(r#""/goal all tests pass""#));
    }

    #[tokio::test]
    async fn a_goal_ends_at_the_limit_even_when_claude_would_go_on() {
        let goal = Goal::new(&format!("{SET} say m one; missed '2 fail'; say m two; missed '1 fails'; say m three; sleep 30;;"));
        let started = std::time::Instant::now();
        let (outcome, _) = goal.run("", true, 1).await;
        assert_eq!(outcome.goal, Some(GoalCheck::NotMet("1 fails".into())));
        assert!(started.elapsed().as_secs() < 20, "it was not left to finish");
    }

    #[tokio::test]
    async fn giving_up_and_running_out_are_told_apart_from_success() {
        let lost = Goal::new(&format!("{SET} say m one; log '\"met\":false,\"failed\":true,\"reason\":\"no server\"';;"));
        assert_eq!(lost.run("", true, 9).await.0.goal, Some(GoalCheck::Impossible("no server".into())));
        // It stops by itself after a number of checks. The last of them still has to be counted.
        let tired = Goal::new(&format!("{SET} say m one; missed 'not yet';;"));
        assert_eq!(tired.run("", true, 9).await.0.goal, Some(GoalCheck::NotMet("not yet".into())));
        assert!(tired.checked.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn the_persons_words_go_ahead_of_the_goal() {
        let goal = Goal::new(&format!("{SET} say m one; log '\"met\":true,\"reason\":\"ok\"';;"));
        let mut req = request("Leave the API alone");
        req.system_prompt = "Be brief.".into();
        req.messages.insert(0, said("user", "Earlier words"));
        req.goal = Some(GoalRun { text: "all tests pass".into(), only_goal: false, go_on: Arc::new(|_| true) });
        let (outcome, text) = goal.send(req).await;
        assert_eq!((outcome.goal, text.as_str()), (Some(GoalCheck::Met("ok".into())), "one"));
        let heard = goal.heard();
        assert_eq!(heard.len(), 2);
        assert!(heard[0].contains("Leave the API alone") && heard[0].contains("Earlier words") && heard[0].contains("Be brief."));
    }

    #[tokio::test]
    async fn without_goals_claude_gets_the_message_and_the_check_is_ours() {
        let goal = Goal::new("say '<synthetic>' \"/goal can't run while hooks are restricted\";;");
        let (outcome, text) = goal.run("Work until all tests pass", true, 9).await;
        assert_eq!((outcome.goal, text.as_str()), (None, "just a reply"));
        assert!(goal.heard()[1].contains("Work until all tests pass"));
    }

    #[tokio::test]
    async fn a_goal_left_in_the_session_does_not_take_over_the_next_message() {
        let goal = Goal::new(&format!("{SET} say m one; missed 'not yet';;"));
        goal.run("", true, 9).await;
        let resumed = |message| ModelRequest { resume_session_id: Some("s1".into()), ..request(message) };
        let (outcome, text) = goal.send(resumed("Thanks")).await;
        assert_eq!((outcome.goal, text.as_str()), (None, "just a reply"));
        assert!(goal.heard()[1].contains("/goal clear") && goal.heard()[2].contains("Thanks"));
        goal.send(resumed("Bye")).await;
        assert_eq!(goal.heard().len(), 4, "cleared once is enough");
    }

    #[test]
    fn the_reason_is_what_follows_the_goal() {
        assert_eq!(reason("Stop hook feedback:\n[fix [a]: b]: c fails", "fix [a]: b"), "c fails");
        assert_eq!(reason("Stop hook feedback:\n[old]: c fails", "new"), "c fails");
        assert_eq!(reason("c fails", ""), "c fails");
    }
}
