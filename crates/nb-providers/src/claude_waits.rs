//! A chat that only waits for its helpers needs no Claude Code for that. NB Code ends the program, waits itself, and starts it
//! again with what came of it. Claude Code sends the same conversation then, so the model reads it from its cache as before.

use crate::claude_program::ask_nb_code;
use crate::cli_bridges::{caller, text_of};
use crate::mcp_shared::Sharing;
use crate::types::ModelRequest;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::time::Instant;

const TOOL: &str = "mcp__nb-code__nb_wait_subagents";
/// Helpers that are nearly done are not worth it.
const PATIENCE: Duration = Duration::from_millis(if cfg!(test) { 300 } else { 10_000 });
/// With many chats that wait, what their programs take is missing for those that work.
const PATIENCE_OF_MANY: Duration = Duration::from_millis(if cfg!(test) { 100 } else { 1_000 });
const MANY: usize = 8;
/// How many programs are open for nothing but waiting.
static WAITING: AtomicUsize = AtomicUsize::new(0);
/// The longest wait that NB Code's tool takes in one call.
const LONGEST: u64 = 600;

/// A call of the tool that waits.
pub(crate) struct Waits {
    pub id: String,
    input: Value,
    since: Instant,
}

/// Counted as one that waits until this is dropped.
struct Waiting(Instant);

impl Waiting {
    fn begins() -> Self {
        WAITING.fetch_add(1, Ordering::Relaxed);
        Self(Instant::now())
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        WAITING.fetch_sub(1, Ordering::Relaxed);
    }
}

/// What Claude is doing now, and how to wait in its place.
pub(crate) struct Watch {
    /// NB Code's own tools, and what shows them who asks.
    tools: (String, String),
    /// Its steps that have no result yet.
    steps: HashMap<String, Value>,
    waits: Option<Waiting>,
}

impl Watch {
    /// `None` for a chat whose program stays.
    pub(crate) fn of(ctx: Option<&crate::ToolContext>, req: &ModelRequest, account: &str) -> Option<Self> {
        #[cfg(test)]
        if let Some(url) = ctx.and_then(|ctx| tests::TOOLS_OF.lock().unwrap().get(ctx.thread_id.as_ref()?).cloned()) {
            return Some(Self::with(url, String::new()));
        }
        let is_wanted = req.goal.is_none() && nb_core::load_user_settings().harness.share_programs;
        let sharing = Sharing::of(ctx, &req.cwd, account, caller(ctx, req.mode)).filter(|_| is_wanted)?;
        Some(Self::with(sharing.own_tools(), sharing.ticket()))
    }

    fn with(url: String, ticket: String) -> Self {
        Self { tools: (url, ticket), steps: HashMap::new(), waits: None }
    }

    pub(crate) fn note(&mut self, event: &Value) {
        for block in event["message"]["content"].as_array().into_iter().flatten() {
            match text_of(block, "type") {
                "tool_use" => _ = self.steps.insert(text_of(block, "id").into(), block.clone()),
                "tool_result" => _ = self.steps.remove(text_of(block, "tool_use_id")),
                _ => continue,
            }
            let only_waits = self.steps.len() == 1 && self.steps.values().all(|step| step["name"] == TOOL);
            self.waits = only_waits.then(Waiting::begins);
        }
    }

    /// When its program can end, unless it does anything else by then.
    pub(crate) fn can_rest_at(&self) -> Option<Instant> {
        let patience = if WAITING.load(Ordering::Relaxed) > MANY { PATIENCE_OF_MANY } else { PATIENCE };
        self.waits.as_ref().map(|waits| waits.0 + patience)
    }

    /// The call that waits, which is NB Code's from now on.
    pub(crate) fn take_over(&mut self) -> Option<Waits> {
        let (since, (id, step)) = (self.waits.take()?.0, self.steps.drain().next()?);
        Some(Waits { id, input: step["input"].clone(), since })
    }

    /// Waits in Claude's place. Returns what it would have been told, or nothing when a message came first.
    pub(crate) async fn wait(&self, waits: &Waits, message: impl Future<Output = ()>) -> Option<String> {
        tokio::select! {
            said = self.ask(waits.input.clone(), waits.since) => Some(said),
            () = message => None,
        }
    }

    async fn ask(&self, mut input: Value, since: Instant) -> String {
        let wanted = input["timeout_secs"].as_u64();
        loop {
            // Each time the model hears that they still work, it reads the whole conversation again. It gets that only when it asked for a limit.
            let left = wanted.map_or(LONGEST, |wanted| wanted.saturating_sub(since.elapsed().as_secs()).clamp(1, LONGEST));
            input["timeout_secs"] = json!(left);
            let params = json!({ "name": "nb_wait_subagents", "arguments": input });
            let call = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": params });
            let reply = match ask_nb_code(&self.tools.0, &self.tools.1, &call).await {
                Ok(reply) => reply,
                Err(error) => return format!("NB Code could not wait for them: {error:#}"),
            };
            let said = reply["result"]["content"].as_array().into_iter().flatten().map(|part| text_of(part, "text")).collect::<String>();
            let still_work = serde_json::from_str::<Value>(&said).is_ok_and(|said| said["timed_out"] == true);
            if !still_work || wanted.is_some_and(|wanted| since.elapsed().as_secs() >= wanted) {
                return if said.is_empty() { reply["error"].to_string() } else { said };
            }
        }
    }
}

/// What Claude is told when a message came first.
pub(crate) const STILL_WORK: &str = "NB Code closed your program while you waited for your agents. They are still at work. Wait for them again \
when you need what they do.";

/// What Claude is told when they are done.
pub(crate) fn goes_on(said: &str) -> String {
    format!(
        "NB Code closed your program while you waited for your agents. This is what `nb_wait_subagents` returned:\n\n{said}\n\nGo on with \
         your task."
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::claude_program::tests::calls;
    use std::sync::{LazyLock, Mutex};

    /// Where a chat of a test finds NB Code's own tools.
    pub(crate) static TOOLS_OF: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Mutex::default);

    fn step(id: &str, name: &str, input: Value) -> Value {
        json!({ "type": "assistant", "message": { "content": [{ "type": "tool_use", "id": id, "name": name, "input": input }] } })
    }

    fn result(id: &str) -> Value {
        json!({ "type": "user", "message": { "content": [{ "type": "tool_result", "tool_use_id": id }] } })
    }

    #[test]
    fn only_a_chat_that_does_nothing_but_wait_can_rest() {
        let mut watch = Watch::with(String::new(), String::new());
        watch.note(&step("1", "Bash", json!({})));
        watch.note(&step("2", TOOL, json!({})));
        assert!(watch.can_rest_at().is_none(), "a command runs");
        watch.note(&result("1"));
        assert!(watch.can_rest_at().is_some());
        watch.note(&result("2"));
        assert!(watch.can_rest_at().is_none(), "they were done");
    }

    #[test]
    fn many_that_wait_give_their_programs_back_sooner() {
        let waits = || {
            let mut watch = Watch::with(String::new(), String::new());
            watch.note(&step("1", TOOL, json!({})));
            watch
        };
        let patience = |watch: &Watch| watch.can_rest_at().unwrap() - watch.waits.as_ref().unwrap().0;
        let first = waits();
        assert_eq!(patience(&first), PATIENCE);
        let mut others: Vec<Watch> = (0..MANY).map(|_| waits()).collect();
        assert_eq!(patience(&first), PATIENCE_OF_MANY);
        // Those that go on, and those that end, are not counted any more.
        others[0].note(&result("1"));
        others[1].take_over().unwrap();
        others.truncate(2);
        assert_eq!(patience(&first), PATIENCE);
    }

    #[tokio::test]
    async fn it_waits_until_they_are_done_and_not_only_as_long_as_one_call() {
        let answer = |timed_out: bool| {
            let said = json!({ "timed_out": timed_out, "lanes": [] }).to_string();
            json!({ "id": 1, "result": { "content": [{ "type": "text", "text": said }] } })
        };
        for (input, calls_wanted) in [(json!({ "lane_ids": ["lane_a"] }), 3), (json!({ "timeout_secs": 0 }), 1)] {
            let (url, asked) = calls(vec![answer(true), answer(true), answer(false)]).await;
            let mut watch = Watch::with(url, "its ticket".into());
            watch.note(&step("1", TOOL, input.clone()));
            let waits = watch.take_over().unwrap();
            let said = watch.wait(&waits, std::future::pending()).await.unwrap();
            assert_eq!((waits.id.as_str(), said.contains(r#""timed_out":true"#)), ("1", calls_wanted == 1));
            let asked = asked.lock().unwrap().clone();
            assert_eq!(asked.len(), calls_wanted);
            assert!(asked.iter().all(|call| call.to_lowercase().contains("x-nb-key: its ticket\r\n")), "{asked:?}");
            assert!(asked[0].contains("lane_a") || input["lane_ids"].is_null(), "{asked:?}");
        }
    }

    #[tokio::test]
    async fn a_message_ends_the_wait() {
        // It accepts and never answers.
        let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut watch = Watch::with(format!("http://{}/", silent.local_addr().unwrap()), String::new());
        watch.note(&step("1", TOOL, json!({})));
        let waits = watch.take_over().unwrap();
        assert!(watch.wait(&waits, tokio::time::sleep(Duration::from_millis(50))).await.is_none());
        assert!(watch.can_rest_at().is_none(), "it is not waiting any more");
    }
}
