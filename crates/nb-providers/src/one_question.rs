//! A single question to Grok or Muse Code: a review, a name, a summary. It can hold text from people nobody knows.
//!
//! In a chat both offer their model all their tools, whatever they are told when they start. Run for one answer they can be
//! started without any. The run also ends as soon as one of them does something that isn't words, whatever a newer version calls it.

use crate::cli_bridges::{caller, combined_prompt, failure};
use crate::cli_process::{CliProcess, command_for};
use crate::{ModelRequest, StreamEvent, TurnOutcome};
use anyhow::{Context, Result};
use nb_core::agents::DEFAULT_MODEL;
use nb_core::prices::Tokens;
use nb_core::usage_log::{InputTokens, normalize_token_usage};
use nb_core::{ProviderDriverKind, ProviderInstanceConfig};
use serde_json::Value;
use std::path::PathBuf;
use std::time::Instant;
use tokio::sync::mpsc;

/// Where questions lie while they are asked, in NB Code's own folder.
pub const OPEN_QUESTIONS: &str = "cache/questions";

/// How the end of a question is told that an agent wanted to do more than answer.
pub(crate) const WANTED_A_TOOL: &str = "it wanted to use a tool, and this question comes without any.";

/// Grok leaves a tool out only if the list of those it may have names another one. So one is named, and that is taken away too.
/// `--verbatim` because it would cut a long question short and have its model read the rest from a file.
const GROK: &str = "--verbatim --no-subagents --disable-web-search --no-memory --permission-mode dontAsk --max-turns 1 --tools todo_write \
     --disallowed-tools todo_write,search_tool,use_tool --output-format streaming-json";

/// The project isn't trusted here, so Muse starts none of the servers its owner connected.
const MUSE: &str = "exec --json --preset empty --disable-web-tools --disable-shell --disable-write --disable-request-user-input \
     --disable-reminders --no-foreign-personal-context --no-session-log --approval-mode untrusted --max-model-steps 1";

/// An empty folder to ask from. Muse reads a question only from a file, and Grok a long one.
struct Desk(PathBuf);

impl Desk {
    fn with(question: &str) -> Result<Self> {
        let desk = Self(nb_core::nb_home_dir().join(OPEN_QUESTIONS).join(nb_core::new_id("ask")));
        std::fs::create_dir_all(desk.0.join("empty"))?;
        std::fs::write(desk.question(), question)?;
        Ok(desk)
    }

    fn question(&self) -> PathBuf {
        self.0.join("question.txt")
    }
}

impl Drop for Desk {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(crate) async fn ask(provider: &ProviderInstanceConfig, req: &ModelRequest, tx: &mpsc::Sender<StreamEvent>) -> Result<TurnOutcome> {
    let started = Instant::now();
    let about = provider.driver.cli().context("this provider is not a command-line tool")?;
    let node = Some(about.command.to_string());
    let meta = StreamEvent::Meta { provider_id: provider.id.clone(), model: req.model.clone(), node: node.clone(), endpoint: None };
    let _ = tx.send(meta).await;
    let desk = Desk::with(&combined_prompt(req, false))?;
    let mut cmd = command_for(&provider.find_program().map_err(anyhow::Error::msg)?);
    let is_grok = provider.driver == ProviderDriverKind::GrokAcp;
    cmd.args(if is_grok { GROK } else { MUSE }.split_whitespace()).arg("--prompt-file").arg(desk.question());
    let model = req.model.trim();
    if !model.is_empty() && model != DEFAULT_MODEL {
        cmd.args(["--model", model]);
    }
    if !req.effort.trim().is_empty() {
        let effort = req.effort.trim().to_lowercase();
        // Not every model has the levels above.
        cmd.args(["--reasoning-effort", if matches!(effort.as_str(), "low" | "medium") { &effort } else { "high" }]);
    }
    cmd.envs(caller(None, req.mode)).current_dir(desk.0.join("empty"));

    let mut cli = CliProcess::start(&mut cmd)?;
    cli.end_input();
    let mut answer = Answer { outcome: TurnOutcome { node, ..Default::default() }, finished: false, failure: None };
    while let Some(event) = cli.next().await? {
        if is_grok {
            answer.hear_grok(&event, tx).await
        } else {
            answer.hear_muse(&event, tx).await
        }
        if answer.failure.is_some() {
            break;
        }
    }
    if answer.failure.is_none() && !answer.finished {
        let (_, notes) = cli.finish().await;
        answer.failure = Some(notes);
    }
    if let Some(detail) = answer.failure {
        return Err(failure(&about, "one_question_failed", &detail, false, true, tx).await);
    }
    answer.outcome.done("stop", started, tx).await;
    Ok(answer.outcome)
}

struct Answer {
    outcome: TurnOutcome,
    finished: bool,
    failure: Option<String>,
}

impl Answer {
    async fn hear_grok(&mut self, event: &Value, tx: &mpsc::Sender<StreamEvent>) {
        let text = event["data"].as_str().unwrap_or("");
        match event["type"].as_str().unwrap_or("") {
            "text" => self.outcome.say(text, tx).await,
            "thought" => self.outcome.think(text, tx).await,
            "end" => {
                let count = |key: &str| event["usage"][key].as_i64().unwrap_or(0);
                self.count(
                    InputTokens::LeaveOutCached,
                    Tokens {
                        read: count("input_tokens"),
                        cached: count("cache_read_input_tokens"),
                        cache_writes: count("cache_creation_input_tokens"),
                        written: count("output_tokens"),
                    },
                );
                match event["stopReason"].as_str() {
                    Some("end_turn") => self.finished = true,
                    why => self.failure = Some(format!("It stopped early: {}", why.unwrap_or("it did not say why"))),
                }
            }
            "error" => self.failure = Some(event["message"].as_str().unwrap_or("").to_string()),
            // Said before the model is asked.
            "available_commands" if event["tools"].as_array().is_some_and(Vec::is_empty) => {}
            "usage" => {}
            kind if kind.starts_with("auto_compact_") => {}
            _ => self.failure = Some(WANTED_A_TOOL.into()),
        }
    }

    async fn hear_muse(&mut self, event: &Value, tx: &mpsc::Sender<StreamEvent>) {
        let payload = &event["payload"];
        let text = payload["text"].as_str().unwrap_or("");
        match event["payload_type"].as_str().unwrap_or("") {
            "run.output.delta" => self.outcome.say(text, tx).await,
            // All it does is a task of some kind, and asking its model is one.
            "task.lifecycle.proposed" if !payload["event"]["task_kind"].as_str().unwrap_or("").starts_with("model.") => {
                self.failure = Some(WANTED_A_TOOL.into());
            }
            kind if kind.starts_with("tool.") => self.failure = Some(WANTED_A_TOOL.into()),
            "run.usage" => {
                for model in payload["models"].as_array().into_iter().flatten() {
                    let count = |key: &str| model[key].as_i64().unwrap_or(0);
                    let counted = Tokens {
                        read: count("input_tokens"),
                        cached: count("cached_tokens"),
                        cache_writes: 0,
                        written: count("output_tokens"),
                    };
                    self.count(InputTokens::IncludeCached, counted);
                }
            }
            "run.terminal.completed" => {
                self.outcome.answered(text, tx).await;
                self.finished = true;
            }
            kind if kind.starts_with("run.terminal.") => {
                self.failure = Some(payload["reason"].as_str().unwrap_or("It did not finish.").to_string());
            }
            _ => {}
        }
    }

    fn count(&mut self, input: InputTokens, counted: Tokens) {
        self.outcome.set_tokens(normalize_token_usage(input, counted));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli_bridges::tests::{Fake, request};
    use nb_core::ProviderDriverKind::{AntigravityAcp, CursorCli, GrokAcp, MuseCli};
    use nb_core::TurnMode;

    const GROK_OPENS: &str = r#"echo '{"type":"available_commands","tools":[],"commands":["goal"]}'"#;
    const GROK_ENDS: &str =
        r#"echo '{"type":"end","stopReason":"end_turn","usage":{"input_tokens":5,"cache_read_input_tokens":90,"output_tokens":7}}'"#;

    fn muse(kind: &str, payload: &str) -> String {
        format!("echo '{{\"payload_type\":\"{kind}\",\"payload\":{payload}}}'")
    }

    /// The question as the program found it, then `script`.
    fn agent(driver: ProviderDriverKind, script: &str) -> Fake {
        Fake::new(
            driver,
            &format!("for a; do [ \"$b\" = --prompt-file ] && cat \"$a\" > asked; b=$a; done; ls -A \"$OLDPWD\" > beside\n{script}"),
        )
    }

    fn question() -> ModelRequest {
        ModelRequest { mode: TurnMode::Ask, effort: "low".into(), model: "big-one".into(), ..request("Review this") }
    }

    #[tokio::test]
    async fn grok_and_muse_answer_a_single_question_without_tools() {
        let words = r#"echo '{"type":"thought","data":"Hm."}'; echo '{"type":"text","data":"All "}'; echo '{"type":"text","data":"good."}'; echo '{"type":"usage"}'"#;
        let grok = agent(GrokAcp, &format!("{GROK_OPENS}\n{words}\n{GROK_ENDS}"));
        let muse = agent(
            MuseCli,
            &[
                muse("task.lifecycle.proposed", r#"{"event":{"task_kind":"model.meta.response"}}"#),
                muse("run.output.delta", r#"{"text":"All good."}"#),
                muse("run.usage", r#"{"models":[{"input_tokens":95,"cached_tokens":90,"output_tokens":7}]}"#),
                muse("run.terminal.completed", r#"{"text":"All good."}"#),
            ]
            .join("\n"),
        );
        for (fake, closed) in [(grok, "--tools todo_write --disallowed-tools todo_write,search_tool,use_tool"), (muse, "--preset empty")] {
            let outcome = fake.run(question(), None).await.0.unwrap();
            assert_eq!(outcome.assistant_text, "All good.");
            assert_eq!((outcome.prompt_tokens, outcome.cached_tokens, outcome.completion_tokens), (95, 90, 7));
            let read = |name: &str| std::fs::read_to_string(fake.dir.join(name)).unwrap();
            let args = read("args").replace('\n', " ");
            assert!(args.contains(closed) && args.contains("--model big-one --reasoning-effort low"), "{args}");
            assert!(read("asked").contains("Review this"));
            assert_eq!(read("beside"), "", "it starts in an empty folder");
            let place = args.split(' ').find(|arg| arg.ends_with("question.txt")).unwrap();
            assert!(!std::path::Path::new(place).exists(), "the question stays nowhere");
        }
    }

    #[tokio::test]
    async fn a_single_question_ends_when_grok_or_muse_does_more_than_answer() {
        let goes_on = "sleep 30; touch went-on";
        let grok = |event: &str| agent(GrokAcp, &format!("{GROK_OPENS}\necho '{event}'\n{goes_on}"));
        let muse = |kind: &str, payload: &str| agent(MuseCli, &format!("{}\n{goes_on}", muse(kind, payload)));
        for fake in [
            grok(r#"{"type":"available_commands","tools":["read_file"]}"#),
            grok(r#"{"type":"tool_call","toolName":"run_terminal_command"}"#),
            grok(r#"{"type":"something_new"}"#),
            muse("task.lifecycle.proposed", r#"{"event":{"task_kind":"tool.bash"}}"#),
            muse("task.lifecycle.proposed", r#"{"event":{"task_kind":"something.new"}}"#),
            muse("tool.result", r#"{"text":"x"}"#),
        ] {
            let ended = tokio::time::timeout(std::time::Duration::from_secs(20), fake.run(question(), None)).await;
            let said = ended.expect("it ends at once").0.unwrap_err().to_string();
            assert!(said.contains(WANTED_A_TOOL), "{said}");
        }
    }

    /// An agent that speaks ACP and does `step` before it answers.
    fn acp(step: &str) -> String {
        format!(
            r#"while read -r line; do
    id=${{line#*\"id\":}}; id=${{id%%[,\}}]*}}
    case "$line" in
    *'"initialize"'*) echo '{{"jsonrpc":"2.0","id":'$id',"result":{{"protocolVersion":1,"agentCapabilities":{{}}}}}}';;
    *'"session/new"'*) echo '{{"jsonrpc":"2.0","id":'$id',"result":{{"sessionId":"s1"}}}}';;
    *'"session/prompt"'*)
        {step}
        echo '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"s1","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"All good."}}}}}}}}'
        echo '{{"jsonrpc":"2.0","id":'$id',"result":{{"stopReason":"end_turn"}}}}';;
    *) echo '{{"jsonrpc":"2.0","id":'$id',"result":{{}}}}';;
    esac
done"#
        )
    }

    /// Starts `fake` as an agent the person added.
    fn as_added(fake: &mut Fake) {
        let added = nb_core::agents::AddedAgent {
            id: nb_core::new_id("added"),
            name: "Added".into(),
            program: fake.provider.binary_path.clone().unwrap(),
            ..Default::default()
        };
        nb_core::agents::edit_agents(|agents| agents.push(added.clone())).unwrap();
        fake.provider = added.provider();
    }

    #[tokio::test]
    async fn a_single_question_ends_when_another_agent_does_more_than_answer() {
        let update = |update: &str| {
            format!(r#"echo '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"s1","update":{update}}}}}'"#)
        };
        let request = |method: &str| format!(r#"echo '{{"jsonrpc":"2.0","id":90,"method":"{method}","params":{{"sessionId":"s1"}}}}'"#);
        let says = update(r#"{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"Hm."}}"#);
        let more = [
            update(r#"{"sessionUpdate":"tool_call","toolCallId":"t","title":"cat secret","kind":"execute"}"#),
            update(r#"{"sessionUpdate":"something_new"}"#),
            request("fs/read_text_file"),
            request("terminal/create"),
            request("session/request_permission"),
        ];
        let result = r#"echo '{"type":"result","is_error":false,"result":"All good."}'"#;
        let cursor = |event: &str| Fake::new(CursorCli, &format!("[ \"$1\" = models ] && exit\n{event}\n{result}"));
        let words = r#"echo '{"type":"system"}'; echo '{"type":"thinking","subtype":"delta","text":"Hm."}'"#;

        let mut answers = vec![Fake::new(AntigravityAcp, &acp(&says)), Fake::new(AntigravityAcp, &acp(&says)), cursor(words)];
        as_added(&mut answers[1]);
        for fake in answers {
            assert_eq!(fake.run(question(), None).await.0.unwrap().assistant_text, "All good.", "{:?}", fake.provider.driver);
        }

        let mut goes_on = vec![cursor(r#"echo '{"type":"tool_call","subtype":"started"}'"#), cursor(r#"echo '{"type":"something_new"}'"#)];
        for step in &more {
            let step = format!("{step}; sleep 30; touch went-on");
            goes_on.push(Fake::new(AntigravityAcp, &acp(&step)));
            let mut added = Fake::new(AntigravityAcp, &acp(&step));
            as_added(&mut added);
            goes_on.push(added);
        }
        for fake in goes_on {
            let ended = tokio::time::timeout(std::time::Duration::from_secs(20), fake.run(question(), None)).await;
            let said = ended.expect("it ends at once").0.unwrap_err().to_string();
            assert!(said.contains("wanted to use a tool, and this question comes without any."), "{:?}: {said}", fake.provider.driver);
        }
    }

    #[tokio::test]
    async fn a_question_that_fails_says_why() {
        let old = agent(GrokAcp, "echo \"error: unexpected argument '--verbatim' found\" >&2; exit 2");
        assert!(old.run(question(), None).await.0.unwrap_err().to_string().contains("unexpected argument"));
        let refused = agent(MuseCli, &muse("run.terminal.failed", r#"{"reason":"no such model"}"#));
        assert!(refused.run(question(), None).await.0.unwrap_err().to_string().contains("no such model"));
        let cut = agent(GrokAcp, r#"echo '{"type":"text","data":"Half"}'; echo '{"type":"end","stopReason":"max_tokens"}'"#);
        assert!(cut.run(question(), None).await.0.unwrap_err().to_string().contains("max_tokens"));
    }
}
