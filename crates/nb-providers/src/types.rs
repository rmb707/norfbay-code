use nb_core::ApprovalRequest;
use nb_core::prices::Tokens;
use nb_core::work_log::WorkNote;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc::Sender;
use tokio::sync::{Notify, oneshot};

/// How much of a tool's output the saved turn keeps.
const TRACE_CHARS: usize = 600;

/// Up to this many characters a thought reads like something the agent says. Claude sums its own up in 150 to 450.
const SHORT_THOUGHT: usize = 600;

/// What was sent to an agent while it works, until it has read it.
pub type SteeringInbox = Arc<Mutex<Inbox>>;

/// A message sent while the agent works.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Added {
    pub id: String,
    pub text: String,
    pub from: MessageFrom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageFrom {
    Person,
    /// Another thread, or an agent NB Code didn't start.
    Agent,
    /// NB Code itself. Nobody waits for an answer to it.
    App,
}

#[derive(Debug, Default)]
pub struct Inbox {
    messages: VecDeque<Added>,
    /// The first of them that the agent has been given, but has not read yet.
    given: usize,
    /// Whether the agent hands such a message back when it is asked.
    hands_back: bool,
    wanted_back: Vec<(String, oneshot::Sender<bool>)>,
    /// Another thread or agent wrote something into this reply, or is about to.
    agent_wrote: bool,
    /// The person allowed something for the rest of this reply.
    is_yes_for_reply: bool,
    /// Where an agent that can't read the attachments gets those of a message.
    files: Option<PathBuf>,
    /// Wakes the agent at work for a new message. Only its reply listens, and one that is busy finds the ring afterwards.
    notify: Arc<Notify>,
}

/// What came of asking for a message back.
pub enum TakenBack {
    Now(bool),
    /// The agent has it and says whether it had read it.
    Asked(oneshot::Receiver<bool>),
}

impl Inbox {
    pub fn notify_handle(&self) -> Arc<Notify> {
        self.notify.clone()
    }

    pub fn push(&mut self, id: &str, text: String) {
        self.push_from(MessageFrom::Person, id, text);
    }

    pub fn push_from(&mut self, from: MessageFrom, id: &str, text: String) {
        let text = match &self.files {
            Some(folder) => crate::agent_home::with_files(text, folder),
            None => text,
        };
        self.messages.push_back(Added { id: id.into(), text, from });
        self.notify.notify_one();
    }

    pub(crate) fn puts_files_in(&mut self, folder: Option<PathBuf>) {
        if let Some(folder) = &folder {
            for message in &mut self.messages {
                message.text = crate::agent_home::with_files(std::mem::take(&mut message.text), folder);
            }
        }
        self.files = folder;
    }

    /// Whether something from there may still reach this reply. What the person allowed for the rest of it is for what
    /// they asked, so an agent's message then has to wait, and after one a yes counts once.
    pub fn lets_in(&mut self, from: MessageFrom) -> bool {
        let is_agent = from == MessageFrom::Agent;
        self.agent_wrote |= is_agent && !self.is_yes_for_reply;
        !(is_agent && self.is_yes_for_reply)
    }

    pub fn is_yes_for_reply(&self) -> bool {
        self.is_yes_for_reply
    }

    pub fn can_take_yes_for_reply(&self) -> bool {
        !self.agent_wrote
    }

    /// The person allows something for the rest of the reply. `false` when that can only count once.
    pub fn allow_for_reply(&mut self) -> bool {
        self.is_yes_for_reply = !self.agent_wrote;
        self.is_yes_for_reply
    }

    /// What the agent has yet to read.
    pub fn added(&self) -> impl Iterator<Item = &Added> {
        self.messages.iter()
    }

    /// The messages the agent has yet to be given. From now on it has them.
    pub(crate) fn give(&mut self) -> Vec<Added> {
        let new = self.messages.iter().skip(self.given).cloned().collect();
        self.given = self.messages.len();
        new
    }

    /// The agent has read the first `count` messages.
    pub(crate) fn read(&mut self, count: usize) {
        self.messages.drain(..count.min(self.messages.len()));
        self.given = self.given.saturating_sub(count);
    }

    /// Everything that has not been read, which nobody will read here any more.
    pub fn drain(&mut self) -> Vec<Added> {
        self.given = 0;
        self.messages.drain(..).collect()
    }

    /// The agent that was given these ended before it began.
    pub(crate) fn put_back(&mut self, messages: Vec<Added>) {
        self.given = 0;
        messages.into_iter().rev().for_each(|message| self.messages.push_front(message));
    }

    /// How many messages have not been read.
    pub fn unread(&self) -> usize {
        self.messages.len()
    }

    pub(crate) fn can_hand_back(&mut self) {
        self.hands_back = true;
    }

    /// Asks for a message back that has not been read.
    pub fn take_back(&mut self, id: &str) -> TakenBack {
        let Some(at) = self.messages.iter().position(|message| message.id == id) else { return TakenBack::Now(false) };
        if at >= self.given {
            self.messages.remove(at);
            return TakenBack::Now(true);
        }
        if !self.hands_back {
            return TakenBack::Now(false);
        }
        let (tell, told) = oneshot::channel();
        self.wanted_back.push((id.into(), tell));
        self.notify.notify_one();
        TakenBack::Asked(told)
    }

    pub(crate) fn wanted_back(&mut self) -> Vec<(String, oneshot::Sender<bool>)> {
        std::mem::take(&mut self.wanted_back)
    }

    /// The agent has read this message, or gave it back.
    pub(crate) fn done_with(&mut self, id: &str) {
        if let Some(at) = self.messages.iter().position(|message| message.id == id) {
            self.messages.remove(at);
            self.given -= usize::from(at < self.given);
        }
    }
}

pub fn new_steering_inbox() -> SteeringInbox {
    SteeringInbox::default()
}

pub fn drain_steering_inbox(inbox: &Option<SteeringInbox>) -> Vec<String> {
    let Some(Ok(mut inbox)) = inbox.as_ref().map(|inbox| inbox.lock()) else { return Vec::new() };
    inbox.drain().into_iter().map(|message| message.text).collect()
}

/// Whether this came from another thread or from NB Code itself, by the mark it starts with.
fn is_from_others(message: &str) -> bool {
    message.starts_with("[System: ") || message.starts_with("[From ") && !message.starts_with("[From the person]: ")
}

pub fn format_live_steer_injection(steers: &[String]) -> String {
    // Only what the person says is an order.
    let heading = if steers.iter().all(|steer| is_from_others(steer)) {
        "[SENT TO YOU WHILE YOU WORK, NOT BY THE USER — TAKE IT INTO ACCOUNT WITHOUT LOSING CURRENT TASK OR PROGRESS]"
    } else {
        "[LIVE USER STEER — APPLY IMMEDIATELY WITHOUT LOSING CURRENT TASK OR PROGRESS]"
    };
    let body = if steers.len() == 1 {
        steers[0].trim().to_string()
    } else {
        steers.iter().map(|s| format!("- {}", s.trim())).collect::<Vec<_>>().join("\n")
    };
    format!(
        "{heading}\n\
         {body}\n\n\
         Keep all context, edits, and tool results gathered so far. Do NOT repeat or restate text you already produced above; continue directly from where you left off with this in mind, and finish the task."
    )
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCallSpec {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String, // "system" | "user" | "assistant" | "tool"
    pub content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCallSpec>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

#[derive(Debug, Clone)]
pub struct ModelRequest {
    pub project_id: String,
    pub epoch_id: String,
    pub lane_id: Option<String>,
    pub cwd: String,
    pub model: String,
    pub effort: String,
    pub mode: nb_core::TurnMode,
    /// One of the model's `speeds`, or empty for the usual one.
    pub speed: String,
    /// One of the modes only this agent has. Empty for its usual one.
    pub agent_mode: String,
    pub system_prompt: String,
    pub messages: Vec<ChatMessage>,
    pub tools: Vec<Arc<ToolDef>>,
    pub extra_body: Option<Value>,
    /// Optional per-model output token budget (`None` = Unlimited).
    pub max_output_tokens: Option<u32>,
    /// Optional explicit per-thread context window override (`200_000`, `400_000`, `1_000_000`, etc.).
    pub context_window_override: Option<usize>,
    /// Optional upstream native session/conversation ID to resume seamlessly (Antigravity/Muse ACP `session/load`,
    /// Claude `--resume`, Codex `thread/resume`, Cursor `--resume`). One with a turn, as in
    /// `SessionPoint::at`, goes on from a copy of the session up to there.
    pub resume_session_id: Option<String>,
    /// Optional live mid-turn steering inbox drained cleanly between tool cycles (zero context/KV loss).
    pub steering_inbox: Option<SteeringInbox>,
    /// The goal of the thread, for an agent that checks goals itself.
    pub goal: Option<GoalRun>,
    /// The agent goes on by itself, because something it left running has ended. The message only counts when its
    /// process is gone.
    pub goes_on: bool,
}

/// A goal an agent works on until its own check says it is met.
#[derive(Clone)]
pub struct GoalRun {
    pub text: String,
    /// The message only says to work on the goal, which the agent's own command says already.
    pub only_goal: bool,
    /// Told what a check missed. Answers whether the agent may go on.
    pub go_on: Arc<dyn Fn(&str) -> bool + Send + Sync>,
}

impl std::fmt::Debug for GoalRun {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GoalRun").field("text", &self.text).finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveredModel {
    pub id: String,
    pub name: String,
    pub context_window: Option<u64>,
    /// The sizes a user can choose between, when there is a choice.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub context_window_options: Vec<u64>,
    pub reasoning_efforts: Vec<String>,
    /// The same with its agent's own words for them, when it has some.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effort_options: Vec<EffortOption>,
    pub supports_vision: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub supports_audio: bool,
    #[serde(default)]
    pub supports_custom_max_tokens: bool,
    #[serde(default)]
    pub default_max_tokens: Option<u32>,
    /// Faster ways to run it, when there are any. The usual speed is not listed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub speeds: Vec<Speed>,
    /// Ways of working only its agent has, besides building, planning and answering.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub modes: Vec<nb_core::agents::SettingValue>,
    /// Its agent has custom agents, which are asked for in each project.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub custom_agents: bool,
    /// Its agent has not said yet which efforts and speeds it has.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub undescribed: bool,
    /// The names it goes by in its own command, one for each effort and speed.
    #[serde(skip)]
    pub wire_ids: Vec<String>,
}

impl DiscoveredModel {
    pub(crate) fn named(id: &str) -> Self {
        Self {
            id: id.into(),
            name: id.into(),
            context_window: None,
            context_window_options: vec![],
            reasoning_efforts: vec![],
            effort_options: vec![],
            supports_vision: false,
            supports_audio: false,
            supports_custom_max_tokens: false,
            default_max_tokens: None,
            speeds: vec![],
            modes: vec![],
            custom_agents: false,
            undescribed: false,
            wire_ids: vec![],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffortOption {
    pub id: String,
    pub label: String,
    pub description: String,
}

/// A faster way to run a model, as its maker describes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Speed {
    pub id: String,
    pub name: String,
    pub description: String,
    /// Paid on top of the plan, so the person has to know before it is used.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub costs_extra: bool,
}

impl Speed {
    pub fn new(id: &str, name: &str, description: &str) -> Self {
        Self { id: id.into(), name: name.into(), description: description.into(), costs_extra: false }
    }

    /// Claude's fast mode. A subscription pays for it with usage credits, even when the plan has usage left.
    pub fn claude_fast(on_a_plan: bool) -> Self {
        let price = if on_a_plan { "Paid with usage credits, not from your plan" } else { "At twice the price" };
        Self { costs_extra: true, ..Self::new("fast", "Fast", &format!("Up to 2.5x faster. {price}")) }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanStepEntry {
    pub content: String,
    pub status: String,
}

/// How much of the model's context window its latest call used.
///
/// Turn totals can't answer this: a turn makes many calls, and each one re-reads the conversation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextSize {
    /// Everything the call read (cached or not) plus what it wrote.
    pub tokens: i64,
    /// The part of `tokens` that came from the provider's cache.
    #[serde(default)]
    pub cached: i64,
    /// The window's full size, or 0 when the provider doesn't say.
    #[serde(default)]
    pub window: i64,
    /// At how many tokens the agent sums up older messages by itself, or 0 when it doesn't say. That can be well before
    /// the window is full.
    #[serde(default)]
    pub sums_up_at: i64,
}

/// What `StreamEvent::ToolDraft` names while an agent sums up older messages to make room. It takes minutes.
pub const SUMS_UP: &str = "sums_up_older_messages";

/// A place in an agent's own session that the conversation can go on from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionPoint {
    /// Whose session it is, as saved with the thread.
    pub driver: String,
    /// The session's id, then `#` and the turn when it is about one.
    pub at: String,
}

impl SessionPoint {
    /// The session, and the turn if there is one.
    pub fn split(at: &str) -> (&str, Option<&str>) {
        at.split_once('#').map_or((at, None), |(session, turn)| (session, Some(turn)))
    }
}

impl ContextSize {
    /// Reads Anthropic's `usage`, whose `input_tokens` leaves out everything cached.
    pub fn from_anthropic(usage: &Value) -> Self {
        let count = |key: &str| usage.get(key).and_then(Value::as_i64).unwrap_or(0);
        let cached = count("cache_read_input_tokens");
        let tokens = count("input_tokens") + cached + count("cache_creation_input_tokens") + count("output_tokens");
        Self { tokens, cached, ..Default::default() }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StreamEvent {
    Meta {
        provider_id: String,
        model: String,
        node: Option<String>,
        endpoint: Option<String>,
    },
    ReasoningDelta {
        text: String,
    },
    TextDelta {
        text: String,
    },
    /// This text leaves the end of the reply, or of what was thought, because a tool call follows it: it was a note
    /// about the work.
    Note {
        text: String,
        #[serde(default)]
        thought: bool,
    },
    /// The model began to write a call of this tool. A long one, like a new file, takes minutes on a small computer, and
    /// `ToolCall` follows when it is whole.
    ToolDraft {
        name: String,
    },
    ToolCall {
        id: String,
        name: String,
        arguments: String,
    },
    ToolResult {
        call_id: String,
        name: String,
        output: String,
        is_error: bool,
        call_digest: String,
        observation_digest: Option<String>,
    },
    PlanUpdate {
        entries: Vec<PlanStepEntry>,
    },
    /// The model has read the first `messages` of what the user sent while it worked.
    SteerApplied {
        messages: usize,
    },
    ApprovalRequired {
        approval: ApprovalRequest,
    },
    UserInputRequired {
        request_id: String,
        question: String,
        #[serde(default)]
        options: Vec<String>,
        #[serde(default)]
        placeholder: Option<String>,
    },
    UserInputResolved {
        request_id: String,
        answer: String,
    },
    /// What the turn used so far, sent after each model call that says so.
    Usage {
        prompt_tokens: i64,
        completion_tokens: i64,
        cached_tokens: i64,
        cache_write_tokens: i64,
        reasoning_tokens: i64,
        latency_ms: i64,
        cost_usd: Option<f64>,
    },
    /// A server took a request of about this many tokens. What it really used is only told at the end.
    /// With 0, `Usage` said already what it reads, and only what it writes is not known yet.
    CallStarted {
        read: i64,
    },
    /// What a model call of an agent's own subagent used, which is not part of the turn's `Usage`.
    HelperUsage {
        model: String,
        tokens: Tokens,
    },
    Context(ContextSize),
    /// The agent named its own session, which the next turn can go on with. With `turn` it also named its place in it.
    Session {
        id: String,
        turn: Option<String>,
    },
    Done {
        finish_reason: String,
    },
    Error {
        code: String,
        message: String,
        retryable: bool,
    },
}

/// Whether a model that ended for this reason had said all it wanted to. Only the reasons known to mean that count:
/// services send others, and new ones, when an answer is refused or cut short.
pub fn is_finished(reason: &str) -> bool {
    matches!(reason, "stop" | "end_turn" | "stop_sequence" | "eos")
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TurnOutcome {
    pub assistant_text: String,
    pub reasoning_text: String,
    pub tool_trace: Vec<Value>,
    /// What the agent said on the way to its answer, in order.
    #[serde(default)]
    pub notes: Vec<WorkNote>,
    #[serde(default)]
    pub plan: Vec<PlanStepEntry>,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub cached_tokens: i64,
    /// The part of `prompt_tokens` that was put into the provider's cache, which some charge more for.
    #[serde(default)]
    pub cache_write_tokens: i64,
    pub reasoning_tokens: i64,
    /// What the turn cost, from a provider that says so.
    #[serde(default)]
    pub cost_usd: Option<f64>,
    pub node: Option<String>,
    /// The model that answered, when it isn't the one that was asked for.
    #[serde(default)]
    pub model: Option<String>,
    pub latency_ms: i64,
    pub finish_reason: String,
    pub spawned_lanes: Vec<String>,
    /// Native upstream session/conversation ID returned by ACP/CLI providers for stateful follow-up turns.
    #[serde(default)]
    pub provider_session_id: Option<String>,
    /// Context size after the turn's latest model call. `None` when the provider never reported it.
    #[serde(default)]
    pub context: Option<ContextSize>,
    /// The agent summed up the older part of its session.
    pub summed_up: bool,
    /// How the thread's goal stands, when the agent checked it itself.
    #[serde(default)]
    pub goal: Option<nb_core::goals::GoalCheck>,
    /// Where in the reply the text since the last tool call begins.
    #[serde(skip)]
    pub(crate) step_from: usize,
    /// Where in the thoughts those since the last tool call begin.
    #[serde(skip)]
    pub(crate) thought_from: usize,
    /// What it said last in a note is the answer if nothing else is said.
    #[serde(skip)]
    pub(crate) may_be_answer: bool,
    /// The next thought is about something else than the one before it.
    #[serde(skip)]
    pub(crate) new_thought: bool,
}

/// The user reads what was written right before a question to answer it.
pub(crate) fn asks_the_user(tool: &str) -> bool {
    tool == "AskUserQuestion" || tool.contains("ask_user")
}

impl TurnOutcome {
    /// Keeps the newest context size and passes it on when it changed.
    pub async fn note_context(&mut self, mut size: ContextSize, tx: &Sender<StreamEvent>) {
        if size.tokens <= 0 {
            return;
        }
        let known = self.context.unwrap_or_default();
        if size.window <= 0 {
            size.window = known.window;
        }
        if size.sums_up_at <= 0 {
            size.sums_up_at = known.sums_up_at;
        }
        if self.context != Some(size) {
            self.context = Some(size);
            let _ = tx.send(StreamEvent::Context(size)).await;
        }
    }

    /// Passes on the agent's session as soon as it has one, so a turn that is stopped can be gone on with too.
    pub(crate) async fn in_session(&mut self, id: &str, tx: &Sender<StreamEvent>) {
        // An agent on another computer could name one like an option of the program that goes on with it here.
        let is_fine = !id.is_empty() && !id.starts_with('-') && !id.contains(char::is_control);
        if is_fine && self.provider_session_id.as_deref() != Some(id) {
            self.provider_session_id = Some(id.into());
            let _ = tx.send(StreamEvent::Session { id: id.into(), turn: None }).await;
        }
    }

    /// Whether the user has already seen anything from this turn.
    pub(crate) fn has_output(&self) -> bool {
        !self.assistant_text.is_empty() || !self.reasoning_text.is_empty() || !self.tool_trace.is_empty() || !self.notes.is_empty()
    }

    pub(crate) async fn say(&mut self, text: &str, tx: &Sender<StreamEvent>) {
        if !text.is_empty() {
            self.assistant_text.push_str(text);
            let _ = tx.send(StreamEvent::TextDelta { text: text.into() }).await;
        }
    }

    /// Separates a new block of the reply from the one before it.
    pub(crate) async fn new_paragraph(&mut self, tx: &Sender<StreamEvent>) {
        if !self.assistant_text.is_empty() && !self.assistant_text.ends_with('\n') {
            self.say("\n\n", tx).await;
        }
    }

    pub(crate) async fn think(&mut self, text: &str, tx: &Sender<StreamEvent>) {
        if !text.is_empty() {
            let text = format!("{}{text}", if std::mem::take(&mut self.new_thought) { self.gap_after_thoughts() } else { "" });
            self.reasoning_text.push_str(&text);
            let _ = tx.send(StreamEvent::ReasoningDelta { text }).await;
        }
    }

    fn gap_after_thoughts(&self) -> &'static str {
        if self.reasoning_text.is_empty() || self.reasoning_text.ends_with('\n') { "" } else { "\n\n" }
    }

    /// A tool call begins: what was written since the last one told what the agent was up to. It becomes a note,
    /// so the reply ends up as the answer. Newer models tell some of it as a short thought. Long ones are the
    /// model's own reasoning and stay together.
    pub(crate) async fn take_note(&mut self, tx: &Sender<StreamEvent>) {
        let thought = self.reasoning_text[self.thought_from..].to_string();
        if !thought.trim().is_empty() && thought.chars().count() <= SHORT_THOUGHT {
            self.reasoning_text.truncate(self.thought_from);
            self.notes.push(WorkNote::thought(self.tool_trace.len(), &thought));
            let _ = tx.send(StreamEvent::Note { text: thought, thought: true }).await;
        }
        self.thought_from = self.reasoning_text.len();
        let text = self.assistant_text[self.step_from..].to_string();
        if !text.trim().is_empty() {
            self.assistant_text.truncate(self.step_from);
            self.notes.push(WorkNote::new(self.tool_trace.len(), &text));
            self.may_be_answer = true;
            let _ = tx.send(StreamEvent::Note { text, thought: false }).await;
        }
        self.step_from = self.assistant_text.len();
        self.new_thought = true;
    }

    /// What the reply says by now stays in it, also when a tool call follows.
    pub(crate) fn keep_reply(&mut self) {
        self.step_from = self.assistant_text.len();
        self.thought_from = self.reasoning_text.len();
        self.may_be_answer = false;
    }

    /// The note that is the answer if nothing else is said.
    fn answer_so_far(&self) -> Option<usize> {
        self.notes.iter().rposition(|note| !note.thought).filter(|_| self.may_be_answer)
    }

    /// What the agent wrote last, whether a tool call followed or not.
    pub(crate) fn last_words(&self) -> &str {
        let latest = self.assistant_text[self.step_from..].trim();
        match self.answer_so_far() {
            Some(note) if latest.is_empty() => &self.notes[note].text,
            _ => latest,
        }
    }

    /// The agent is done. When it wrote nothing after its last tool call, the answer is what it wrote before that,
    /// or `said`, which is what the agent itself reports as its answer.
    pub(crate) async fn answered(&mut self, said: &str, tx: &Sender<StreamEvent>) {
        if !self.assistant_text[self.step_from..].trim().is_empty() {
            // It wrote its answer after the last tool call, as usual.
        } else if let Some(note) = self.answer_so_far() {
            let note = self.notes.remove(note);
            self.new_paragraph(tx).await;
            self.say(&note.text, tx).await;
        } else if self.assistant_text.is_empty() {
            self.say(said, tx).await;
        }
        self.keep_reply();
    }

    pub(crate) async fn plan_changed(&mut self, entries: Vec<PlanStepEntry>, tx: &Sender<StreamEvent>) {
        if !entries.is_empty() {
            self.plan = entries.clone();
            let _ = tx.send(StreamEvent::PlanUpdate { entries }).await;
        }
    }

    fn tool_entry(&mut self, id: &str) -> Option<&mut Value> {
        self.tool_trace.iter_mut().rev().find(|entry| entry["id"] == id)
    }

    /// Shows a tool call of the agent that writes the reply. Its helpers' calls don't interrupt what it is writing.
    pub(crate) async fn step_started(&mut self, id: &str, name: &str, kind: &str, arguments: &Value, tx: &Sender<StreamEvent>) {
        if asks_the_user(name) {
            self.keep_reply();
        } else if self.tool_entry(id).is_none() {
            // A call that ends can report here once more, in the middle of the answer.
            self.take_note(tx).await;
        }
        self.tool_started(id, name, kind, arguments, tx).await;
    }

    /// Shows a tool call. A second call with the same id fills in its name and arguments.
    pub(crate) async fn tool_started(&mut self, id: &str, name: &str, kind: &str, arguments: &Value, tx: &Sender<StreamEvent>) {
        let arguments = arguments.to_string();
        let kept = nb_core::clip_arguments(&arguments, nb_core::ARGUMENT_CHARS);
        if let Some(entry) = self.tool_entry(id) {
            entry["name"] = name.into();
            entry["arguments"] = kept.into();
        } else {
            self.tool_trace.push(json!({ "id": id, "name": name, "kind": kind, "arguments": kept, "status": "running" }));
        }
        let _ = tx.send(StreamEvent::ToolCall { id: id.into(), name: name.into(), arguments }).await;
    }

    pub(crate) async fn tool_finished(&mut self, id: &str, output: &str, is_error: bool, tx: &Sender<StreamEvent>) {
        let mut name = "tool".to_string();
        // Before it's cut: half a key is harder to tell.
        let output = nb_core::redact_text(output);
        if let Some(entry) = self.tool_entry(id) {
            name = entry["name"].as_str().unwrap_or("tool").to_string();
            entry["status"] = json!(if is_error { "error" } else { "done" });
            entry["is_error"] = json!(is_error);
            entry["output"] = output.chars().take(TRACE_CHARS).collect::<String>().into();
        }
        let _ = tx
            .send(StreamEvent::ToolResult {
                call_id: id.into(),
                name,
                output: output.chars().take(2400).collect(),
                is_error,
                call_digest: String::new(),
                observation_digest: None,
            })
            .await;
    }

    pub fn tokens(&self) -> Tokens {
        Tokens {
            read: self.prompt_tokens,
            cached: self.cached_tokens,
            cache_writes: self.cache_write_tokens,
            written: self.completion_tokens,
        }
    }

    pub(crate) fn set_tokens(&mut self, tokens: Tokens) {
        self.prompt_tokens = tokens.read;
        self.cached_tokens = tokens.cached;
        self.cache_write_tokens = tokens.cache_writes;
        self.completion_tokens = tokens.written;
    }

    pub(crate) async fn tell_usage(&self, tx: &Sender<StreamEvent>) {
        let _ = tx
            .send(StreamEvent::Usage {
                prompt_tokens: self.prompt_tokens,
                completion_tokens: self.completion_tokens,
                cached_tokens: self.cached_tokens,
                cache_write_tokens: self.cache_write_tokens,
                reasoning_tokens: self.reasoning_tokens,
                latency_ms: self.latency_ms,
                cost_usd: self.cost_usd,
            })
            .await;
    }

    /// Closes the turn's stream with its totals.
    pub(crate) async fn done(&mut self, finish_reason: &str, started: std::time::Instant, tx: &Sender<StreamEvent>) {
        self.answered("", tx).await;
        self.latency_ms = started.elapsed().as_millis() as i64;
        self.finish_reason = finish_reason.into();
        self.tell_usage(tx).await;
        let _ = tx.send(StreamEvent::Done { finish_reason: finish_reason.into() }).await;
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The notes of a turn, each with the number of steps before it.
    pub(crate) fn noted(outcome: &TurnOutcome) -> Vec<(usize, &str)> {
        outcome.notes.iter().map(|note| (note.at, note.text.as_str())).collect()
    }

    #[tokio::test]
    async fn what_an_outside_agents_tool_printed_has_no_part_of_a_key() {
        let (tx, mut told) = tokio::sync::mpsc::channel(8);
        let mut outcome = TurnOutcome::default();
        outcome.tool_started("t1", "Read", "", &json!({}), &tx).await;
        let printed = format!("    1\t-----BEGIN EC PRIVATE KEY-----\n    2\t{0}\n    3\t{0}\n    4\t{0}", "NotAKey1".repeat(8));
        outcome.tool_finished("t1", &printed, false, &tx).await;
        told.recv().await.unwrap();
        let Some(StreamEvent::ToolResult { output, .. }) = told.recv().await else { panic!("no result") };
        for text in [output, outcome.tool_trace[0]["output"].to_string()] {
            assert!(text.contains("[PRIVATE_KEY]") && !text.contains("NotAKey"), "{text}");
        }
    }

    #[test]
    fn a_yes_for_the_reply_and_a_message_of_another_agent_do_not_meet() {
        let mut inbox = Inbox::default();
        assert!(inbox.lets_in(MessageFrom::Person) && inbox.can_take_yes_for_reply() && inbox.allow_for_reply());
        assert!(!inbox.lets_in(MessageFrom::Agent) && inbox.lets_in(MessageFrom::Person) && inbox.lets_in(MessageFrom::App));
        assert!(inbox.allow_for_reply(), "the one that had to wait changes nothing");
        let mut inbox = Inbox::default();
        assert!(inbox.lets_in(MessageFrom::Agent));
        inbox.drain();
        assert!(!inbox.can_take_yes_for_reply() && !inbox.allow_for_reply(), "also after it was read");
        assert!(inbox.lets_in(MessageFrom::Agent));
    }

    #[test]
    fn only_the_person_gives_orders_while_an_agent_works() {
        let is_order = |messages: &[&str]| {
            let messages: Vec<String> = messages.iter().map(|message| message.to_string()).collect();
            format_live_steer_injection(&messages).starts_with("[LIVE USER STEER")
        };
        assert!(is_order(&["make it blue"]) && is_order(&["[From the person]: make it blue"]));
        assert!(!is_order(&["[From Map Master]: the tests moved", "[System: NB Code ended node film.mjs.]"]));
        assert!(is_order(&["[From Map Master]: the tests moved", "[From the person]: make it blue"]));
    }

    /// Checks that a window that followed the turn shows what was saved.
    pub(crate) fn seen_live(mut events: tokio::sync::mpsc::Receiver<StreamEvent>, outcome: &TurnOutcome) {
        let (mut reply, mut thoughts) = (String::new(), String::new());
        while let Ok(event) = events.try_recv() {
            match event {
                StreamEvent::TextDelta { text } => reply.push_str(&text),
                StreamEvent::Note { text, thought } => {
                    let from = if thought { &mut thoughts } else { &mut reply };
                    let kept = from.strip_suffix(text.as_str()).expect("only the end moves").len();
                    from.truncate(kept);
                }
                StreamEvent::ReasoningDelta { text } => thoughts.push_str(&text),
                _ => {}
            }
        }
        assert_eq!((reply.as_str(), thoughts.trim()), (outcome.assistant_text.as_str(), outcome.reasoning_text.trim()));
    }

    #[tokio::test]
    async fn what_is_said_before_a_question_stays_in_the_reply() {
        let (tx, rx) = tokio::sync::mpsc::channel(64);
        let mut outcome = TurnOutcome::default();
        for (said, tool) in [("I look.", "Bash"), ("Two ways: A or B.", "mcp__nb-code__ask_user"), ("Then A.", "Bash")] {
            outcome.new_paragraph(&tx).await;
            outcome.say(said, &tx).await;
            outcome.step_started(said, tool, "", &json!({}), &tx).await;
        }
        outcome.new_paragraph(&tx).await;
        outcome.say("Done.", &tx).await;
        outcome.done("stop", std::time::Instant::now(), &tx).await;
        assert_eq!(outcome.assistant_text, "Two ways: A or B.\n\nDone.");
        assert_eq!(noted(&outcome), [(0, "I look."), (2, "Then A.")]);
        seen_live(rx, &outcome);
    }

    #[tokio::test]
    async fn a_short_thought_is_a_note_and_never_the_answer() {
        let (tx, rx) = tokio::sync::mpsc::channel(64);
        let mut outcome = TurnOutcome::default();
        let long = "Is it the cache? ".repeat(40);
        outcome.think("First the build.", &tx).await;
        outcome.say("All fixed.", &tx).await;
        outcome.step_started("1", "Bash", "", &json!({}), &tx).await;
        outcome.think(&long, &tx).await;
        outcome.step_started("2", "Bash", "", &json!({}), &tx).await;
        outcome.think("Only tidying is left.", &tx).await;
        outcome.step_started("3", "Bash", "", &json!({}), &tx).await;
        assert_eq!(outcome.last_words(), "All fixed.");
        outcome.done("stop", std::time::Instant::now(), &tx).await;
        assert_eq!((outcome.assistant_text.as_str(), outcome.reasoning_text.trim()), ("All fixed.", long.trim()));
        assert_eq!(noted(&outcome), [(0, "First the build."), (2, "Only tidying is left.")]);
        assert!(outcome.notes.iter().all(|note| note.thought));
        seen_live(rx, &outcome);
    }
}
