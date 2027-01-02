use crate::helper_copy;
use crate::helper_work::{self, Work};
use crate::memory_api::{self, is_from_strangers};
use crate::metering::run_metered;
use crate::quota_router::{self, AUTO};
use crate::thread_worktrees;
use crate::turn_failure::TurnFailure;
use anyhow::Context;
use chrono::{DateTime, TimeDelta, Utc};
use futures::FutureExt;
use nb_context::{
    ObsidianBridge, ProjectRadar, RepowiseBridge, compile_master_context_with_team, obsidian::thread_key_for_project, scan_project_radar,
};
use nb_core::backup::{Backup, ReadyBackup};
use nb_core::work_log::{STEPS_IN_FULL, StepKind, WorkNote};
use nb_core::{
    AcceptanceGate, AgentProfile, AgentRole, LaneReceipt, MAX_ACTIVE_CHILDREN_PER_PARENT, MAX_SUBAGENT_DEPTH, Project,
    ProviderInstanceConfig, Store, SubagentLane, SwarmCaller, TimelineItem, is_child_role_allowed, new_id, role_can_lead_subagents,
    shipped_agent_roster,
};
use nb_providers::permission::{ALLOW, DENY, OR_SAY, Permission};
use nb_providers::{
    BrowserController, CancelLaneFn, ChatMessage, ComputerController, McpManager, MessageFrom, ModelRequest, PlanStepEntry, SpawnLaneFn,
    SteeringInbox, StreamEvent, ToolContext,
};
use nb_training::{TrainingCaptureInput, TrainingLake};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::{OwnedMutexGuard, mpsc};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingResumeThread {
    pub thread_id: String,
    pub project_id: String,
    pub provider_id: String,
    pub model: String,
    pub effort: String,
    pub max_output_tokens: Option<u32>,
    pub original_prompt: String,
    pub progress_summary: String,
    pub completed_tools: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingResumeLane {
    pub project_id: String,
    pub lane_id: String,
    pub title: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingUpdateResume {
    pub target_version: String,
    #[serde(default)]
    pub resume_reason: Option<String>,
    pub created_at_ms: i64,
    pub threads: Vec<PendingResumeThread>,
    pub lanes: Vec<PendingResumeLane>,
}

pub fn pending_update_resume_path() -> PathBuf {
    nb_core::nb_home_dir().join("pending-update-resume.json")
}

/// How long after a planned restart the chats still go on by themselves.
pub const RESUME_WITHIN_MS: i64 = 30 * 60 * 1000;
/// Whoever listens to what happens and falls further behind than this misses some of it.
pub const EVENTS_KEPT: usize = 16_384;

/// What an update stopped, for `claim_pending_update_resume` to go on with.
/// Ignores stale manifests older than `RESUME_WITHIN_MS` so ancient crashes never auto-replay.
pub(crate) fn pending_update_resume() -> Option<PendingUpdateResume> {
    let raw = std::fs::read_to_string(pending_update_resume_path()).ok()?;
    let parsed: PendingUpdateResume = serde_json::from_str(&raw).ok()?;
    let now_ms = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);
    if now_ms.saturating_sub(parsed.created_at_ms) > RESUME_WITHIN_MS {
        return None;
    }
    if parsed.threads.is_empty() && parsed.lanes.is_empty() {
        return None;
    }
    Some(parsed)
}

/// Atomically reads and removes `~/.nb-code/pending-update-resume.json` on daemon boot.
pub fn claim_pending_update_resume() -> Option<PendingUpdateResume> {
    let pending = pending_update_resume();
    let _ = std::fs::remove_file(pending_update_resume_path());
    pending
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveToolStep {
    pub id: String,
    pub name: String,
    pub arguments: String,
    pub output: Option<String>,
    pub is_error: bool,
    pub call_digest: Option<String>,
    pub status: String,
    #[serde(default)]
    pub started_at_ms: i64,
    /// Set when the step ends.
    #[serde(default)]
    pub duration_ms: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct ActiveRunSteering {
    pub inbox: SteeringInbox,
    pub supports_live_inject: bool,
    /// A message the model has not read yet can be taken back.
    pub hands_back: bool,
    pub original_prompt: String,
    pub persisted_provider_id: String,
    pub persisted_model: String,
    pub effort: String,
    pub max_output_tokens: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingUserInput {
    pub request_id: String,
    pub thread_id: String,
    pub question: String,
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default)]
    pub placeholder: Option<String>,
    pub created_at_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnreadMessage {
    pub id: String,
    pub sent_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ActiveRunSnapshot {
    #[serde(default)]
    pub run_id: u64,
    pub thread_id: String,
    pub started_at_ms: i64,
    pub provider_id: String,
    pub model: String,
    pub node: Option<String>,
    pub reasoning: String,
    pub text: String,
    /// What the agent said about the work before what `text` says now.
    #[serde(default)]
    pub notes: Vec<WorkNote>,
    /// The newest steps. Those before them are a letter each in `older_steps`.
    pub tools: Vec<ActiveToolStep>,
    #[serde(default)]
    pub older_steps: String,
    /// The ids of the steps in `older_steps`.
    #[serde(skip)]
    pub older_ids: HashSet<String>,
    /// The tool whose call the model is writing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drafting: Option<String>,
    pub plan: Vec<PlanStepEntry>,
    /// Sent while the turn runs, and not read by the model yet.
    #[serde(default)]
    pub unread: Vec<UnreadMessage>,
    /// What this turn wrote and did before the model read such a message. It is saved above that message.
    #[serde(skip)]
    pub saved_text: String,
    #[serde(skip)]
    pub saved_reasoning: Vec<String>,
    #[serde(skip)]
    pub saved_tools: Vec<String>,
    #[serde(skip)]
    pub saved_notes: usize,
    #[serde(default)]
    pub pending_input: Option<PendingUserInput>,
    #[serde(default)]
    pub context: Option<nb_providers::ContextSize>,
    /// Where the agent's own session is, so that a reply that never finishes can still be continued.
    #[serde(default)]
    pub session: Option<nb_providers::SessionPoint>,
    pub error: Option<String>,
    /// The model is done and the reply is being saved: too late to stop or steer it, and too early
    /// for the next turn.
    #[serde(skip)]
    pub finishing: bool,
    /// Stop was pressed while the reply was being saved. There is nothing left to stop, but it must not go on by itself.
    #[serde(skip)]
    pub stop_asked: bool,
}

/// The part of a reply that is saved above a message, as it was before that.
struct Part {
    text: String,
    reasoning: String,
    notes: Vec<WorkNote>,
    older_steps: String,
    older_ids: HashSet<String>,
    tools: Vec<ActiveToolStep>,
}

impl ActiveRunSnapshot {
    /// Counts all it has so far as saved.
    fn take_part(&mut self) -> Part {
        let part = Part {
            text: std::mem::take(&mut self.text),
            reasoning: std::mem::take(&mut self.reasoning),
            notes: std::mem::take(&mut self.notes),
            older_steps: std::mem::take(&mut self.older_steps),
            older_ids: std::mem::take(&mut self.older_ids),
            tools: std::mem::take(&mut self.tools),
        };
        self.saved_text.push_str(&part.text);
        self.saved_reasoning.push(part.reasoning.clone());
        self.saved_notes += part.notes.len();
        self.saved_tools.extend(part.older_ids.iter().cloned());
        self.saved_tools.extend(part.tools.iter().map(|step| step.id.clone()));
        part
    }

    /// It could not be saved, so it comes before what was written since.
    fn put_back(&mut self, part: Part) {
        let ids: HashSet<&String> = part.older_ids.iter().chain(part.tools.iter().map(|step| &step.id)).collect();
        self.saved_tools.retain(|id| !ids.contains(id));
        self.saved_notes = self.saved_notes.saturating_sub(part.notes.len());
        if let Some(at) = self.saved_reasoning.iter().rposition(|saved| *saved == part.reasoning) {
            self.saved_reasoning.remove(at);
        }
        if let Some(at) = self.saved_text.rfind(&part.text) {
            self.saved_text.replace_range(at..at + part.text.len(), "");
        }
        self.text.insert_str(0, &part.text);
        self.reasoning.insert_str(0, &part.reasoning);
        self.notes.splice(0..0, part.notes);
        self.older_steps.insert_str(0, &part.older_steps);
        self.older_ids.extend(part.older_ids);
        self.tools.splice(0..0, part.tools);
    }

    pub fn steps(&self) -> usize {
        self.older_steps.len() + self.tools.len()
    }

    /// Whether there is anything to keep when it ends here.
    pub fn has_begun(&self) -> bool {
        !self.text.trim().is_empty() || !self.notes.is_empty() || self.steps() > 0
    }

    /// What the agent did so far, as the metadata of the reply, together with the `details` given.
    pub fn work(&self, details: serde_json::Value) -> String {
        let mut work = serde_json::json!({
            "tool_calls": self.steps(),
            "tools": self.tools,
            "older_steps": self.older_steps,
            "notes": self.notes,
            "context": self.context,
        });
        for (key, value) in details.as_object().into_iter().flatten() {
            work[key] = value.clone();
        }
        work.to_string()
    }

    /// A turn can take thousands of steps, and the page asks for the snapshot often.
    fn count_older_steps(&mut self) {
        let older = self.tools.len().saturating_sub(STEPS_IN_FULL);
        for step in self.tools.drain(..older) {
            self.older_steps.push(StepKind::of(&step.name, &step.arguments).letter(step.is_error));
            self.older_ids.insert(step.id);
        }
    }

    /// Takes in what the agent just wrote or did.
    pub fn record(&mut self, ev: &StreamEvent) {
        match ev {
            StreamEvent::ToolDraft { name } => self.drafting = Some(name.clone()),
            StreamEvent::Meta { .. }
            | StreamEvent::ReasoningDelta { .. }
            | StreamEvent::TextDelta { .. }
            | StreamEvent::ToolCall { .. } => {
                self.drafting = None;
            }
            _ => {}
        }
        match ev {
            StreamEvent::Meta { provider_id, model, node, .. } => {
                self.provider_id = provider_id.clone();
                self.model = model.clone();
                self.node = node.clone();
            }
            StreamEvent::ReasoningDelta { text } => {
                if self.reasoning.len() < 48_000 {
                    self.reasoning.push_str(text);
                }
            }
            StreamEvent::TextDelta { text } => {
                if self.text.len() < 96_000 {
                    self.text.push_str(text);
                }
            }
            StreamEvent::Note { text, thought: true } => {
                self.notes.push(WorkNote::thought(self.steps(), text));
                let kept = self.reasoning.strip_suffix(text.as_str()).map_or(self.reasoning.len(), str::len);
                self.reasoning.truncate(kept);
            }
            StreamEvent::Note { text, thought: false } => {
                self.notes.push(WorkNote::new(self.steps(), text));
                let kept = self.text.strip_suffix(text.as_str()).map_or(0, str::len);
                self.text.truncate(kept);
            }
            StreamEvent::ToolCall { id, name, arguments } => {
                if let Some(existing) = self.tools.iter_mut().find(|t| t.id == *id) {
                    if !name.is_empty() {
                        existing.name = name.clone();
                    }
                    if !arguments.is_empty() {
                        existing.arguments = crate::api::saved_arguments(arguments);
                    }
                    existing.status = "running".into();
                } else if !self.older_ids.contains(id) {
                    self.tools.push(ActiveToolStep {
                        id: id.clone(),
                        name: name.clone(),
                        arguments: crate::api::saved_arguments(arguments),
                        output: None,
                        is_error: false,
                        call_digest: None,
                        status: "running".into(),
                        started_at_ms: Utc::now().timestamp_millis(),
                        duration_ms: None,
                    });
                    self.count_older_steps();
                }
            }
            StreamEvent::ToolResult { call_id, output, is_error, call_digest, .. } => {
                if let Some(existing) = self.tools.iter_mut().rev().find(|t| t.id == *call_id) {
                    existing.output = Some(nb_core::redact_text(output).chars().take(800).collect());
                    existing.is_error = *is_error;
                    if !call_digest.is_empty() {
                        existing.call_digest = Some(call_digest.clone());
                    }
                    existing.status = if *is_error { "error".into() } else { "done".into() };
                    existing.duration_ms = Some((Utc::now().timestamp_millis() - existing.started_at_ms).max(0));
                }
            }
            StreamEvent::PlanUpdate { entries } => {
                self.plan = entries.clone();
            }
            StreamEvent::UserInputRequired { request_id, question, options, placeholder } => {
                let now_ms = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);
                self.pending_input = Some(PendingUserInput {
                    request_id: request_id.clone(),
                    thread_id: self.thread_id.clone(),
                    question: question.clone(),
                    options: options.clone(),
                    placeholder: placeholder.clone(),
                    created_at_ms: now_ms,
                });
            }
            StreamEvent::UserInputResolved { request_id, .. } => {
                self.pending_input.take_if(|open| open.request_id == *request_id);
            }
            StreamEvent::Context(size) => self.context = Some(*size),
            StreamEvent::Error { code, message, .. } => {
                self.error = Some(format!("{code}: {message}"));
            }
            _ => {}
        }
    }

    /// The newest words of the agent: its reply so far, or else what it last said about the work.
    pub fn last_words(&self) -> &str {
        match (self.text.trim(), self.notes.iter().rfind(|note| !note.thought)) {
            ("", Some(note)) => &note.text,
            (text, _) => text,
        }
    }

    /// The reply so far as it is saved: below what the model thought and said on the way to it.
    pub fn with_thoughts(&self, reply: TimelineItem) -> Vec<TimelineItem> {
        let thoughts = TimelineItem {
            id: new_id("msg"),
            role: "reasoning".into(),
            content: self.reasoning.trim().into(),
            metadata_json: "{}".into(),
            ..reply.clone()
        };
        [thoughts, reply].into_iter().filter(|message| message.role != "reasoning" || !message.content.is_empty()).collect()
    }
}

/// Pre-serialized HTTP JSON payload cached in RAM for zero-SQL, zero-serde read fast paths.
#[derive(Clone)]
pub struct CachedPayload {
    pub version: (u64, u64, u64, u64),
    /// When somebody began to put it together. `version` was read after that.
    pub began: std::time::Instant,
    pub bytes: axum::body::Bytes,
    pub etag: String,
}

#[derive(Clone)]
pub struct TreeRootTarget {
    pub root: String,
    pub thread_ids: Vec<String>,
    pub has_live_inline_lane: bool,
}

#[derive(Clone)]
pub struct CachedTreePayload {
    pub payload: CachedPayload,
    pub targets: Vec<TreeRootTarget>,
}

#[derive(Default)]
pub struct ReadResponseCache {
    pub tree: std::sync::Mutex<Option<CachedTreePayload>>,
    /// Held by the one request that builds the answer, while those that ask for the same wait for it.
    pub tree_turn: tokio::sync::Mutex<()>,
    pub activity_live: std::sync::Mutex<Option<CachedPayload>>,
    pub activity_turn: tokio::sync::Mutex<()>,
    pub projects: std::sync::Mutex<HashMap<(bool, bool), CachedPayload>>,
    pub thread_states: std::sync::Mutex<HashMap<(String, usize, Option<String>, bool), CachedPayload>>,
}

pub struct AppState {
    pub store: Store,
    pub obsidian: Option<ObsidianBridge>,
    pub repowise: RepowiseBridge,
    pub training: Arc<TrainingLake>,
    pub providers: RwLock<Vec<ProviderInstanceConfig>>,
    pub roster: Vec<AgentProfile>,
    pub web_dist_dir: PathBuf,
    /// Real-time activity per thread_id -> (status: "working"|"input"|"approval"|"done"|"error", detail)
    pub live_threads: RwLock<HashMap<String, (String, String)>>,
    /// Live in-flight turn snapshots sharded per thread_id so 200 concurrent streams never contend on one write lock.
    pub active_runs: RwLock<HashMap<String, Arc<RwLock<ActiveRunSnapshot>>>>,
    /// In-memory live activity detail for running subagent lanes (eliminates thousands of SQLite commits/sec).
    pub live_lane_activity: RwLock<HashMap<String, String>>,
    /// Notified whenever any subagent lane changes state (wakes event-driven `/api/lanes/wait` immediately).
    pub lane_settled: Arc<tokio::sync::Notify>,
    /// Monotonic counter bumped on every live in-memory UI/activity/run state change.
    pub ui_version: AtomicU64,
    /// Per-instance mutation-versioned pre-serialized response cache for hot UI & MCP read APIs.
    pub read_cache: Arc<ReadResponseCache>,
    /// Monotonic counter guarding active run cleanup so aborted/older turns never clobber a newer turn.
    pub run_seq: AtomicU64,
    /// Live Tokio AbortHandles per active thread turn so Stop/Cancel kills turns & child CLIs immediately!
    pub active_run_aborts: RwLock<HashMap<String, tokio::task::AbortHandle>>,
    /// Live steering handles per active thread turn (in-loop injection for OpenAI/Anthropic; continuity handoff for ACP/CLI)
    pub active_run_steering: RwLock<HashMap<String, ActiveRunSteering>>,
    /// Live mid-turn same-turn `ask_user` prompts keyed by thread_id -> (prompt, oneshot responder)
    pub pending_inputs: RwLock<HashMap<String, (PendingUserInput, tokio::sync::oneshot::Sender<String>)>>,
    /// Whose turn it is to ask in a chat. It shows one question at a time.
    pub question_turns: std::sync::Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    pub unsaved: std::sync::Mutex<Vec<crate::unsaved::UnsavedReply>>,
    /// Single multiplexed broadcast channel backing GET /api/events/ws (eliminates HTTP/1.1 6-socket SSE starvation!)
    pub events_tx: tokio::sync::broadcast::Sender<Arc<serde_json::Value>>,
    /// Live Tokio AbortHandles per running subagent lane so users can Stop/Cancel cleanly!
    pub running_lanes: RwLock<HashMap<String, RunningLane>>,
    /// Automations whose run is being started right now
    pub starting_automations: RwLock<HashSet<String>>,
    /// Threads whose reply has ended and whose queue goes out in a moment
    pub sending_queues: RwLock<HashSet<String>>,
    /// Runs the built-in browser
    pub browser: Arc<BrowserController>,
    /// Sees and controls desktops
    pub computer: Arc<ComputerController>,
    /// Unified Imported MCP Server Manager (T3 + Claude + Codex + Cursor)
    pub mcp: Arc<McpManager>,
    /// Secure macOS Keychain secret prompt & vault coordinator
    pub keychain_hub: Arc<crate::keychain_vault::KeychainPromptHub>,
    /// macOS Aqua / WindowServer & Security.framework (`OSStatus -26276`) health monitor
    pub aqua_health: Arc<crate::aqua_health::AquaSessionHealth>,
    pub alerts: Arc<crate::alerts::Alerts>,
    pub visuals: crate::thread_prompt::Visuals,
    pub away: crate::away::Aways,
    pub going_on: crate::going_on::GoingOn,
    pub compaction: crate::compaction::CompactionState,
    /// What leaders still have to hear of their threads.
    pub leading: crate::leading::Leading,
    /// Which of the owner's other devices may use this computer.
    pub devices: Arc<crate::devices::Devices>,
    /// The website that may use this computer, once it is paired.
    pub web: Arc<crate::web_pairing::WebPairingStore>,
    /// What agents hear with the next message of their chat, because nobody was at work when it happened.
    pub to_tell: Mutex<HashMap<String, Vec<String>>>,
    /// Lazy per-workspace LSP diagnostics bridge.
    pub lsp: Arc<crate::lsp::LspManager>,
    /// The small chat over other apps.
    pub show: crate::show::Show,
}

/// Held while the copy of a chat's running turn is written or removed, so that none is written after its turn has ended.
fn copies_of_turns(thread_id: &str) -> std::sync::MutexGuard<'static, ()> {
    static TURNS: [Mutex<()>; 64] = [const { Mutex::new(()) }; 64];
    let mut hasher = std::hash::DefaultHasher::new();
    std::hash::Hash::hash(thread_id, &mut hasher);
    TURNS[(std::hash::Hasher::finish(&hasher) % 64) as usize].lock().unwrap_or_else(|e| e.into_inner())
}

impl CachedPayload {
    /// Whether it can be given to someone who asked at `asked`, when `version` was the newest: nothing changed since, or it was
    /// put together after they asked. So those who ask at once share one, and nobody gets what was before their own change.
    pub fn answers(&self, asked: std::time::Instant, version: (u64, u64, u64, u64)) -> bool {
        self.version == version || self.began >= asked
    }
}

impl AppState {
    /// Composite version tuple across SQLite writes, live RAM state (including helper activity labels),
    /// git diff cache, and user settings.
    pub fn read_version(&self) -> (u64, u64, u64, u64) {
        (
            self.store.data_version(),
            self.ui_version.load(Ordering::Acquire).wrapping_add(self.store.activity_version()),
            crate::git_diff::diff_stats_version(),
            nb_core::settings::settings_version(),
        )
    }

    /// True while a heavy concurrent burst (≥8 simultaneous chats/subagents) is active, enabling
    /// 150ms singleflight coalescing for background UI polling while keeping idle reads 0ms-fresh.
    pub fn under_heavy_load(&self) -> bool {
        self.active_runs.read().expect("active_runs lock").len() + self.running_lanes.read().expect("running_lanes lock").len() >= 8
    }

    pub fn bump_ui_version(&self) {
        self.ui_version.fetch_add(1, Ordering::Release);
    }

    /// An open question outranks work that goes on beside it, such as the reply of the agent whose helper asked.
    pub fn set_thread_activity(&self, thread_id: &str, status: &str, detail: impl Into<String>) {
        if status == "working" && self.pending_inputs.read().expect("pending_inputs lock").contains_key(thread_id) {
            return;
        }
        let detail = detail.into();
        let now = (status.to_string(), detail.clone());
        let before = {
            let mut live = self.live_threads.write().expect("live_threads lock");
            let before = live.insert(thread_id.to_string(), now.clone());
            if before.as_ref() != Some(&now) {
                self.bump_ui_version();
                self.tell_activity(thread_id, Some(&now));
            }
            before
        };
        crate::organize::activity_changed(self, thread_id, before.as_ref().map(|(status, _)| status.as_str()), status, &detail);
    }

    /// Puts back what a thread showed before `shown`, unless something else is shown by now: it was stopped, say.
    pub fn put_back_thread_activity(&self, thread_id: &str, shown: &str, before: Option<(String, String)>) {
        {
            let mut live = self.live_threads.write().expect("live_threads lock");
            if live.get(thread_id).is_none_or(|(_, detail)| detail != shown) {
                return;
            }
            match &before {
                Some(before) => live.insert(thread_id.to_string(), before.clone()),
                None => live.remove(thread_id),
            };
            self.bump_ui_version();
            self.tell_activity(thread_id, before.as_ref());
        }
        if let Some((status, detail)) = before {
            crate::organize::activity_changed(self, thread_id, Some("working"), &status, &detail);
        }
    }

    /// Every window has all threads in its list. Call this while the lock is held, so that the last one told is what holds.
    fn tell_activity(&self, thread_id: &str, now: Option<&(String, String)>) {
        let (status, detail) = (now.map(|(status, _)| status), now.map(|(_, detail)| detail));
        // An older page takes an event that comes with a thread for a part of its turn, and would show one that has ended.
        self.emit_ws_event("", "", serde_json::json!({ "type": "activity", "of": thread_id, "status": status, "detail": detail }));
    }

    pub fn clear_thread_activity(&self, thread_id: &str) {
        let before = {
            let mut live = self.live_threads.write().expect("live_threads lock");
            let before = live.remove(thread_id);
            if before.is_some() {
                self.bump_ui_version();
                self.tell_activity(thread_id, None);
            }
            before
        };
        if before.is_some_and(|(status, _)| status != "working") {
            crate::organize::remember_unread(self, thread_id, None);
        }
    }

    /// Updates in-memory live activity detail for a running lane without writing to SQLite.
    pub fn set_live_lane_activity(&self, lane_id: &str, detail: impl Into<String>) {
        let detail = detail.into();
        self.store.set_live_lane_activity(lane_id, detail.clone());
        self.live_lane_activity.write().expect("live_lane_activity lock").insert(lane_id.to_string(), detail);
    }

    /// Like `put_back_thread_activity`, for a lane.
    pub fn put_back_lane_activity(&self, lane_id: &str, shown: &str, before: Option<String>) {
        let mut live = self.live_lane_activity.write().expect("live_lane_activity lock");
        if live.get(lane_id).is_none_or(|detail| detail != shown) {
            return;
        }
        match before {
            Some(before) => {
                self.store.set_live_lane_activity(lane_id, before.clone());
                live.insert(lane_id.to_string(), before);
            }
            None => {
                self.store.clear_live_lane_activity(lane_id);
                live.remove(lane_id);
            }
        }
    }

    /// Removes in-memory live activity detail when a lane settles and wakes any waiting callers.
    pub fn clear_live_lane_activity(&self, lane_id: &str) {
        self.store.clear_live_lane_activity(lane_id);
        self.live_lane_activity.write().expect("live_lane_activity lock").remove(lane_id);
        self.lane_settled.notify_waiters();
    }

    /// Overlays live in-memory activity onto a lane loaded from SQLite if it is still running.
    pub fn overlay_lane_activity(&self, lane: &mut SubagentLane) {
        if lane.status == "running"
            && let Some(detail) = self.live_lane_activity.read().expect("live_lane_activity lock").get(&lane.id)
        {
            lane.activity_detail = Some(detail.clone());
        }
    }

    /// Lightweight helper for `tell_of_helpers` — clones only recent tool call metadata, never the full 150 KB turn text.
    fn active_run_tools_brief(&self, thread_id: &str) -> Vec<(String, String, i64, Option<i64>)> {
        let slot = self.active_runs.read().expect("active_runs lock").get(thread_id).cloned();
        let Some(slot) = slot else { return Vec::new() };
        let run = slot.read().expect("active_run lock");
        if run.finishing {
            return Vec::new();
        }
        run.tools.iter().map(|t| (t.name.clone(), t.arguments.clone(), t.started_at_ms, t.duration_ms)).collect()
    }

    /// Claims the thread for one turn. Every turn starts here, so two sends can never run side by
    /// side. `None` while another turn has the thread.
    pub fn begin_run(&self, thread_id: &str, provider_id: &str, model: &str) -> Option<u64> {
        let mut runs = self.active_runs.write().expect("active_runs lock");
        if runs.contains_key(thread_id) {
            return None;
        }
        let run_id = self.run_seq.fetch_add(1, Ordering::Relaxed) + 1;
        nb_providers::outside_tools::asks_again(thread_id);
        runs.insert(
            thread_id.to_string(),
            Arc::new(RwLock::new(ActiveRunSnapshot {
                run_id,
                thread_id: thread_id.to_string(),
                started_at_ms: Utc::now().timestamp_millis(),
                provider_id: provider_id.to_string(),
                model: model.to_string(),
                ..Default::default()
            })),
        );
        self.bump_ui_version();
        Some(run_id)
    }

    pub fn is_busy(&self, thread_id: &str) -> bool {
        self.active_runs.read().expect("active_runs lock").contains_key(thread_id)
    }

    /// Whether a turn has the thread, and not only a `ThreadHold`.
    pub fn turn_runs(&self, thread_id: &str) -> bool {
        let slot = self.active_runs.read().expect("active_runs lock").get(thread_id).cloned();
        slot.is_some_and(|s| !s.read().expect("active_run lock").provider_id.is_empty())
    }

    pub fn any_busy(&self) -> bool {
        !self.active_runs.read().expect("active_runs lock").is_empty()
    }

    pub fn is_current_run(&self, thread_id: &str, run_id: u64) -> bool {
        let slot = self.active_runs.read().expect("active_runs lock").get(thread_id).cloned();
        slot.is_some_and(|s| s.read().expect("active_run lock").run_id == run_id)
    }

    /// Waits until the chat has no open question. Hold what it returns until yours is closed.
    pub async fn question_turn(&self, thread_id: &str) -> OwnedMutexGuard<()> {
        let turn = {
            let mut map = self.question_turns.lock().expect("question turns lock");
            if map.len() > 256 {
                map.retain(|_, lock| Arc::strong_count(lock) > 1);
            }
            map.entry(thread_id.into()).or_default().clone()
        };
        turn.lock_owned().await
    }

    /// Registers a mid-turn `ask_user` prompt and returns a oneshot receiver so the model pauses
    /// cleanly in the SAME turn until the user replies inline.
    pub fn request_thread_input(
        &self,
        thread_id: &str,
        question: String,
        options: Vec<String>,
        placeholder: Option<String>,
    ) -> (PendingUserInput, tokio::sync::oneshot::Receiver<String>) {
        let now_ms = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);
        let prompt = PendingUserInput {
            request_id: new_id("inp"),
            thread_id: thread_id.to_string(),
            question,
            options,
            placeholder,
            created_at_ms: now_ms,
        };
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.pending_inputs.write().expect("pending_inputs lock").insert(thread_id.to_string(), (prompt.clone(), tx));
        if let Some(slot) = self.active_runs.read().expect("active_runs lock").get(thread_id).cloned() {
            slot.write().expect("active_run lock").pending_input = Some(prompt.clone());
        }
        self.bump_ui_version();
        (prompt, rx)
    }

    /// Hands the answer to whoever asked. `None` when that question is no longer open.
    pub fn resolve_thread_input(&self, thread_id: &str, request_id: Option<&str>, mut answer: String) -> Option<PendingUserInput> {
        let (prompt, sender) = self.take_question(thread_id, request_id)?;
        let heard = !sender.is_closed();
        // Before the answer goes out, because the next question of this chat can come right after it.
        self.question_closed(&prompt, heard.then_some(answer.as_str()));
        if heard {
            crate::activity::answered(self, thread_id, &prompt, &answer);
        }
        if nb_providers::permission::is_for_the_reply(&answer) {
            let inbox = self.get_run_steering(thread_id).map(|run| run.inbox);
            // Another agent's message can have come while the question was open.
            if inbox.is_some_and(|inbox| !inbox.lock().expect("steering inbox lock").allow_for_reply()) {
                answer = nb_providers::permission::ALLOW.into();
            }
        }
        sender.send(answer).ok()?;
        Some(prompt)
    }

    fn take_question(&self, thread_id: &str, request_id: Option<&str>) -> Option<(PendingUserInput, tokio::sync::oneshot::Sender<String>)> {
        let entry = {
            let mut guard = self.pending_inputs.write().expect("pending_inputs lock");
            let (open, _) = guard.get(thread_id)?;
            if request_id.is_some_and(|id| open.request_id != id) {
                return None;
            }
            guard.remove(thread_id)
        };
        if let Some(slot) = self.active_runs.read().expect("active_runs lock").get(thread_id).cloned() {
            slot.write().expect("active_run lock").pending_input = None;
        }
        if entry.is_some() {
            self.bump_ui_version();
        }
        entry
    }

    /// Takes a question off the page when nobody waits for its answer any more. A newer question on
    /// the same thread stays.
    pub fn close_question(&self, question: &PendingUserInput) {
        if self.take_question(&question.thread_id, Some(&question.request_id)).is_some() {
            self.question_closed(question, None);
        }
    }

    /// Tells every window. A question can also come from outside, in a chat where no reply is running, and then
    /// nothing goes on after it.
    fn question_closed(&self, question: &PendingUserInput, answer: Option<&str>) {
        let running = self.is_busy(&question.thread_id);
        if running {
            let detail = if answer.is_some() { "Continuing with your answer…" } else { "Continuing without an answer…" };
            self.set_thread_activity(&question.thread_id, "working", detail);
        } else {
            self.clear_thread_activity(&question.thread_id);
        }
        let Ok(Some(thread)) = self.store.get_thread(&question.thread_id) else {
            return;
        };
        let id = &question.request_id;
        let event = if running {
            // The conversation keeps the answer, except to "may I run this?", which the step itself shows.
            let message = answer.filter(|answer| !nb_providers::is_permission_choice(answer)).and_then(|answer| {
                self.save_answer(&thread, &question.question, &nb_providers::multimodal::answer_to(&question.options, answer))
                    .inspect_err(|e| tracing::error!("could not save an answer in {}: {e:#}", thread.id))
                    .ok()
            });
            let parts = message.as_ref().map(|answer| self.answer_read(answer));
            serde_json::json!({ "type": "user_input_resolved", "request_id": id, "message": message, "parts": parts })
        } else {
            serde_json::json!({ "type": "question_closed", "request_id": id })
        };
        self.emit_ws_event(&thread.id, &thread.project_id, event);
    }

    fn save_answer(&self, thread: &nb_core::Thread, question: &str, answer: &str) -> anyhow::Result<TimelineItem> {
        let message = TimelineItem {
            id: new_id("msg"),
            project_id: thread.project_id.clone(),
            epoch_id: self.store.get_active_epoch(&thread.project_id)?.id,
            thread_id: Some(thread.id.clone()),
            lane_id: None,
            role: "user".into(),
            content: answer.into(),
            metadata_json: serde_json::json!({ "kind": "answer", "question": question }).to_string(),
            tokens_in: 0,
            tokens_out: 0,
            cached_tokens: 0,
            provider_id: None,
            model: None,
            node: None,
            latency_ms: None,
            created_at: Utc::now(),
        };
        self.store.append_timeline(&message)?;
        Ok(message)
    }

    /// What a chat shows while a question from outside is open and no reply is running.
    pub fn question_without_run(&self, thread_id: &str) -> Option<ActiveRunSnapshot> {
        let question = self.pending_inputs.read().expect("pending_inputs lock").get(thread_id)?.0.clone();
        Some(ActiveRunSnapshot {
            thread_id: thread_id.into(),
            started_at_ms: question.created_at_ms,
            pending_input: Some(question),
            ..Default::default()
        })
    }

    pub fn record_active_event_for_run(&self, thread_id: &str, run_id: u64, ev: &StreamEvent) {
        let slot = self.active_runs.read().expect("active_runs lock").get(thread_id).cloned();
        let Some(slot) = slot else { return };
        if let StreamEvent::Error { code, message, .. } = ev {
            self.aqua_health.record_if_sec_trust_fault(code, message);
        }
        let mut run = slot.write().expect("active_run lock");
        if run.run_id == run_id {
            run.record(ev);
            // Text & reasoning deltas never appear in workspace_tree, projects, or activity_live;
            // only non-delta transitions bump global `ui_version` so caches stay hot during 200-chat streaming.
            if !matches!(ev, StreamEvent::TextDelta { .. } | StreamEvent::ReasoningDelta { .. }) {
                self.bump_ui_version();
            }
        }
    }

    /// Remembers how far the agent's own session is, at once, because a turn can end at any moment.
    pub fn reached(&self, thread_id: &str, run_id: u64, point: nb_providers::SessionPoint) {
        if let Some(slot) = self.active_runs.read().expect("active_runs lock").get(thread_id).cloned() {
            let mut run = slot.write().expect("active_run lock");
            if run.run_id == run_id {
                run.session = Some(point);
            }
        }
        self.save_running_turn(thread_id, run_id);
    }

    /// The model is done: closes the turn to Stop and steering, and returns what it has so far. `None`
    /// when the turn was stopped meanwhile. The thread stays claimed until `end_run`.
    pub fn claim_finish(&self, thread_id: &str, run_id: u64) -> Option<ActiveRunSnapshot> {
        let slot = self.active_runs.read().expect("active_runs lock").get(thread_id).cloned()?;
        let snapshot = {
            let mut run = slot.write().expect("active_run lock");
            if run.run_id != run_id || run.finishing {
                return None;
            }
            run.finishing = true;
            run.clone()
        };
        self.active_run_aborts.write().expect("active_run_aborts lock").remove(thread_id);
        self.end_steering(thread_id);
        self.bump_ui_version();
        Some(snapshot)
    }

    /// Closes the turn to steering. What the model never read goes to the queue, in the order it was sent.
    fn end_steering(&self, thread_id: &str) -> Option<ActiveRunSteering> {
        let steering = self.active_run_steering.write().expect("active_run_steering lock").remove(thread_id)?;
        let unread = steering.inbox.lock().expect("steering inbox lock").drain();
        for message in &unread {
            if message.from == MessageFrom::App {
                // It must not start a reply by itself.
                self.tell_later(thread_id, message.text.clone());
            } else if let Err(e) = self.store.requeue_steer(thread_id, &message.id, &message.text) {
                tracing::warn!("could not queue an unread message of thread {thread_id}: {e:#}");
            }
        }
        if !unread.is_empty()
            && let Ok(Some(thread)) = self.store.get_thread(thread_id)
        {
            self.emit_ws_event(thread_id, &thread.project_id, serde_json::json!({ "type": "queue_updated" }));
        }
        Some(steering)
    }

    /// Frees the thread for its next turn. Never holds `active_runs` across SQLite I/O.
    pub fn end_run(&self, thread_id: &str, run_id: u64) {
        let removed = {
            let mut runs = self.active_runs.write().expect("active_runs lock");
            if runs.get(thread_id).is_some_and(|s| s.read().expect("active_run lock").run_id == run_id) {
                runs.remove(thread_id).is_some()
            } else {
                false
            }
        };
        if removed {
            self.bump_ui_version();
            nb_providers::outside_tools::asks_again(thread_id);
            self.forget_running_turn(thread_id, run_id);
            self.browser.agent_left(thread_id);
        }
    }

    /// Cancels the turn and everything it runs, and returns what it has so far and what it was started with.
    /// `None` when nothing runs or the reply is already being saved.
    pub fn stop_run(&self, thread_id: &str) -> Option<(ActiveRunSnapshot, Option<ActiveRunSteering>)> {
        let snapshot = {
            let mut runs = self.active_runs.write().expect("active_runs lock");
            let slot = runs.get(thread_id)?.clone();
            {
                let mut run = slot.write().expect("active_run lock");
                if run.finishing {
                    run.stop_asked = true;
                    return None;
                }
            }
            let removed = runs.remove(thread_id)?;

            removed.read().expect("active_run lock").clone()
        };
        if let Some(handle) = self.active_run_aborts.write().expect("active_run_aborts lock").remove(thread_id) {
            handle.abort();
        }
        let steering = self.end_steering(thread_id);
        self.pending_inputs.write().expect("pending_inputs lock").remove(thread_id);
        self.bump_ui_version();
        self.forget_running_turn(thread_id, snapshot.run_id);
        self.browser.agent_left(thread_id);
        Some((snapshot, steering))
    }

    /// Whether stop came too late for the turn that is being saved.
    pub fn stop_was_asked(&self, thread_id: &str) -> bool {
        let slot = self.active_runs.read().expect("active_runs lock").get(thread_id).cloned();
        slot.is_some_and(|s| s.read().expect("active_run lock").stop_asked)
    }

    /// Serializes the active run snapshot for `thread_id` if `run_id` still owns it, without doing DB I/O.
    pub fn running_turn_snapshot(&self, thread_id: &str, run_id: u64) -> Option<String> {
        let slot = self.active_runs.read().expect("active_runs lock").get(thread_id).cloned()?;
        let run = slot.read().expect("active_run lock");
        (run.run_id == run_id).then(|| serde_json::to_string(&*run).ok()).flatten()
    }

    /// Copies the turn to the database, so a crash keeps what was written up to now.
    /// Serializes under per-thread read lock and performs SQLite I/O after releasing all locks.
    pub fn save_running_turn(&self, thread_id: &str, run_id: u64) {
        let _turn = copies_of_turns(thread_id);
        if let Some(snapshot) = self.running_turn_snapshot(thread_id, run_id) {
            let _ = self.store.save_running_turn(thread_id, &snapshot);
        }
    }

    /// The turn has ended, so a crash has nothing of it to keep. The next one may already have its own copy there.
    pub(crate) fn forget_running_turn(&self, thread_id: &str, run_id: u64) {
        let _turn = copies_of_turns(thread_id);
        let slot = self.active_runs.read().expect("active_runs lock").get(thread_id).cloned();
        if slot.is_none_or(|slot| slot.read().expect("active_run lock").run_id == run_id) {
            let _ = self.store.clear_running_turn(thread_id);
        }
    }

    /// Puts a backup in the place of all chats and returns the one made of the chats until now. `None` while a
    /// turn or subagent works on them; none can start meanwhile.
    pub fn restore_chats(&self, ready: ReadyBackup) -> anyhow::Result<Option<Backup>> {
        let runs = self.active_runs.write().expect("active_runs lock");
        let lanes = self.running_lanes.write().expect("running_lanes lock");
        if !runs.is_empty() || !lanes.is_empty() {
            return Ok(None);
        }
        let kept = self.store.restore(ready)?;
        self.store.forget_all_retries()?;
        self.live_threads.write().expect("live_threads lock").clear();
        self.live_lane_activity.write().expect("live_lane_activity lock").clear();
        self.bump_ui_version();
        Ok(Some(kept))
    }

    /// Ends every turn, subagent, agent browser and project action before the app goes away, so nothing works on unseen.
    /// The next start saves what the turns had written and marks the subagents for a retry.
    pub async fn shut_down(&self) {
        let (runs, ended): (Vec<(String, u64, Option<tokio::task::AbortHandle>)>, Vec<_>) = {
            let runs = self.active_runs.read().expect("active_runs lock");
            let turns = self.active_run_aborts.read().expect("active_run_aborts lock");
            let lanes = self.running_lanes.read().expect("running_lanes lock");
            let runs = runs.iter().map(|(id, slot)| (id.clone(), slot.read().expect("active_run lock").run_id, turns.get(id).cloned()));
            let aborts =
                turns.values().chain(lanes.values().map(|lane| &lane.task)).cloned().chain(crate::coding_agents::running()).collect();
            (runs.collect(), aborts)
        };
        // Each is saved right before it ends, because those that are still to come go on writing.
        for (thread_id, run_id, turn) in runs {
            self.save_running_turn(&thread_id, run_id);
            turn.iter().for_each(tokio::task::AbortHandle::abort);
        }
        ended.iter().for_each(tokio::task::AbortHandle::abort);
        self.save_what_waits();
        // Chrome writes down where its owner is signed in, which can take a moment.
        let browsers = tokio::time::timeout(Duration::from_secs(8), self.browser.shut_down());
        self.lsp.shut_down();
        let actions = crate::project_actions::end_all(self);
        let helpers = tokio::time::timeout(Duration::from_secs(2), nb_providers::end_all_background_work());
        let _ = tokio::join!(browsers, helpers, actions);
        for _ in 0..40 {
            if ended.iter().all(tokio::task::AbortHandle::is_finished) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let _ = tokio::time::timeout(Duration::from_secs(5), nb_providers::all_ended()).await;
        // Replies that were cut off have noted by now what they used.
        crate::metering::save_usage(&self.store);
    }

    /// How agents' tools ask the language servers.
    pub fn diagnostics_callback(&self) -> nb_providers::DiagnosticsFn {
        let lsp = self.lsp.clone();
        Arc::new(move |root, sandbox, path, after_write| {
            let lsp = lsp.clone();
            Box::pin(async move {
                match (path, after_write) {
                    // Little patience: the agent waits for this with every file it saves.
                    (Some(path), true) => lsp.new_problems(&root, sandbox, &path, Duration::from_secs(4)).await,
                    (path, _) => lsp.check(&root, sandbox, path.as_deref(), Duration::from_secs(60)).await,
                }
            })
        })
    }

    /// The turn running on a thread, as the page shows it.
    pub fn get_active_run(&self, thread_id: &str) -> Option<ActiveRunSnapshot> {
        let slot = self.active_runs.read().expect("active_runs lock").get(thread_id).cloned()?;
        let run = slot.read().expect("active_run lock");
        (!run.finishing).then(|| run.clone())
    }

    pub fn active_run_count(&self) -> usize {
        self.active_runs.read().expect("active_runs lock").len()
    }

    pub fn active_run_thread_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.active_runs.read().expect("active_runs lock").keys().cloned().collect();
        ids.sort();
        ids
    }

    /// Opens the turn to Stop and steering. `false` when it was stopped before it got this far.
    pub fn open_run(&self, thread_id: &str, run_id: u64, steering: ActiveRunSteering, handle: tokio::task::AbortHandle) -> bool {
        let runs = self.active_runs.read().expect("active_runs lock");
        if runs.get(thread_id).is_none_or(|s| s.read().expect("active_run lock").run_id != run_id) {
            return false;
        }
        self.active_run_aborts.write().expect("active_run_aborts lock").insert(thread_id.to_string(), handle);
        self.active_run_steering.write().expect("active_run_steering lock").insert(thread_id.to_string(), steering);
        true
    }

    pub fn get_run_steering(&self, thread_id: &str) -> Option<ActiveRunSteering> {
        self.active_run_steering.read().expect("active_run_steering lock").get(thread_id).cloned()
    }

    /// Saves a steering message and passes it to the model while it works. `false` when the turn just ended.
    pub fn push_steer(&self, thread_id: &str, message: &TimelineItem, from: MessageFrom) -> bool {
        self.add_to_run(thread_id, message, from, |inbox| {
            let text = crate::references::explained(&message.content);
            let text = crate::fleet_harness::next_to(inbox.added().map(|other| other.text.as_str()), text);
            inbox.push_from(from, &message.id, text);
        })
    }

    /// The same for something NB Code itself has to say, in other words than the conversation shows.
    pub fn push_note(&self, thread_id: &str, message: &TimelineItem, for_model: String) -> bool {
        self.add_to_run(thread_id, message, MessageFrom::App, |inbox| inbox.push_from(MessageFrom::App, &message.id, for_model))
    }

    /// Keeps something for the next message of this chat.
    pub fn tell_later(&self, thread_id: &str, text: String) {
        self.to_tell.lock().expect("to_tell lock").entry(thread_id.into()).or_default().push(text);
    }

    pub fn what_to_tell(&self, thread_id: &str) -> Vec<String> {
        self.to_tell.lock().expect("to_tell lock").remove(thread_id).unwrap_or_default()
    }

    /// Tells the agent at work something that the conversation shows already.
    pub fn tell_run(&self, thread_id: &str, text: String) {
        let Some(run) = self.get_run_steering(thread_id) else { return self.tell_later(thread_id, text) };
        let id = new_id("note");
        run.inbox.lock().expect("steering inbox lock").push_from(MessageFrom::App, &id, text);
        self.is_unread(thread_id, UnreadMessage { id, sent_at: Utc::now() });
    }

    fn add_to_run(&self, thread_id: &str, message: &TimelineItem, from: MessageFrom, add: impl FnOnce(&mut nb_providers::Inbox)) -> bool {
        let steering = self.active_run_steering.read().expect("active_run_steering lock");
        let Some(inbox) = steering.get(thread_id).map(|s| &s.inbox) else {
            return false;
        };
        if !inbox.lock().expect("steering inbox lock").lets_in(from) {
            return false;
        }
        // Both under the lock: a turn that ends moves what it never read from the conversation to the queue.
        if self.store.append_timeline(message).is_err() {
            return false;
        }
        add(&mut inbox.lock().expect("steering inbox lock"));
        drop(steering);
        self.is_unread(thread_id, UnreadMessage { id: message.id.clone(), sent_at: message.created_at });
        true
    }

    /// Remembers a message that the model of the running turn has yet to read.
    fn is_unread(&self, thread_id: &str, message: UnreadMessage) {
        if let Some(slot) = self.active_runs.read().expect("active_runs lock").get(thread_id).cloned() {
            slot.write().expect("active_run lock").unread.push(message);
        }
    }

    /// Takes a message out of the conversation that the agent at work has not read yet. `None` when it has.
    pub async fn take_back(&self, thread_id: &str, message_id: &str) -> anyhow::Result<Option<TimelineItem>> {
        let asked = {
            let steering = self.active_run_steering.read().expect("active_run_steering lock");
            let Some(run) = steering.get(thread_id) else { return Ok(None) };
            run.inbox.lock().expect("steering inbox lock").take_back(message_id)
        };
        let is_back = match asked {
            nb_providers::TakenBack::Now(back) => back,
            nb_providers::TakenBack::Asked(answer) => {
                matches!(tokio::time::timeout(Duration::from_secs(10), answer).await, Ok(Ok(true)))
            }
        };
        if !is_back {
            return Ok(None);
        }
        if let Some(slot) = self.active_runs.read().expect("active_runs lock").get(thread_id).cloned() {
            slot.write().expect("active_run lock").unread.retain(|message| message.id != message_id);
        }
        let message = self.store.take_out(thread_id, message_id)?;
        if let Some(message) = &message {
            let event = serde_json::json!({ "type": "message_taken_back", "id": message_id });
            self.emit_ws_event(thread_id, &message.project_id, event);
        }
        Ok(message)
    }

    /// The answer to a question reaches the model at once.
    pub fn answer_read(&self, answer: &TimelineItem) -> Vec<TimelineItem> {
        let thread_id = answer.thread_id.as_deref().unwrap_or_default();
        self.is_unread(thread_id, UnreadMessage { id: answer.id.clone(), sent_at: answer.created_at });
        self.messages_read(thread_id, &answer.project_id, usize::MAX)
    }

    /// The model has read the first `count` messages sent while it worked. What it wrote and did until then is saved above those
    /// messages, so the conversation keeps the order things happened in. Returns what was saved.
    pub fn messages_read(&self, thread_id: &str, project_id: &str, count: usize) -> Vec<TimelineItem> {
        let slot = match self.active_runs.read().expect("active_runs lock").get(thread_id).cloned() {
            Some(s) => s,
            None => return vec![],
        };
        let Ok(epoch) = self.store.get_active_epoch(project_id) else {
            return vec![];
        };
        // No copy of the turn is written until the part is in the conversation: it would have lost those words, and so would a crash.
        let _turn = copies_of_turns(thread_id);
        let (parts, moved, rest) = {
            let mut guard = slot.write().expect("active_run lock");
            let run = &mut *guard;
            if run.finishing {
                return vec![];
            }
            let count = count.min(run.unread.len());
            let Some(first) = run.unread.drain(..count).next() else {
                return vec![];
            };
            if !run.has_begun() {
                return vec![];
            }
            for step in run.tools.iter_mut().filter(|step| step.status == "running") {
                step.status = "done".into();
            }
            let steps = run.steps();
            let part = TimelineItem {
                id: new_id("msg"),
                project_id: project_id.to_string(),
                epoch_id: epoch.id,
                thread_id: Some(thread_id.to_string()),
                lane_id: None,
                role: "assistant".into(),
                content: match run.text.trim() {
                    "" => format!("Completed {steps} step{}.", if steps == 1 { "" } else { "s" }),
                    text => text.to_string(),
                },
                metadata_json: run.work(serde_json::json!({ "goes_on": true })),
                tokens_in: 0,
                tokens_out: 0,
                cached_tokens: 0,
                provider_id: Some(run.provider_id.clone()),
                model: Some(run.model.clone()),
                node: run.node.clone(),
                latency_ms: None,
                created_at: first.sent_at - TimeDelta::milliseconds(1),
            };
            // At once, because while it is saved the reply goes on, and Stop takes what is left of it.
            let parts = run.with_thoughts(part);
            let moved = run.take_part();
            (parts, moved, serde_json::to_string(run))
        };
        let saved = rest.map_err(Into::into).and_then(|rest| self.store.append_part(&parts, thread_id, &rest));
        if let Err(e) = saved {
            // It is back in the live reply and is saved with the rest.
            tracing::warn!("could not save the first part of a reply in {thread_id}: {e:#}");
            slot.write().expect("active_run lock").put_back(moved);
            return vec![];
        }
        parts
    }

    /// Every window loads its list, its status and its open thread again.
    pub fn list_changed(&self) {
        self.emit_ws_event("", "", serde_json::json!({ "type": "list_changed" }));
    }

    /// Open boards of this project load again.
    pub fn board_changed(&self, project_id: &str) {
        let event = serde_json::json!({ "type": "swarm_updated", "project_id": project_id });
        let _ = self.events_tx.send(Arc::new(serde_json::json!({ "project_id": project_id, "event": event })));
    }

    /// Puts a merge on the project's shared board, so agents that start later know of it.
    pub fn record_merge(
        &self,
        project_id: &str,
        by: &SwarmCaller,
        title: &str,
        merged: &thread_worktrees::ThreadWorktreeMergeResult,
        verified: bool,
    ) {
        // Work that was added on top of changes nobody has committed yet has no commit, only files.
        let commit = merged.merged_commit.as_deref().unwrap_or_default();
        if commit.is_empty() && merged.merged_files.is_empty() {
            return;
        }
        if let Err(e) = self.store.swarm_landed(project_id, by, title, commit, &merged.merged_files, title, verified) {
            tracing::warn!("could not put the merge {commit} on the board: {e:#}");
        }
        self.board_changed(project_id);
    }

    pub fn emit_ws_event(&self, thread_id: &str, project_id: &str, event: serde_json::Value) {
        self.bump_ui_version();
        let _ = self.events_tx.send(Arc::new(serde_json::json!({
            "thread_id": thread_id,
            "project_id": project_id,
            "event": event,
        })));
    }

    /// Adds a line to a conversation that is for the person and not for the model.
    pub fn say(&self, thread_id: &str, text: &str, details: serde_json::Value) {
        let Ok(Some(thread)) = self.store.get_thread(thread_id) else { return };
        let Ok(epoch) = self.store.get_active_epoch(&thread.project_id) else { return };
        let line = TimelineItem {
            id: new_id("msg"),
            project_id: thread.project_id.clone(),
            epoch_id: epoch.id,
            thread_id: Some(thread_id.into()),
            lane_id: None,
            role: "epoch_divider".into(),
            content: text.into(),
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
        if let Err(e) = self.store.append_timeline(&line) {
            tracing::warn!("a note could not be saved: {e}");
        }
        self.emit_ws_event(thread_id, &thread.project_id, serde_json::json!({ "type": "resync" }));
    }

    pub fn find_provider(&self, id: &str) -> Option<ProviderInstanceConfig> {
        self.providers.read().expect("providers lock").iter().find(|p| p.id == id).cloned()
    }

    /// Gracefully checkpoints every actively running chat & subagent lane right before an in-app
    /// update restart so the new NB Code daemon automatically resumes all work on boot with full
    /// session continuity.
    pub fn snapshot_and_pause_for_update(&self, target_version: &str) -> PendingUpdateResume {
        self.snapshot_and_pause_for_restart(target_version, None, None)
    }

    /// Gracefully checkpoints every actively running chat & subagent lane before a daemon restart
    /// (either an in-app update or an automatic macOS Aqua session self-heal respawn).
    pub fn snapshot_and_pause_for_restart(
        &self,
        target_version: &str,
        resume_reason: Option<&str>,
        reason_detail: Option<&str>,
    ) -> PendingUpdateResume {
        crate::leading::app_closes(self);
        let now_ms = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);
        let active_snaps: Vec<ActiveRunSnapshot> =
            self.active_runs.read().expect("active_runs lock").values().map(|slot| slot.read().expect("active_run lock").clone()).collect();

        let mut threads = Vec::new();
        for snap in active_snaps {
            // A reply that is being saved right now is finished and needs no resuming.
            let Some((snap, steering)) = self.stop_run(&snap.thread_id) else {
                continue;
            };
            if let Err(e) = crate::api::save_cut_off_reply(self, &snap) {
                tracing::warn!("could not save the reply so far of {}: {e:#}", snap.thread_id);
                // The next start tries again.
                let _ = serde_json::to_string(&snap).map(|snapshot| self.store.save_running_turn(&snap.thread_id, &snapshot));
            }
            let Ok(Some(thread)) = self.store.get_thread(&snap.thread_id) else {
                continue;
            };
            let provider_id = steering.as_ref().map(|s| s.persisted_provider_id.clone()).unwrap_or_else(|| thread.provider_id.clone());
            let model = steering.as_ref().map(|s| s.persisted_model.clone()).unwrap_or_else(|| thread.model.clone());
            let effort = steering.as_ref().map(|s| s.effort.clone()).unwrap_or_else(|| thread.effort.clone());
            let max_output_tokens = steering.as_ref().and_then(|s| s.max_output_tokens);
            let original_prompt = steering.map(|s| s.original_prompt).unwrap_or_default();

            let done: Vec<&str> = snap.tools.iter().filter(|t| t.status == "done").map(|t| t.name.as_str()).collect();
            let completed_tools = snap.older_steps.len() + done.len();
            let mut progress_parts = Vec::new();
            if !done.is_empty() {
                let newest = done[done.len().saturating_sub(10)..].join(", ");
                progress_parts.push(format!("Completed {completed_tools} tool call(s), last: {newest}"));
            }
            let text = snap.last_words();
            if !text.is_empty() {
                let tail = &text[text.char_indices().rev().nth(599).map_or(0, |(at, _)| at)..];
                progress_parts.push(format!("Partial response drafted before restart:\n{tail}"));
            }
            let progress_summary = progress_parts.join("\n");

            self.say_restart(&thread.id, target_version, resume_reason, reason_detail);

            threads.push(PendingResumeThread {
                thread_id: thread.id,
                project_id: thread.project_id,
                provider_id,
                model,
                effort,
                max_output_tokens,
                original_prompt,
                progress_summary,
                completed_tools,
            });
        }

        // An agent that waits for a build has nobody to wake it once the build is gone with the app.
        let waiting = nb_providers::threads_with_background_work().into_iter().filter_map(|id| self.store.get_thread(&id).ok().flatten());
        for thread in waiting {
            let left: Vec<String> = nb_providers::left_running(&thread.id).into_iter().map(|task| task.what).collect();
            if left.is_empty() {
                continue;
            }
            self.say_restart(&thread.id, target_version, resume_reason, reason_detail);
            threads.push(PendingResumeThread {
                project_id: thread.project_id,
                provider_id: thread.provider_id,
                model: thread.model,
                effort: thread.effort,
                thread_id: thread.id,
                max_output_tokens: None,
                original_prompt: String::new(),
                progress_summary: format!("The restart ended what you had left running in the background: {}", left.join("; ")),
                completed_tools: 0,
            });
        }

        let mut lanes = Vec::new();
        let lane_ids: Vec<String> = self.running_lanes.read().expect("running_lanes lock").keys().cloned().collect();
        if !lane_ids.is_empty()
            && let Ok(projects) = self.store.list_projects()
        {
            for proj in projects {
                if let Ok(proj_lanes) = self.store.list_lanes(&proj.id) {
                    for l in proj_lanes {
                        if lane_ids.contains(&l.id) {
                            lanes.push(PendingResumeLane { project_id: proj.id.clone(), lane_id: l.id.clone(), title: l.title.clone() });
                        }
                    }
                }
            }
            for lid in &lane_ids {
                if let Some(lane) = self.running_lanes.write().expect("running_lanes lock").remove(lid) {
                    lane.task.abort();
                }
            }
        }

        let manifest = PendingUpdateResume {
            target_version: target_version.to_string(),
            resume_reason: resume_reason.map(String::from),
            created_at_ms: now_ms,
            threads,
            lanes,
        };
        if !manifest.threads.is_empty() || !manifest.lanes.is_empty() {
            let dest = pending_update_resume_path();
            if let Some(parent) = dest.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let tmp = dest.with_extension("json.tmp");
            // It holds what people asked for, so only they may read it.
            use std::io::Write;
            let mut private = std::fs::OpenOptions::new();
            private.write(true).create(true).truncate(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut private, 0o600);
            if let Ok(body) = serde_json::to_string_pretty(&manifest)
                && private.open(&tmp).and_then(|mut file| file.write_all(body.as_bytes())).is_ok()
            {
                let _ = std::fs::rename(&tmp, &dest);
            }
        }
        manifest
    }

    /// Tells a thread that its work goes on after the restart.
    fn say_restart(&self, thread_id: &str, target_version: &str, resume_reason: Option<&str>, reason_detail: Option<&str>) {
        let (kind, note, now) = if resume_reason == Some("aqua_session_heal") {
            ("aqua_heal_checkpoint", "NB Code restarts to get its connections back. The work goes on right after.", "Restarting NB Code…")
        } else {
            ("update_checkpoint", "NB Code is being updated. The work goes on right after.", "Updating NB Code…")
        };
        self.say(thread_id, note, serde_json::json!({ "kind": kind, "target_version": target_version, "reason": reason_detail }));
        self.set_thread_activity(thread_id, "working", now);
    }

    pub fn profile_for(&self, role: AgentRole) -> AgentProfile {
        self.roster.iter().find(|a| a.role == role).cloned().unwrap_or_else(|| self.roster[0].clone())
    }
}

/// Keeps new turns off a thread while its files are moved around underneath it. Messages sent
/// meanwhile are queued and go out when this ends, unless older ones were already being held back.
pub struct ThreadHold {
    state: Arc<AppState>,
    thread_id: String,
    run_id: u64,
    queue_was_empty: bool,
}

impl ThreadHold {
    /// `None` while a turn runs.
    pub fn take(state: &Arc<AppState>, thread_id: &str) -> Option<Self> {
        let run_id = state.begin_run(thread_id, "", "")?;
        state.claim_finish(thread_id, run_id);
        let queued = state
            .store
            .get_thread(thread_id)
            .ok()
            .flatten()
            .and_then(|t| state.store.list_queued_thoughts_for_thread(&t.project_id, thread_id).ok());
        Some(Self { state: state.clone(), thread_id: thread_id.into(), run_id, queue_was_empty: queued.is_some_and(|q| q.is_empty()) })
    }
}

impl Drop for ThreadHold {
    fn drop(&mut self) {
        self.state.end_run(&self.thread_id, self.run_id);
        if self.queue_was_empty {
            crate::api::send_queued_later(self.state.clone(), self.thread_id.clone());
        }
    }
}

/// Closes a question when whoever asked it stops waiting: answered, timed out or cut off.
pub struct OpenQuestion {
    pub state: Arc<AppState>,
    pub prompt: PendingUserInput,
}

impl Drop for OpenQuestion {
    fn drop(&mut self) {
        self.state.close_question(&self.prompt);
    }
}

/// Runs a proactive Sweep for a project: scans Git/Repowise/Obsidian/Doctor, stores new Findings,
/// and if the project's policy is `AutoBounded`, dispatches safe read-only Scout/Verifier lanes.
pub async fn run_project_sweep(state: Arc<AppState>, project_id: &str) -> anyhow::Result<ProjectRadar> {
    let project = state.store.get_project(project_id)?.ok_or_else(|| anyhow::anyhow!("project not found"))?;
    let radar = scan_project_radar(&project, state.obsidian.as_ref(), &state.repowise, &|cmd| {
        crate::in_sandbox::of_project(&state.store, &project).apply(cmd)
    })
    .await;

    for f in &radar.detected_findings {
        let _ = state.store.upsert_finding(f);
    }

    // Only dispatch strictly read-only Scout sweeps when a project is explicitly set to AutoBounded
    // (never unsolicited mutating/approval-trapping Builder/Verifier runs!).
    if project.autonomy_policy.allows_mutating_shell() {
        let existing_lanes = state.store.list_lanes(&project.id).unwrap_or_default();
        let active_count = existing_lanes.iter().filter(|l| l.status == "running" || l.status == "queued").count();
        if active_count < 1 {
            let open_findings = state.store.list_findings(&project.id).unwrap_or_default();
            for finding in open_findings.into_iter().filter(|f| f.status == "open" && f.suggested_role == AgentRole::Scout).take(1) {
                if let Ok(lane) = spawn_subagent_lane(
                    state.clone(),
                    &project.id,
                    None,
                    None,
                    finding.suggested_role,
                    finding.title.clone(),
                    finding.suggested_prompt.clone(),
                    None,
                    None,
                    None,
                    vec![],
                )
                .await
                {
                    let _ = state.store.update_finding_status(&finding.id, "dispatched", Some(&lane.id));
                }
            }
        }
    }

    Ok(radar)
}

/// Spawns a bounded Subagent Lane for an agent (with its own git worktree and checks if wanted)
/// and folds a compact `LaneReceipt` back into its exact parent (Master/Task thread for depth 0,
/// or parent Lead Subagent for depth 1) when done.
#[allow(clippy::too_many_arguments)]
pub async fn spawn_subagent_lane(
    state: Arc<AppState>,
    project_id: &str,
    parent_thread_id: Option<String>,
    parent_lane_id: Option<String>,
    role: AgentRole,
    title: String,
    prompt: String,
    provider_override: Option<String>,
    model_override: Option<String>,
    effort_override: Option<String>,
    gates: Vec<AcceptanceGate>,
) -> anyhow::Result<SubagentLane> {
    spawn_lane(
        state,
        project_id,
        parent_thread_id,
        parent_lane_id,
        role,
        title,
        prompt,
        provider_override,
        model_override,
        effort_override,
        gates,
        None,
        true,
        None,
    )
    .await
}

/// The same, as a task of a named agent when there is a `member`, and for the person when it isn't `by_agent`.
#[allow(clippy::too_many_arguments)]
pub async fn spawn_lane(
    state: Arc<AppState>,
    project_id: &str,
    parent_thread_id: Option<String>,
    parent_lane_id: Option<String>,
    role: AgentRole,
    title: String,
    prompt: String,
    provider_override: Option<String>,
    model_override: Option<String>,
    effort_override: Option<String>,
    mut gates: Vec<AcceptanceGate>,
    member: Option<&nb_core::CrewMember>,
    by_agent: bool,
    loop_reservation: Option<String>,
) -> anyhow::Result<SubagentLane> {
    let project = state.store.get_project(project_id)?.ok_or_else(|| anyhow::anyhow!("project not found"))?;
    let epoch = state.store.get_active_epoch(&project.id)?;

    // An agent can't hand work on too deep, or to one with more rights than its own.
    let is_asked_for = parent_thread_id.is_some() || parent_lane_id.is_some();
    let (depth, inherited_thread_id) = if let Some(ref plid) = parent_lane_id {
        let parent_lane = state.store.get_lane(plid)?.ok_or_else(|| anyhow::anyhow!("parent lane `{plid}` not found"))?;
        if parent_lane.project_id != project.id {
            anyhow::bail!("Parent lane `{plid}` belongs to another project");
        }
        let next_depth = parent_lane.depth.saturating_add(1);
        if next_depth >= MAX_SUBAGENT_DEPTH {
            anyhow::bail!(
                "Lane refused: max subagent nesting depth ({MAX_SUBAGENT_DEPTH}) reached; depth-{} helpers must execute directly without delegating further.",
                parent_lane.depth
            );
        }
        if !role_can_lead_subagents(parent_lane.agent_role) {
            anyhow::bail!("Role `{}` cannot spawn child subagents.", parent_lane.agent_role.as_str());
        }
        if !is_child_role_allowed(parent_lane.agent_role, role) {
            anyhow::bail!("`{}` lead subagent cannot escalate privilege to spawn `{}`.", parent_lane.agent_role.as_str(), role.as_str());
        }
        (next_depth, parent_lane.parent_thread_id.or(parent_thread_id))
    } else {
        (0u8, parent_thread_id)
    };

    let resolved_parent_thread = inherited_thread_id.or_else(|| {
        // A loop lives independently of any master, even when the project has one.
        if loop_reservation.is_some() {
            return None;
        }
        state
            .store
            .list_threads(&project.id, false)
            .ok()
            .and_then(|ts| ts.into_iter().find(|t| t.kind == nb_core::ThreadKind::Master))
            .map(|t| t.id)
    });

    let parent = resolved_parent_thread.as_deref().map(|id| state.store.get_thread(id)).transpose()?.flatten();
    crate::environments::may_have_helper(&state, &project.id, parent.as_ref(), by_agent)?;

    let profile = state.profile_for(role);
    let user_cfg = nb_core::load_user_settings();
    let gov = &user_cfg.model_governance;
    let is_auto = leaves_the_choice(provider_override.as_deref(), model_override.as_deref());
    let chat = resolved_parent_thread.as_deref();
    let (provider, model) = if loop_reservation.is_some() || chat.is_some_and(|id| id.starts_with("thr_loop_")) {
        if is_auto && chat.is_some_and(|id| is_from_strangers(&state, id)) {
            anyhow::bail!("Select a frontier provider before sharing work from another author.");
        }
        crate::loops::routing::route(
            &state,
            gov,
            project_id,
            role,
            loop_reservation.is_some() && !by_agent,
            (provider_override.as_deref(), model_override.as_deref()),
            &[],
        )
        .await?
    } else {
        route_for(&state, &project, &profile, gov, chat, provider_override, model_override, member).await?
    };
    let effort = gov.resolve_effort(effort_override.as_deref().unwrap_or(&profile.default_effort));

    // Atomic per-project admission & reservation: holds a per-project mutex across the single indexed
    // active-lanes read and in-flight reservation insert, deduplicating by `lane_id` so a lane that
    // commits to SQLite and releases its reservation can never slip through a TOCTOU window.
    // Slow `helper_copy::prepare()` and WAL writes stay outside the mutex so projects and spawns run in parallel.
    #[derive(Clone, PartialEq, Eq, Hash)]
    struct LaneReservation {
        id: String,
        parent_thread_id: Option<String>,
        parent_lane_id: Option<String>,
        crew_id: Option<String>,
        title_lower: String,
    }
    type ProjectInflight = Arc<Mutex<Vec<LaneReservation>>>;
    static PROJECT_INFLIGHT_SPAWNS: std::sync::LazyLock<Mutex<HashMap<String, ProjectInflight>>> = std::sync::LazyLock::new(Mutex::default);
    struct ReservationGuard {
        bucket: ProjectInflight,
        id: String,
    }
    impl Drop for ReservationGuard {
        fn drop(&mut self) {
            self.bucket.lock().unwrap_or_else(|e| e.into_inner()).retain(|r| r.id != self.id);
        }
    }

    let max_concurrent = user_cfg.harness.helpers_at_once();
    // An agent that starts helpers without end stops here, however much memory there is. A high number is a choice.
    let per_parent_cap = MAX_ACTIVE_CHILDREN_PER_PARENT.max(user_cfg.harness.most_helpers.unwrap_or(0).min(max_concurrent) / 8);
    let trimmed_title = title.trim().to_string();
    let title_lower = trimmed_title.to_lowercase();
    let crew_id = member.map(|member| member.id.clone());
    let lane_id = loop_reservation.unwrap_or_else(|| new_id("lane"));

    let project_bucket = {
        let mut map = PROJECT_INFLIGHT_SPAWNS.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(project.id.clone()).or_insert_with(|| Arc::new(Mutex::new(Vec::new()))).clone()
    };

    let _reservation_guard = {
        let mut inflight = project_bucket.lock().unwrap_or_else(|e| e.into_inner());
        // Read DB INSIDE the per-project admission lock so any spawn that already committed and dropped
        // its reservation is guaranteed visible in SQLite WAL, while any spawn still in-flight is in `inflight`.
        let db_active = state.store.active_lanes_for_admission(&project.id)?;
        let db_ids: HashSet<&str> = db_active.iter().map(|(id, _, _, _, _)| id.as_str()).collect();
        let inflight_only: Vec<&LaneReservation> = inflight.iter().filter(|r| !db_ids.contains(r.id.as_str())).collect();

        let project_active = db_active.len() + inflight_only.len();
        if project_active >= max_concurrent {
            anyhow::bail!(
                "Concurrency cap reached: {project_active}/{max_concurrent} active subagent lanes in this project. Call `wait_subagents` first."
            );
        }

        let is_same_parent = |ptid: Option<&str>, plid: Option<&str>| {
            plid == parent_lane_id.as_deref() && (parent_lane_id.is_some() || ptid == resolved_parent_thread.as_deref())
        };
        let db_siblings: Vec<&(String, Option<String>, Option<String>, Option<String>, String)> =
            db_active.iter().filter(|(_, ptid, plid, _, _)| is_same_parent(ptid.as_deref(), plid.as_deref())).collect();
        let inflight_siblings: Vec<&LaneReservation> =
            inflight_only.iter().copied().filter(|r| is_same_parent(r.parent_thread_id.as_deref(), r.parent_lane_id.as_deref())).collect();

        let sibling_count = db_siblings.len() + inflight_siblings.len();
        if sibling_count >= per_parent_cap {
            anyhow::bail!(
                "Per-parent fanout cap reached ({per_parent_cap} active child subagents). Call `wait_subagents` before spawning more."
            );
        }
        if let Some((dup_id, _, _, _, dup_title)) =
            db_siblings.iter().find(|(_, _, _, cid, t)| *cid == crew_id && t.trim().eq_ignore_ascii_case(&trimmed_title))
        {
            anyhow::bail!(
                "An active child subagent titled `{}` (`{}`) is already running. Call `wait_subagents` instead of spawning a duplicate.",
                dup_title,
                dup_id
            );
        }
        if let Some(dup) = inflight_siblings.iter().find(|r| r.crew_id == crew_id && r.title_lower == title_lower) {
            anyhow::bail!(
                "An active child subagent titled `{}` (`{}`) is already running. Call `wait_subagents` instead of spawning a duplicate.",
                trimmed_title,
                dup.id
            );
        }
        inflight.push(LaneReservation {
            id: lane_id.clone(),
            parent_thread_id: resolved_parent_thread.clone(),
            parent_lane_id: parent_lane_id.clone(),
            crew_id: crew_id.clone(),
            title_lower,
        });
        ReservationGuard { bucket: project_bucket.clone(), id: lane_id.clone() }
    };

    if profile.capabilities.requires_evidence_gate && gates.is_empty() && role == AgentRole::Reviewer {
        gates.push(helper_work::check("Verdict", helper_work::VERDICT, None));
    }

    let now = Utc::now();
    let mut lane = SubagentLane {
        id: lane_id,
        project_id: project.id.clone(),
        parent_epoch_id: epoch.id.clone(),
        parent_thread_id: resolved_parent_thread,
        parent_lane_id: parent_lane_id.clone(),
        depth,
        crew_id,
        // Work that no chat asked for is the person's. It is shown in the Master chat, whose agent isn't woken for it.
        by_agent: by_agent && is_asked_for,
        agent_role: role,
        title: title.clone(),
        prompt: prompt.clone(),
        provider_id: provider.id.clone(),
        model: model.clone(),
        effort: effort.clone(),
        worktree_path: None,
        branch: None,
        start_commit: None,
        start_tree: None,
        status: "running".into(),
        activity_detail: Some("Starting…".into()),
        gates: gates.clone(),
        receipt: None,
        created_at: now,
        updated_at: now,
    };
    // A read-only review of a returned task uses that task's slot even at capacity one.
    let review = if by_agent && role == AgentRole::Reviewer && parent_lane_id.is_none() {
        state.store.reserve_task_review(project_id, lane.parent_thread_id.as_deref().unwrap_or_default(), &title)?
    } else {
        None
    };
    let slot = if review.is_some() {
        review
    } else if by_agent {
        state.store.mission_slot(project_id, parent_lane_id.as_deref().or(lane.parent_thread_id.as_deref()), &title).await?
    } else {
        None
    };
    helper_copy::prepare(&state, &project, &mut lane).await?;
    // Persist prompt + lane + auto_route via the group-commit WAL writer (batches bursts of up to
    // 64 concurrent subagent spawns into ONE SQLite transaction without spawning blocking threads).
    let prompt_item = lane_prompt(&lane, epoch.id.clone(), prompt);
    // Whoever asks for it can be stopped while it is saved. What was saved would then be at work for good, with nobody who
    // does it. So this goes on without them.
    let (wanted, _asks) = tokio::sync::oneshot::channel::<()>();
    let starts = tokio::spawn(async move {
        state.store.create_lane_with_prompt_and_route_async(lane.clone(), prompt_item, is_auto).await?;
        if let Some(slot) = slot {
            slot.bind(&lane.id)?;
            state.board_changed(&lane.project_id);
        }
        drop(_reservation_guard);
        state.set_live_lane_activity(&lane.id, "Starting…");
        state.emit_ws_event(
            lane.parent_thread_id.as_deref().unwrap_or(""),
            &lane.project_id,
            serde_json::json!({
                "type": "lane_updated",
                "lane_id": lane.id,
                "status": "running",
                "live_activity": "Starting…",
                "title": lane.title,
                "agent_role": lane.agent_role.as_str(),
                "provider_id": lane.provider_id,
                "model": lane.model,
            }),
        );
        // Run the subagent asynchronously in background and register its AbortHandle for Stop/Cancel!
        launch_lane_task(state.clone(), project, epoch.id, lane.clone(), profile, provider, true);
        // Stop ends the helpers it finds, and may have looked before this one was there.
        let chat_is_stopped = lane.by_agent && lane.parent_thread_id.as_deref().is_some_and(|id| crate::api::is_stopped(&state, id));
        let is_cancelled = || state.store.get_lane(&lane.id).ok().flatten().is_some_and(|lane| lane.status == "cancelled");
        if wanted.is_closed() || chat_is_stopped || is_cancelled() {
            cancel_subagent_lane_cascade(&state, &lane.id)?;
            anyhow::bail!("It was stopped before it began.");
        }
        Ok(lane)
    });
    starts.await.context("NB Code made a mistake while it started the helper")?
}

fn lane_prompt(lane: &SubagentLane, epoch_id: String, content: String) -> TimelineItem {
    TimelineItem {
        id: new_id("msg"),
        project_id: lane.project_id.clone(),
        epoch_id,
        thread_id: None,
        lane_id: Some(lane.id.clone()),
        role: "user".into(),
        content,
        metadata_json: "{}".into(),
        tokens_in: 0,
        tokens_out: 0,
        cached_tokens: 0,
        provider_id: Some(lane.provider_id.clone()),
        model: Some(lane.model.clone()),
        node: None,
        latency_ms: None,
        created_at: Utc::now(),
    }
}

/// Nobody talks to one computer of the cluster: the cluster decides which one does the work.
fn canonical_provider(id: &str) -> &str {
    match id {
        id if nb_core::fleet().is_local_alias(id) => "fleet-local",
        "trustedrouter" => "fleet-trustedrouter",
        id => id,
    }
}

/// Whether NB Code chooses what the work runs on. Only then may it change that later: a provider or a model that somebody
/// named stays, and the work waits until it has room again.
fn leaves_the_choice(provider: Option<&str>, model: Option<&str>) -> bool {
    let given = |value: Option<&str>| value.map(str::trim).filter(|value| !value.is_empty() && *value != AUTO).map(String::from);
    match given(provider).as_deref() {
        // Chats that let NB Code choose. The model that is saved with them is not used.
        Some("frontier-orchestrator" | "persistent-orchestrator") => true,
        Some(_) => false,
        None => given(model).is_none(),
    }
}

/// Whether another provider may take over a helper's work. Never when a stranger asked for it or wrote what it reads.
fn may_change_provider(state: &AppState, lane: &SubagentLane) -> bool {
    state.store.lane_is_auto_routed(&lane.id).unwrap_or(false) && is_own_work(state, lane)
}

fn is_own_work(state: &AppState, lane: &SubagentLane) -> bool {
    let folder = lane.worktree_path.as_deref().unwrap_or_default();
    memory_api::whose_work(state, lane.parent_thread_id.as_deref(), folder) == memory_api::Work::Own
}

// Also guard the actual launch, including old reservations and resumed helpers.
pub(crate) fn loop_provider_allowed(provider: &ProviderInstanceConfig, model: &str) -> bool {
    let normalized = model.trim().to_ascii_lowercase();
    let model = normalized.as_str();
    !matches!(model, "" | "auto" | "open-router" | "fleet-local")
        && provider.enabled
        && provider.provider_tier == "frontier"
        && !provider.is_open_weight
        && !matches!(
            canonical_provider(&provider.id),
            "fleet-local" | "fleet-trustedrouter" | "persistent-orchestrator" | "frontier-orchestrator"
        )
        && !model.starts_with("local-")
        && !nb_core::fleet().is_local_alias(model)
}

/// The provider and the model for new work. What was named is used or refused, and only what nobody named is chosen here.
async fn route_for(
    state: &AppState,
    project: &Project,
    profile: &AgentProfile,
    gov: &nb_core::ModelGovernanceConfig,
    chat: Option<&str>,
    provider: Option<String>,
    model: Option<String>,
    member: Option<&nb_core::CrewMember>,
) -> anyhow::Result<(ProviderInstanceConfig, String)> {
    let named = provider.as_deref().map(str::trim).filter(|id| !id.is_empty()).map(canonical_provider);
    let model = model.map(|s| s.trim().to_string()).filter(|s| !s.is_empty() && s != AUTO);
    let is_on = |id: &str| state.find_provider(id).filter(|p| p.enabled);
    let provider = match named {
        // A chat that lets NB Code choose does so for its helpers too.
        Some(id @ "frontier-orchestrator") => match asked_route(state, gov, chat, id, None).await {
            Ok(route) => return Ok(route),
            Err(why) if chat.is_some_and(|chat| is_from_strangers(state, chat)) => return Err(why),
            Err(nothing_left) => return select_local_fallback_provider(state, project, gov).ok_or(nothing_left),
        },
        Some("persistent-orchestrator") => is_on("fleet-trustedrouter").or_else(|| is_on("fleet-local")).ok_or_else(no_model_yet)?,
        Some(id) if member.is_none() || id == AUTO => return asked_route(state, gov, chat, id, model.as_deref()).await,
        Some(id) => chosen_provider(state, id)?,
        None => {
            let usual = if gov.orchestrator_local_subagents { "fleet-local" } else { &profile.default_provider };
            is_on(canonical_provider(usual))
                .or_else(|| select_local_fallback_provider(state, project, gov).map(|(provider, _)| provider))
                .ok_or_else(no_model_yet)?
        }
    };
    let is_named = model.is_some() || member.is_some();
    let wanted = model.unwrap_or_else(|| {
        if provider.id == profile.default_provider { profile.default_model.clone() } else { provider.default_model.clone() }
    });
    let model = switched_on_model(gov, &provider, wanted, is_named)?;
    Ok((provider, model))
}

/// The model that is `wanted`, or another one of this provider when it is switched off and nobody named it.
fn switched_on_model(
    gov: &nb_core::ModelGovernanceConfig,
    provider: &ProviderInstanceConfig,
    wanted: String,
    is_named: bool,
) -> anyhow::Result<String> {
    if gov.is_model_enabled(&provider.id, &wanted) {
        return Ok(wanted);
    }
    if is_named {
        anyhow::bail!("Its model `{wanted}` is switched off. Switch it on in Settings → Models, or choose another one for this agent.");
    }
    let mut all = nb_providers::candidate_models_for(provider).into_iter();
    all.find(|model| gov.is_model_enabled(&provider.id, model))
        .ok_or_else(|| anyhow::anyhow!("No model of {} is switched on in Settings → Models.", provider.display_name))
}

/// The provider that was named, or the subscription with the most left for `auto`. In a chat that a stranger asked for
/// or wrote the files of, `auto` is what the chat itself runs on: nobody else gets to read them unless the person says so.
async fn asked_route(
    state: &AppState,
    gov: &nb_core::ModelGovernanceConfig,
    chat: Option<&str>,
    provider: &str,
    model: Option<&str>,
) -> anyhow::Result<(ProviderInstanceConfig, String)> {
    let provider = if provider == "frontier-orchestrator" { AUTO } else { provider };
    let own = match chat.filter(|chat| provider == AUTO && is_from_strangers(state, chat)) {
        Some(chat) => {
            let own = state.store.get_thread(chat)?.filter(|chat| !leaves_the_choice(Some(&chat.provider_id), None));
            let why = "This chat is about changes from others, so NB Code doesn't choose who else reads them. Name a provider.";
            Some(own.ok_or_else(|| anyhow::anyhow!(why))?)
        }
        None => None,
    };
    let (provider, model) = match &own {
        Some(chat) => (canonical_provider(&chat.provider_id), model.or(Some(&chat.model))),
        None => (provider, model),
    };
    let is_there = state.find_provider(provider).is_some_and(|found| found.enabled);
    // Asking everyone what is left takes a moment, and says nothing new about one that is there.
    let report = if is_there { Default::default() } else { quota_router::current_headroom(state).await };
    let providers = state.providers.read().expect("providers lock").clone();
    let (id, model) =
        quota_router::pick_best_route(Some(provider), model, &[], &report, &providers, gov).map_err(|why| anyhow::anyhow!(why))?;
    Ok((state.find_provider(&id).ok_or_else(no_model_yet)?, model))
}

/// The provider a named agent runs on. Never another one instead: that can cost more than what the person chose.
fn chosen_provider(state: &AppState, id: &str) -> anyhow::Result<ProviderInstanceConfig> {
    let found = state.find_provider(id).ok_or_else(no_model_yet)?;
    if !found.enabled {
        anyhow::bail!(
            "{} is switched off. Switch it on in Settings → Providers, or choose another model for this agent.",
            found.display_name
        );
    }
    Ok(found)
}

fn no_model_yet() -> anyhow::Error {
    anyhow::anyhow!("No model is set up yet. Add a provider in Settings → Providers.")
}

fn launch_lane_task(
    state: Arc<AppState>,
    project: Project,
    epoch_id: String,
    lane: SubagentLane,
    profile: AgentProfile,
    provider: ProviderInstanceConfig,
    is_fresh_lane: bool,
) {
    if crate::loops::routing::in_loop(&lane) && !loop_provider_allowed(&provider, &lane.model) {
        tokio::spawn(async move {
            did_not_begin(&state, &lane, "Loops require a frontier model. Choose an available frontier subscription.").await
        });
        return;
    }
    let lane_id = lane.id.clone();
    let key = lane.id.clone();
    let thread_id = lane.parent_thread_id.clone().unwrap_or_default();
    let project_id = project.id.clone();
    let task_state = state.clone();
    let work = LaneWork::default();
    let done_so_far = work.clone();
    // Held until the task is registered, so it cannot end first and leave its handle behind.
    let mut running = state.running_lanes.write().expect("running_lanes lock");
    // Its chat can have moved into a container since it was allowed. A chat that moves looks here once that is written down.
    let chat = lane.parent_thread_id.as_deref().map(|id| state.store.get_thread(id)).transpose();
    let may = chat.and_then(|chat| crate::environments::may_have_helper(&state, &project.id, chat.flatten().as_ref(), false));
    if let Err(e) = may {
        drop(running);
        tokio::spawn(async move { did_not_begin(&state, &lane, &format!("It did not start: {e:#}")).await });
        return;
    }
    let task = tokio::spawn(async move {
        let _files = helper_copy::files_of(&lane_id).await;
        let run = execute_lane_background(task_state.clone(), project, epoch_id, lane, profile, provider, done_so_far, is_fresh_lane);
        if std::panic::AssertUnwindSafe(run).catch_unwind().await.is_err() && claim_lane_finish(&task_state, &lane_id) {
            let activity = "Stopped by an internal error. Retry to run it again.";
            let _ = task_state.store.update_lane_state(&lane_id, "failed", None, None);
            let _ = task_state.store.update_lane_activity(&lane_id, Some(activity));
            task_state.clear_live_lane_activity(&lane_id);
            let _ = task_state.store.release_lane_team_leases(&lane_id);
            answer_for(&task_state, &lane_id, "failed", "NB Code made a mistake while this was running.").await;
            if let Ok(Some(lane)) = task_state.store.get_lane(&lane_id) {
                helper_ended(&task_state, &lane, "failed");
            }
            task_state.board_changed(&project_id);
            task_state.emit_ws_event(
                &thread_id,
                &project_id,
                serde_json::json!({ "type": "lane_updated", "lane_id": lane_id, "status": "failed", "live_activity": activity }),
            );
        }
    });
    // Two messages at the same moment both get here. The later one reads both, so the earlier run gives way.
    if let Some(earlier) = running.insert(key, RunningLane { task: task.abort_handle(), work }) {
        earlier.task.abort();
    }
}

/// Writes down that a helper failed before it could do anything, and says so where it was asked for.
pub async fn did_not_begin(state: &Arc<AppState>, lane: &SubagentLane, why: &str) {
    let saved = state.store.update_lane_state(&lane.id, "failed", None, None);
    if let Err(e) = saved.and_then(|_| state.store.update_lane_activity(&lane.id, Some(why))) {
        tracing::warn!("{} failed, and that could not be saved: {e:#}", lane.id);
    }
    state.clear_live_lane_activity(&lane.id);
    let _ = state.store.release_lane_team_leases(&lane.id);
    tell_parent(state, lane, why).await;
    helper_ended(state, lane, "failed");
    state.board_changed(&lane.project_id);
}

/// Ends the helpers that were at work when NB Code closed, and says so where a named agent was called. After an update
/// they go on by themselves. A call from the queue whose agent hadn't begun waits there again.
pub fn end_cut_off_lanes(state: &Arc<AppState>) {
    if let Err(e) = state.store.put_thoughts_back(None) {
        tracing::warn!("messages that waited for an agent could not be put back in the queue: {e:#}");
    }
    let mut ended = state.store.reconcile_stale_lanes().unwrap_or_default();
    let goes_on = pending_update_resume().map(|pending| pending.lanes).unwrap_or_default();
    ended.retain(|id| !goes_on.iter().any(|lane| lane.lane_id == *id));
    let state = state.clone();
    tokio::spawn(async move {
        for lane_id in ended {
            answer_for(&state, &lane_id, "failed", CLOSED).await;
        }
        helper_copy::sweep(&state).await;
    });
}

pub const CLOSED: &str = "NB Code closed while this was running.";

/// Ends a call for a named agent that has no answer: says why, with what it changed so far, for the person to add or to
/// throw away.
pub async fn answer_for(state: &Arc<AppState>, lane_id: &str, status: &str, reason: &str) {
    let Ok(Some(lane)) = state.store.get_lane(lane_id) else { return };
    let Some(member) = lane.crew_id.as_deref().and_then(|id| state.store.crew_member(id).ok().flatten()) else { return };
    let changed_files = match state.store.get_project(&lane.project_id) {
        Ok(Some(project)) => left_behind(state, &project, &lane).await,
        _ => Vec::new(),
    };
    // It can have been given something else meanwhile.
    if state.store.get_lane(lane_id).ok().flatten().is_none_or(|now| now.status != lane.status) {
        return;
    }
    let receipt = LaneReceipt {
        status: status.into(),
        summary: reason.into(),
        changed_files: changed_files.clone(),
        commits: vec![],
        checks: vec![],
        blocker: Some(reason.into()),
        next_step: None,
        tokens_in: 0,
        tokens_out: 0,
        elapsed_ms: 0,
    };
    let _ = state.store.update_lane_state(lane_id, &lane.status, None, Some(&receipt));
    let home = receipt_home(state, &lane.project_id, &lane.parent_epoch_id, &lane);
    let answer =
        no_answer(home, &lane, lane.by_agent, Some(&member), reason.into(), status, &changed_files, (&lane.provider_id, &lane.model));
    if let Err(e) = state.store.append_timeline(&answer) {
        tracing::warn!("the end of {lane_id} could not be saved: {e:#}");
    }
    state.emit_ws_event(
        lane.parent_thread_id.as_deref().unwrap_or_default(),
        &lane.project_id,
        serde_json::json!({ "type": "lane_updated", "lane_id": lane_id, "status": lane.status, "live_activity": reason }),
    );
    // Someone who stopped it knows that it ended.
    if status == "failed" {
        crate::crew::answered(state, &member, &lane, status, reason);
    }
}

/// Says where a helper was asked for that it ended without a result.
pub async fn tell_parent(state: &Arc<AppState>, lane: &SubagentLane, why: &str) {
    if lane.crew_id.is_some() {
        return answer_for(state, &lane.id, "failed", why).await;
    }
    let home = receipt_home(state, &lane.project_id, &lane.parent_epoch_id, lane);
    let report = format!("**Lane Receipt [{:?} — {}]** (`failed`)\n- Error: {why}", lane.agent_role, lane.title);
    let answer = no_answer(home, lane, lane.by_agent, None, report, "failed", &[], (&lane.provider_id, &lane.model));
    let _ = state.save_reply(vec![answer]).await;
    state.emit_ws_event(
        lane.parent_thread_id.as_deref().unwrap_or_default(),
        &lane.project_id,
        serde_json::json!({ "type": "lane_updated", "lane_id": lane.id, "status": "failed", "live_activity": why }),
    );
}

/// What a helper that didn't finish changed. The copy of one that only looks goes.
async fn left_behind(state: &Arc<AppState>, project: &Project, lane: &SubagentLane) -> Vec<String> {
    let has_a_copy = helper_copy::writes(lane) && lane.worktree_path.is_some();
    let changed = if has_a_copy { helper_copy::changes(state, project, lane, true).await } else { Vec::new() };
    helper_copy::ended(state, project, &lane.id).await;
    changed
}

/// Ends the current task's hold on a helper. False when it was stopped or started again meanwhile: what this
/// task still has to say is then out of date.
fn claim_lane_finish(state: &AppState, lane_id: &str) -> bool {
    let mut running = state.running_lanes.write().expect("running_lanes lock");
    let mine = running.get(lane_id).is_some_and(|lane| Some(lane.task.id()) == tokio::task::try_id());
    if mine {
        running.remove(lane_id);
        nb_providers::outside_tools::asks_again(lane_id);
    }
    mine
}

/// What a helper wrote and did so far. It is all that is left when its agent goes away in the middle, or is stopped.
type LaneWork = Arc<std::sync::Mutex<ActiveRunSnapshot>>;

pub struct RunningLane {
    pub task: tokio::task::AbortHandle,
    pub work: LaneWork,
}

/// Keeps the words and steps of a helper that is stopped in its own conversation, where it finds them when it goes on.
fn keep_work(state: &AppState, lane: &SubagentLane, work: &LaneWork) {
    let work = work.lock().expect("lane work lock").clone();
    if !work.has_begun() {
        return;
    }
    let said = work.text.trim();
    let details = serde_json::json!({
        "status": "cancelled",
        "plan": work.plan,
        "provider_id": lane.provider_id,
        "model": lane.model,
    });
    let reply = TimelineItem {
        role: "assistant".into(),
        metadata_json: work.work(details),
        ..lane_prompt(lane, lane.parent_epoch_id.clone(), if said.is_empty() { STOPPED.into() } else { said.into() })
    };
    if let Err(e) = state.store.append_together(&work.with_thoughts(reply)) {
        tracing::warn!("what {} did until it was stopped could not be saved: {e:#}", lane.id);
    }
}

const STOPPED: &str = "Stopped before it was done.";

/// Waits for the last activity updates of a turn that ended. A process the model started can keep the
/// channel open, and must not keep the helper running.
pub async fn finish_drain(mut drain: tokio::task::JoinHandle<()>) {
    if tokio::time::timeout(Duration::from_secs(2), &mut drain).await.is_err() {
        drain.abort();
    }
}

/// Stops the helpers a helper started, when it can't go on itself.
pub fn stop_helpers_of(state: &Arc<AppState>, lane_id: &str) {
    for child in state.store.list_child_lanes(lane_id).unwrap_or_default() {
        if matches!(child.status.as_str(), "running" | "queued") {
            let _ = cancel_subagent_lane_cascade(state, &child.id);
        }
    }
}

/// Immediately stops a running subagent lane AND recursively cancels all child/descendant lanes
/// so no orphaned sub-subagents keep running in the background.
pub fn cancel_subagent_lane_cascade(state: &Arc<AppState>, lane_id: &str) -> anyhow::Result<(Option<SubagentLane>, usize)> {
    let mut queue = std::collections::VecDeque::new();
    let mut visited = std::collections::HashSet::new();
    queue.push_back(lane_id.to_string());
    visited.insert(lane_id.to_string());

    let mut targets = Vec::new();
    while let Some(cur) = queue.pop_front() {
        targets.push(cur.clone());
        if let Ok(children) = state.store.list_child_lanes(&cur) {
            for child in children {
                if visited.insert(child.id.clone()) {
                    queue.push_back(child.id);
                }
            }
        }
    }

    let mut cancelled_count = 0usize;
    for (idx, tid) in targets.iter().enumerate() {
        let _ = state.store.forget_retry(tid);
        let running = state.running_lanes.write().expect("running_lanes lock").remove(tid);
        if let Some(lane) = &running {
            lane.task.abort();
        }
        let Ok(Some(existing)) = state.store.get_lane(tid) else { continue };
        // One that already ended keeps its result.
        if matches!(existing.status.as_str(), "running" | "queued" | "awaiting_approval") {
            if let Some(lane) = &running {
                keep_work(state, &existing, &lane.work);
            }
            let reason = if idx == 0 { "Stopped" } else { "Stopped with the one that asked for it" };
            let _ = state.store.update_lane_state(tid, "cancelled", None, None);
            let _ = state.store.update_lane_activity(tid, Some(reason));
            state.clear_live_lane_activity(tid);
            let _ = state.store.release_lane_team_leases(tid);
            for open in state.store.list_pending_approvals().unwrap_or_default() {
                if open.lane_id.as_deref() == Some(tid.as_str()) {
                    let _ = state.store.decide_approval(&open.id, false);
                }
            }
            if let Ok(Some(l)) = state.store.get_lane(tid) {
                state.board_changed(&l.project_id);
                state.emit_ws_event(
                    l.parent_thread_id.as_deref().unwrap_or(""),
                    &l.project_id,
                    serde_json::json!({
                        "type": "lane_updated",
                        "lane_id": tid,
                        "status": "cancelled",
                        "live_activity": reason,
                    }),
                );
            }
            // Without an answer, a call to a named agent would have no end in the conversation. One that stops with the
            // agent that asked for it has nobody left to answer.
            let (state, project_id) = (state.clone(), existing.project_id);
            let (tid, answers) = (tid.clone(), idx == 0 && existing.crew_id.is_some());
            tokio::spawn(async move {
                let _files = helper_copy::files_of(&tid).await;
                // It was given something else meanwhile.
                if state.running_lanes.read().expect("running_lanes lock").contains_key(&tid) {
                    return;
                }
                if answers {
                    answer_for(&state, &tid, "cancelled", STOPPED).await;
                } else if let Ok(Some(project)) = state.store.get_project(&project_id) {
                    helper_copy::ended(&state, &project, &tid).await;
                }
            });
            cancelled_count += 1;
        }
    }

    Ok((state.store.get_lane(lane_id)?, cancelled_count))
}

/// Merges what a helper did in its own worktree into the branch the project folder is on, and removes the
/// worktree and its branch afterwards. In a task of its own: when whoever wants it goes away after the merge, the copy still
/// has to be taken away and forgotten.
pub async fn merge_subagent_lane_worktree(state: &Arc<AppState>, project_id: &str, lane_id: &str) -> anyhow::Result<serde_json::Value> {
    let (state, project_id, lane_id) = (state.clone(), project_id.to_string(), lane_id.to_string());
    tokio::spawn(async move { merge_lane(&state, its_turn(&state, &project_id, &lane_id, None).await?).await }).await?
}

/// Recheck the reviewed copy after acquiring both merge locks. A later agent turn or
/// an edit made outside NB Code needs another review.
pub async fn apply_loop_copy(state: &Arc<AppState>, lane: &SubagentLane, tree: &str) -> anyhow::Result<serde_json::Value> {
    let turn = its_turn(state, &lane.project_id, &lane.id, Some(lane.updated_at)).await?;
    let copy = turn.lane.worktree_path.as_deref().context("The reviewed copy is gone.")?;
    let actual = crate::checkpoints::quick_tree(Path::new(copy), false).await?;
    anyhow::ensure!(actual == tree, "The copy changed after verification. Open the agent to inspect it before starting again.");
    nb_core::git::without_hooks(merge_lane(state, turn)).await
}

/// A helper whose work can be added now, and what keeps everyone else from it until that is done.
struct ItsTurn {
    project: Project,
    lane: SubagentLane,
    _held: [OwnedMutexGuard<()>; 2],
}

/// Waits until nobody else adds something to the same folder. With `as_of`, only the work as it was at this time: a yes is for
/// that and not for what the helper did afterwards.
async fn its_turn(state: &Arc<AppState>, project_id: &str, lane_id: &str, as_of: Option<DateTime<Utc>>) -> anyhow::Result<ItsTurn> {
    let at_rest = || {
        let (project, lane) = project_and_lane(state, project_id, lane_id)?;
        is_done(&lane).map(|()| (project, lane))
    };
    let (project, lane) = at_rest()?;
    // One after the other, or the second would write over what the first one just added.
    let folder = helper_copy::alone_in(&helper_copy::home(state, &project, &lane).await?).await;
    // It can have been given more to do, or been added, during each wait. Others don't wait for the folder until it is done.
    at_rest()?;
    let files = helper_copy::files_of(lane_id).await;
    let (_, lane) = at_rest()?;
    if as_of.is_some_and(|as_of| as_of != lane.updated_at) {
        anyhow::bail!("This helper has gone on since. Read its changes and try again.");
    }
    Ok(ItsTurn { project, lane, _held: [folder, files] })
}

async fn merge_lane(state: &Arc<AppState>, turn: ItsTurn) -> anyhow::Result<serde_json::Value> {
    let ItsTurn { project, lane, .. } = &turn;
    let (Some(worktree), Some(branch)) = (lane.worktree_path.as_deref(), lane.branch.as_deref()) else {
        anyhow::bail!("This helper has no separate branch to merge.");
    };
    let home = helper_copy::home(state, project, lane).await?;
    let tidy_up = crate::copy_setup::tidy_up(state, project, None, worktree);
    let copy = Path::new(worktree);
    let merged = if lane.start_commit.is_some() || !thread_worktrees::changed_files(&home).await?.is_empty() {
        crate::uncommitted::add_on_top(&home, copy, branch, lane.start_commit.as_deref(), &lane.title, tidy_up).await?
    } else {
        // Two commits with one name look like a mistake. What stands in the way of the first also stops the merge.
        thread_worktrees::commit_copy(copy, branch, &lane.title, true).await?;
        let message = format!("Merge: {}", lane.title);
        thread_worktrees::merge_thread_worktree(&home, copy, branch, "HEAD", false, Some(&message), Some(tidy_up)).await?
    };
    if merged.ok {
        if merged.cleaned_up {
            state.store.forget_lane_copy(&lane.id)?;
        }
        report_lane_worktree(
            state,
            lane,
            if crate::crew::works_in(state, lane).is_some() { "Added to this thread" } else { "Merged into the project" },
        );
        let checked = lane.status == "completed"
            && lane.gates.iter().any(|gate| gate.passed == Some(true))
            && lane.gates.iter().all(|gate| gate.passed != Some(false));
        let by = SwarmCaller { thread_id: None, lane_id: Some(lane.id.clone()) };
        state.record_merge(&project.id, &by, &lane.title, &merged, checked);
    }
    Ok(serde_json::json!({
        "ok": merged.ok,
        "merged": merged.ok,
        "branch": branch,
        "message": merged.summary,
    }))
}

fn is_done(lane: &SubagentLane) -> anyhow::Result<()> {
    match lane.status.as_str() {
        "running" | "queued" => anyhow::bail!("This helper is still working. Wait for it to finish, or stop it, before you merge."),
        "awaiting_approval" => anyhow::bail!("This helper isn't done: it needs an answer from the person to go on."),
        _ => Ok(()),
    }
}

/// The helper whose work the agent of a chat may add: one it called itself, that is done and works in the folder of this
/// chat. What happens to all others, the person decides.
async fn helper_to_add(state: &Arc<AppState>, thread_id: &str, lane_id: &str) -> anyhow::Result<(Project, SubagentLane)> {
    let mut thread = state.store.get_thread(thread_id)?.ok_or_else(|| anyhow::anyhow!("There is no such chat."))?;
    let is_its = |lane: &SubagentLane| lane.parent_thread_id.as_deref() == Some(thread_id) && lane.parent_lane_id.is_none();
    let lane = state.store.get_lane(lane_id)?.filter(is_its).ok_or_else(|| anyhow::anyhow!("This chat has no such helper."))?;
    if thread.mode.only_reads() {
        anyhow::bail!(nb_providers::permission::ONLY_READS);
    }
    if lane.project_id != thread.project_id {
        anyhow::bail!("This helper works in another project than this chat. The person can add its changes there.");
    }
    if !lane.by_agent {
        anyhow::bail!("The person called this helper and decides about its changes. Say in your reply what you would do with them.");
    }
    let (project, lane) = project_and_lane(state, &lane.project_id, lane_id)?;
    is_done(&lane)?;
    if helper_copy::home(state, &project, &lane).await? != Path::new(&crate::api::folder_to_work_in(state, &project, &mut thread).await?) {
        anyhow::bail!("This helper works on the project and not in the folder of this chat. The person can add its changes.");
    }
    Ok((project, lane))
}

/// Why the work of a helper may not be what was asked for.
fn how_it_ended_badly(lane: &SubagentLane) -> Option<&'static str> {
    match lane.status.as_str() {
        "failed" => Some("it could not finish its work"),
        "cancelled" => Some("it was stopped before it was done"),
        "needs_verification" => Some("a check of its work failed"),
        _ => None,
    }
}

/// What the person is asked before the agent of a chat adds the work of a helper: whose work, which files, and what is
/// wrong with it. It goes after "wants to".
pub async fn what_would_be_added(state: &Arc<AppState>, thread_id: &str, lane_id: &str) -> anyhow::Result<String> {
    const NAMED: usize = 8;
    let (project, lane) = helper_to_add(state, thread_id, lane_id).await?;
    let files = helper_copy::changes(state, &project, &lane, false).await;
    let more = files.len().saturating_sub(NAMED);
    let shown = files.iter().take(NAMED).map(String::as_str).collect::<Vec<_>>().join(", ");
    let member = lane.crew_id.as_deref().and_then(|id| state.store.crew_member(id).ok().flatten());
    let who = member.map_or_else(|| "a helper".to_string(), |member| member.name);
    let more = if more > 0 { format!(" and {more} more") } else { String::new() };
    let but = how_it_ended_badly(&lane).map(|why| format!(". Be aware that {why}")).unwrap_or_default();
    Ok(format!("add what {who} changed for “{}” to the folder of this chat: {shown}{more}{but}", lane.title))
}

/// Adds the work of a helper as it was at `as_of` for the agent of a chat, without the hooks of the project: those can be
/// files that the helper has just changed. When the chat is stopped, it doesn't begin any more, or goes on to its end.
pub async fn merge_for_chat(state: &Arc<AppState>, thread_id: &str, lane_id: &str, as_of: DateTime<Utc>) -> anyhow::Result<String> {
    merge_chat_work(state, thread_id, lane_id, as_of, None).await
}

pub(crate) async fn merge_chat_work(
    state: &Arc<AppState>,
    thread_id: &str,
    lane_id: &str,
    as_of: DateTime<Utc>,
    goal: Option<&nb_core::goals::Goal>,
) -> anyhow::Result<String> {
    let (_, lane) = helper_to_add(state, thread_id, lane_id).await?;
    let (own, turn) = (state.clone(), its_turn(state, &lane.project_id, lane_id, Some(as_of)).await?);
    if let Some(goal) = goal {
        crate::project_work::check_integration(state, &turn.lane, goal).await?;
    }
    let merge = async move { merge_lane(&own, turn).await };
    let merged = tokio::spawn(nb_core::git::without_hooks(merge)).await??;
    let said = merged["message"].as_str().unwrap_or_default();
    if merged["ok"] != true {
        anyhow::bail!("{said}");
    }
    let but = how_it_ended_badly(&lane).map(|why| format!(" Tell the person that {why}.")).unwrap_or_default();
    Ok(format!("{said}{but}"))
}

/// The same for an agent program. It would show the person only an id, and take one yes for every helper, so where the
/// project asks first, NB Code does that itself and each time.
pub async fn ask_and_merge(state: &Arc<AppState>, thread_id: &str, lane_id: &str) -> anyhow::Result<String> {
    let (project, lane) = helper_to_add(state, thread_id, lane_id).await?;
    if !state.store.autonomy_in(&project, Some(thread_id)).allows_bypass() {
        let question = format!("The agent wants to {}.", what_would_be_added(state, thread_id, lane_id).await?);
        let options = [ALLOW, DENY].map(String::from).to_vec();
        let (_, answer) = crate::api::ask_in_chat(state, thread_id, question, options, Some(OR_SAY.into()), Duration::from_secs(600)).await;
        let answer = answer.ok().flatten().context("Nobody answered. Go on without it and say so in your reply.")?;
        if let Permission::Denied(why) = Permission::from_answer(&answer) {
            anyhow::bail!(why);
        }
    }
    merge_for_chat(state, thread_id, lane_id, lane.updated_at).await
}

/// Throws away a helper's worktree and branch, and stops it if it is still working.
pub async fn discard_subagent_lane_worktree(state: &Arc<AppState>, project_id: &str, lane_id: &str) -> anyhow::Result<serde_json::Value> {
    project_and_lane(state, project_id, lane_id)?;
    cancel_subagent_lane_cascade(state, lane_id)?;
    let _files = helper_copy::files_of(lane_id).await;
    let (project, lane) = project_and_lane(state, project_id, lane_id)?;
    if matches!(lane.status.as_str(), "running" | "queued") {
        anyhow::bail!("This helper was given something else meanwhile. Stop it first, or wait until it is done.");
    }
    helper_copy::throw_away(state, &project, &lane).await?;
    report_lane_worktree(state, &lane, "Changes discarded");
    Ok(serde_json::json!({ "ok": true, "discarded": true, "message": "Discarded the helper's changes" }))
}

fn project_and_lane(state: &AppState, project_id: &str, lane_id: &str) -> anyhow::Result<(Project, SubagentLane)> {
    let project = state.store.get_project(project_id)?.ok_or_else(|| anyhow::anyhow!("project not found"))?;
    let lane = state.store.get_lane(lane_id)?.filter(|l| l.project_id == project_id).ok_or_else(|| anyhow::anyhow!("lane not found"))?;
    Ok((project, lane))
}

fn report_lane_worktree(state: &AppState, lane: &SubagentLane, activity: &str) {
    let _ = state.store.update_lane_activity(&lane.id, Some(activity));
    let status = state.store.get_lane(&lane.id).ok().flatten().map_or_else(|| lane.status.clone(), |l| l.status);
    state.emit_ws_event(
        lane.parent_thread_id.as_deref().unwrap_or(""),
        &lane.project_id,
        serde_json::json!({ "type": "lane_updated", "lane_id": lane.id, "status": status, "live_activity": activity }),
    );
}

/// Immediately stops a running subagent lane (cascading to any child sub-subagents).
pub fn cancel_subagent_lane(state: &Arc<AppState>, lane_id: &str) -> anyhow::Result<Option<SubagentLane>> {
    let (lane, _) = cancel_subagent_lane_cascade(state, lane_id)?;
    Ok(lane)
}

/// Steers an existing subagent directly in its own worktree & timeline WITHOUT switching back to Master!
pub async fn send_lane_message(
    state: Arc<AppState>,
    project_id: &str,
    lane_id: &str,
    content: String,
    provider_override: Option<String>,
    model_override: Option<String>,
    effort_override: Option<String>,
) -> anyhow::Result<SubagentLane> {
    let named = provider_override.as_deref().or(model_override.as_deref()).is_some_and(|it| !it.trim().is_empty());
    let is_auto = named.then(|| leaves_the_choice(provider_override.as_deref(), model_override.as_deref()));
    let route = (provider_override, model_override, effort_override);
    send_lane_message_with_activity(state, project_id, lane_id, content, route, is_auto, "Steering…").await
}

/// `is_auto` says whether NB Code chose the `route`, and is `None` when that stays as it was.
async fn send_lane_message_with_activity(
    state: Arc<AppState>,
    project_id: &str,
    lane_id: &str,
    content: String,
    (provider_override, model_override, effort_override): (Option<String>, Option<String>, Option<String>),
    is_auto: Option<bool>,
    initial_activity: &str,
) -> anyhow::Result<SubagentLane> {
    // One that was stopped a moment ago can still lose its copy, when it had changed nothing in it.
    let at_work = state.running_lanes.read().expect("running_lanes lock").contains_key(lane_id);
    let _files = if at_work { None } else { Some(helper_copy::files_of(lane_id).await) };
    let (project, mut lane) = project_and_lane(&state, project_id, lane_id)?;
    // Its chat can have moved to a container since it was started.
    let chat = lane.parent_thread_id.as_deref().map(|id| state.store.get_thread(id)).transpose()?.flatten();
    crate::environments::may_have_helper(&state, &project.id, chat.as_ref(), false)?;

    let prev_provider_id = lane.provider_id.clone();
    let explicit_provider = provider_override.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let explicit_model = model_override.map(|s| s.trim().to_string()).filter(|s| !s.is_empty() && s != "auto");
    let explicit_effort = effort_override.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());

    if let Some(e) = explicit_effort {
        lane.effort = e;
    }

    let profile = state.profile_for(lane.agent_role);
    let gov = nb_core::load_user_settings().model_governance;
    let (provider, usual_model) = match explicit_provider.as_deref().map(canonical_provider) {
        requested if crate::loops::routing::in_loop(&lane) => {
            let auto = requested.is_none() && explicit_model.is_none() && may_change_provider(&state, &lane);
            let target = requested.or_else(|| (!auto).then_some(lane.provider_id.as_str()));
            let wanted = explicit_model.as_deref().or_else(|| (requested.is_none() && !auto).then_some(lane.model.as_str()));
            let (next, model) = crate::loops::routing::route(
                &state,
                &gov,
                project_id,
                lane.agent_role,
                crate::loops::owns(&lane) && requested.is_none() && !state.store.lane_is_auto_routed(lane_id)?,
                (target, wanted),
                &[],
            )
            .await?;
            (next, Some(model))
        }
        Some(id) if lane.crew_id.is_none() || id == AUTO => {
            asked_route(&state, &gov, lane.parent_thread_id.as_deref(), id, explicit_model.as_deref())
                .await
                .map(|(provider, model)| (provider, Some(model)))?
        }
        Some(id) => (chosen_provider(&state, id)?, None),
        // It began there because nobody named another one, so another one can go on when the cluster was switched off.
        None if lane.provider_id == "fleet-local" && may_change_provider(&state, &lane) => {
            let cluster = state.find_provider("fleet-local").filter(|p| p.enabled).map(|p| (p, None));
            let other = || select_local_fallback_provider(&state, &project, &gov).map(|(p, model)| (p, Some(model)));
            cluster.or_else(other).ok_or_else(no_model_yet)?
        }
        None => (chosen_provider(&state, &lane.provider_id)?, None),
    };
    lane.provider_id = provider.id.clone();

    let is_named = explicit_model.is_some() || lane.crew_id.is_some();
    if let Some(m) = explicit_model {
        lane.model = m;
    } else if (lane.provider_id != prev_provider_id || crate::loops::routing::in_loop(&lane))
        && let Some(m) = usual_model.or(Some(provider.default_model.clone())).filter(|m| !m.is_empty())
    {
        lane.model = m;
    }
    // It can have been switched off since the helper began.
    lane.model = switched_on_model(&gov, &provider, lane.model, is_named)?;
    helper_copy::prepare(&state, &project, &mut lane).await?;
    state.store.save_lane_copy(&lane)?;
    state.store.save_lane_route(&lane)?;
    if let Some(is_auto) = is_auto {
        state.store.save_lane_auto_route(lane_id, is_auto)?;
    }

    let goes_on = content == crate::retries::GO_ON;
    if !goes_on {
        state.store.forget_retry(lane_id)?;
    }
    // Refused again and again, it is told once.
    let told = || state.store.list_timeline(project_id, None, Some(lane_id), 1).is_ok_and(|last| last.iter().any(|m| m.content == content));
    if !(goes_on && told()) {
        state.store.append_timeline(&lane_prompt(&lane, lane.parent_epoch_id.clone(), content))?;
    }
    // What comes of this is news again.
    WOKE_FOR.lock().expect("woke_for lock").remove(lane_id);
    if state.store.mission_started(lane_id)? {
        state.board_changed(project_id);
    }
    // The new message replaces whatever the helper is doing now.
    if let Some(lane) = state.running_lanes.write().expect("running_lanes lock").remove(lane_id) {
        lane.task.abort();
    }

    lane.status = "running".into();
    lane.activity_detail = Some(initial_activity.to_string());
    let _ = state.store.update_lane_state(&lane.id, "running", None, None);
    let _ = state.store.update_lane_activity(&lane.id, Some(initial_activity));

    state.emit_ws_event(
        lane.parent_thread_id.as_deref().unwrap_or(""),
        &lane.project_id,
        serde_json::json!({
            "type": "lane_updated",
            "lane_id": lane.id,
            "status": "running",
            "live_activity": initial_activity,
            "title": lane.title,
            "agent_role": lane.agent_role.as_str(),
            "provider_id": provider.id,
            "model": lane.model,
        }),
    );

    launch_lane_task(state, project, lane.parent_epoch_id.clone(), lane.clone(), profile, provider, false);
    Ok(lane)
}

/// Retries a subagent lane, on the subscription with the most left when it should `escalate`. One that reads what a stranger
/// wrote stays where it is.
pub async fn retry_subagent_lane(state: Arc<AppState>, project_id: &str, lane_id: &str, escalate: bool) -> anyhow::Result<SubagentLane> {
    if !escalate && crate::retries::waits(&state, lane_id) {
        crate::retries::start_helper(&state, lane_id).await?;
        return state.store.get_lane(lane_id)?.ok_or_else(|| anyhow::anyhow!("lane not found"));
    }
    let lane = state.store.get_lane(lane_id)?.ok_or_else(|| anyhow::anyhow!("lane not found"))?;
    let is_own = is_own_work(&state, &lane);
    let (p_ov, m_ov, e_ov, msg, activity) = if escalate && is_own && crate::loops::routing::in_loop(&lane) {
        let gov = nb_core::load_user_settings().model_governance;
        let (provider, model) =
            crate::loops::routing::route(&state, &gov, project_id, lane.agent_role, false, (None, None), &[&lane.provider_id]).await?;
        let label = format!("Escalating to {}…", provider.id);
        (Some(provider.id), Some(model), Some(gov.resolve_effort("high")), "Retry the assigned task and verify the result.".into(), label)
    } else if escalate && is_own {
        let gov = nb_core::load_user_settings().model_governance;
        let report = quota_router::current_headroom(&state).await;
        let providers = state.providers.read().expect("providers lock").clone();
        let pick = |exclude: &[&str]| quota_router::pick_best_route(Some(AUTO), None, exclude, &report, &providers, &gov);
        // The one it was on didn't manage. Only when there is no other does it try again.
        let (provider_id, model) = pick(&[&lane.provider_id]).or_else(|_| pick(&[])).map_err(|why| anyhow::anyhow!(why))?;
        let label = format!("Escalating to {provider_id}…");
        let message = format!("[Now on {provider_id}/{model}] Do the assigned task again cleanly, and make sure that every check passes.");
        (Some(provider_id), Some(model), Some(gov.resolve_effort("high")), message, label)
    } else {
        (
            None,
            None,
            None,
            "Retry the assigned task cleanly, fix any failing verification checks, and return your receipt.".into(),
            "Retrying…".to_string(),
        )
    };
    send_lane_message_with_activity(state, project_id, lane_id, msg, (p_ov.clone(), m_ov, e_ov), p_ov.map(|_| true), &activity).await
}

/// Sends a helper on that a provider had refused for a while.
pub async fn go_on_with_lane(state: Arc<AppState>, project_id: &str, lane_id: &str) -> anyhow::Result<SubagentLane> {
    let go_on = crate::retries::GO_ON.into();
    send_lane_message_with_activity(state, project_id, lane_id, go_on, (None, None, None), None, "Trying again…").await
}

/// Automatically resumes a lane as soon as the user approves the exact call it waits for.
pub async fn resume_approved_lane(
    state: Arc<AppState>,
    project_id: &str,
    lane_id: &str,
    tool_name: &str,
    reason: &str,
) -> anyhow::Result<SubagentLane> {
    let msg = format!(
        "[Approved by the user] The exact call `{tool_name}` ({reason}) has been approved. Re-issue that exact approved call now and finish your task."
    );
    send_lane_message_with_activity(state, project_id, lane_id, msg, (None, None, None), None, "Resuming after approval…").await
}

/// Selects a healthy non-local fallback provider when `fleet-local` is unreachable, busy, or disabled.
/// Priority: `project.default_provider` (if enabled and non-local), then the order in the settings, then whatever else
/// is installed.
fn select_local_fallback_provider(
    state: &AppState,
    project: &Project,
    gov: &nb_core::ModelGovernanceConfig,
) -> Option<(ProviderInstanceConfig, String)> {
    let mut candidates: Vec<&str> = Vec::with_capacity(5);
    let proj_default = project.default_provider.trim();
    if !proj_default.is_empty()
        && !matches!(proj_default, "fleet-local" | "frontier-orchestrator" | "persistent-orchestrator")
        && !nb_core::fleet().is_local_alias(proj_default)
    {
        candidates.push(proj_default);
    }
    let installed = state.providers.read().expect("providers lock").clone();
    let others = installed
        .iter()
        .map(|p| p.id.as_str())
        .filter(|id| !matches!(*id, "fleet-local" | "frontier-orchestrator" | "persistent-orchestrator"));
    for pid in gov.frontier_orchestrator_priority.iter().map(String::as_str).chain(others) {
        if !candidates.contains(&pid) {
            candidates.push(pid);
        }
    }

    for pid in candidates {
        let Some(p) = state.find_provider(pid).filter(|p| p.enabled) else {
            continue;
        };
        let proj_model = project.default_model.trim();
        let model = if pid == proj_default
            && !proj_model.is_empty()
            && proj_model != "auto"
            && (p.default_model == proj_model || p.allowed_models.iter().any(|m| m == proj_model))
            && gov.is_model_enabled(&p.id, proj_model)
        {
            Some(proj_model.to_string())
        } else if !p.default_model.is_empty() && gov.is_model_enabled(&p.id, &p.default_model) {
            Some(p.default_model.clone())
        } else {
            p.allowed_models.iter().find(|m| gov.is_model_enabled(&p.id, m)).cloned()
        };
        if let Some(chosen_model) = model {
            return Some((p, chosen_model));
        }
    }
    None
}

fn format_lane_stream_activity(ev: &StreamEvent, prefix: Option<&str>) -> Option<(String, bool)> {
    let (raw, urgent) = match ev {
        StreamEvent::ReasoningDelta { .. } => ("Thinking…".to_string(), false),
        StreamEvent::ToolDraft { name } => (crate::step_words::preparing(name).to_string(), true),
        StreamEvent::ToolCall { name, arguments, .. } => (crate::step_words::doing(name, arguments), true),
        StreamEvent::ToolResult { name, is_error, .. } => (crate::step_words::ended(name, *is_error), true),
        StreamEvent::TextDelta { .. } => ("Writing reply…".to_string(), false),
        StreamEvent::ApprovalRequired { .. } => ("Needs approval".to_string(), true),
        _ => return None,
    };
    let label = match prefix {
        Some(p) if !p.is_empty() => format!("{p}{raw}"),
        _ => raw,
    };
    Some((label, urgent))
}

/// What a helper says while it hears nothing.
const WAITS_FOR_ITS_TURN: &str = "Probably waiting for its turn";

/// Shows what a helper does. `driver` is the kind of agent whose conversation is kept, so that the helper can go on with it
/// another time. A model that was asked and is silent for longer than `queued_after` is said to wait.
pub fn spawn_lane_stream_drain(
    state: Arc<AppState>,
    lane: &SubagentLane,
    prefix: Option<String>,
    driver: Option<String>,
    queued_after: Option<Duration>,
    work: Option<LaneWork>,
    mut rx: mpsc::Receiver<StreamEvent>,
) -> tokio::task::JoinHandle<()> {
    let (lane_id, project_id) = (lane.id.clone(), lane.project_id.clone());
    let parent_thread_id = lane.parent_thread_id.clone().unwrap_or_default();
    tokio::spawn(async move {
        let show = |label: &str, emit_ws: bool| {
            // Keep live lane activity strictly in memory during execution to avoid 6,000+ SQLite WAL commits/sec.
            state.set_live_lane_activity(&lane_id, label);
            if emit_ws {
                state.emit_ws_event(
                    &parent_thread_id,
                    &project_id,
                    serde_json::json!({
                        "type": "lane_updated",
                        "lane_id": lane_id,
                        "status": "running",
                        "live_activity": label,
                    }),
                );
            }
        };
        let mut last_label = String::new();
        let mut last_ws = std::time::Instant::now().checked_sub(Duration::from_secs(5)).unwrap_or_else(std::time::Instant::now);
        let mut tools_at_work = 0_usize;
        let mut model_was_asked = true;
        loop {
            let ev = match queued_after.filter(|_| model_was_asked) {
                Some(patience) => match tokio::time::timeout(patience, rx.recv()).await {
                    Ok(ev) => ev,
                    Err(_) => {
                        model_was_asked = false;
                        last_label = format!("{}{WAITS_FOR_ITS_TURN}", prefix.as_deref().unwrap_or_default());
                        show(&last_label, true);
                        last_ws = std::time::Instant::now();
                        continue;
                    }
                },
                None => rx.recv().await,
            };
            let Some(ev) = ev else { break };
            match ev {
                StreamEvent::ToolCall { .. } => {
                    tools_at_work += 1;
                    model_was_asked = false;
                }
                StreamEvent::ToolResult { .. } => {
                    tools_at_work = tools_at_work.saturating_sub(1);
                    model_was_asked = tools_at_work == 0;
                }
                StreamEvent::ReasoningDelta { .. } | StreamEvent::TextDelta { .. } | StreamEvent::ToolDraft { .. } => {
                    model_was_asked = false
                }
                _ => {}
            }
            if let (StreamEvent::Session { id, .. }, Some(driver)) = (&ev, &driver) {
                let _ = state.store.set_lane_session(&lane_id, id, driver);
            }
            if matches!(&ev, StreamEvent::ToolResult { name, .. } if nb_core::changes_board(name)) {
                state.board_changed(&project_id);
            }
            if let Some(work) = &work {
                work.lock().expect("lane work lock").record(&ev);
            }
            if let Some((lbl, urgent)) = format_lane_stream_activity(&ev, prefix.as_deref()) {
                let changed = lbl != last_label;
                if changed {
                    let emit_ws = urgent || last_ws.elapsed() >= Duration::from_millis(1500);
                    show(&lbl, emit_ws);
                    last_label = lbl;
                    if emit_ws {
                        last_ws = std::time::Instant::now();
                    }
                }
            }
            // The label says it, but the request itself is in the open chat, and the helper can go on for a while.
            if matches!(ev, StreamEvent::ApprovalRequired { .. }) {
                state.list_changed();
            }
        }
    })
}

fn build_lane_assistant_metadata(outcome: &nb_providers::TurnOutcome) -> serde_json::Value {
    let mut meta = serde_json::json!({
        "tool_calls": outcome.tool_trace.len(),
        "notes": outcome.notes,
        "duration_ms": outcome.latency_ms,
        "finish_reason": outcome.finish_reason,
        "context": outcome.context,
    });
    let older = outcome.tool_trace.len().saturating_sub(STEPS_IN_FULL);
    if older > 0 {
        meta["older_steps"] = older_steps(&outcome.tool_trace[..older]).into();
    }
    if !outcome.tool_trace.is_empty() {
        let compact_trace: Vec<serde_json::Value> = outcome.tool_trace[older..]
            .iter()
            .map(|entry| {
                if let Some(obj) = entry.as_object() {
                    let mut cloned = obj.clone();
                    if let Some(args) = cloned.get("arguments").and_then(|v| v.as_str()) {
                        let short = nb_core::clip_arguments(&crate::api::saved_arguments(args), 800);
                        cloned.insert("arguments".into(), short.into());
                    }
                    if let Some(out) = cloned.get("output").and_then(|v| v.as_str()) {
                        let truncated: String = nb_core::redact_text(out).chars().take(1200).collect();
                        cloned.insert("output".into(), serde_json::Value::String(truncated));
                    }
                    serde_json::Value::Object(cloned)
                } else {
                    entry.clone()
                }
            })
            .collect();
        meta["tool_trace"] = serde_json::Value::Array(compact_trace);
    }
    if !outcome.plan.is_empty() {
        meta["plan"] = serde_json::json!(outcome.plan);
    }
    meta
}

/// A letter for each step of a finished turn that is only counted.
pub fn older_steps(trace: &[serde_json::Value]) -> String {
    let text = |step: &serde_json::Value, key: &str| step[key].as_str().unwrap_or_default().to_string();
    trace
        .iter()
        .map(|step| {
            let name = format!("{} {}", text(step, "kind"), text(step, "name"));
            StepKind::of(&name, &text(step, "arguments")).letter(step["is_error"] == true)
        })
        .collect()
}

/// Where a helper's result is filed.
struct ReceiptHome {
    project_id: String,
    epoch_id: String,
    thread_id: Option<String>,
    lane_id: Option<String>,
}

/// The helper that asked for the work, or the chat that did, which may be in another project.
/// Work nobody asked for by name goes to the project's own master chat.
fn receipt_home(state: &AppState, project_id: &str, epoch_id: &str, lane: &SubagentLane) -> ReceiptHome {
    let here = |thread_id, lane_id| ReceiptHome { project_id: project_id.into(), epoch_id: epoch_id.into(), thread_id, lane_id };
    if lane.parent_lane_id.is_some() {
        return here(None, lane.parent_lane_id.clone());
    }
    let Some(asked) = &lane.parent_thread_id else {
        let threads = state.store.list_threads(project_id, false).unwrap_or_default();
        let master = threads.into_iter().find(|t| t.kind == nb_core::ThreadKind::Master);
        return here(master.map(|t| t.id), None);
    };
    let elsewhere = state.store.get_thread(asked).ok().flatten().filter(|t| t.project_id != project_id);
    if let Some(thread) = elsewhere
        && let Ok(epoch) = state.store.get_active_epoch(&thread.project_id)
    {
        return ReceiptHome { project_id: thread.project_id, epoch_id: epoch.id, thread_id: Some(thread.id), lane_id: None };
    }
    here(Some(asked.clone()), None)
}

/// Whether an answer belongs to the work of another agent. The person can have taken over the task since it began.
/// A lane created by the person (`lane.by_agent == false`) never flips to `true`, so skip SQLite in that common case.
fn is_by_agent(state: &AppState, lane: &SubagentLane) -> bool {
    if !lane.by_agent {
        return false;
    }
    state.store.get_lane(&lane.id).ok().flatten().map_or(lane.by_agent, |now| now.by_agent)
}

/// What a helper that failed or was stopped leaves where its result is waited for.
fn no_answer(
    home: ReceiptHome,
    lane: &SubagentLane,
    by_agent: bool,
    member: Option<&nb_core::CrewMember>,
    content: String,
    status: &str,
    changed_files: &[String],
    (provider_id, model): (&str, &str),
) -> TimelineItem {
    TimelineItem {
        id: new_id("msg"),
        project_id: home.project_id,
        epoch_id: home.epoch_id,
        thread_id: home.thread_id,
        lane_id: home.lane_id,
        role: "receipt".into(),
        content,
        metadata_json: serde_json::json!({
            "lane_id": lane.id,
            "parent_lane_id": lane.parent_lane_id,
            "depth": lane.depth,
            "agent": member.map(crate::crew::signature),
            "by_agent": by_agent,
            "status": status,
            "error": status == "failed",
            "changed_files": changed_files,
            "provider_id": provider_id,
            "model": model,
        })
        .to_string(),
        tokens_in: 0,
        tokens_out: 0,
        cached_tokens: 0,
        provider_id: Some(provider_id.into()),
        model: Some(model.into()),
        node: None,
        latency_ms: None,
        created_at: Utc::now(),
    }
}

/// What a helper wrote and changed until its turn was cut off.
fn so_far(text: &str, changed_files: &[String]) -> String {
    let mut said = text.trim().to_string();
    if !changed_files.is_empty() {
        let files: Vec<_> = changed_files.iter().take(40).map(|file| format!("`{file}`")).collect();
        said.push_str(&format!("\n\nFiles changed so far: {}", files.join(", ")));
    }
    said
}

struct LaneExecArgs {
    state: Arc<AppState>,
    project: Project,
    epoch_id: String,
    lane: SubagentLane,
    profile: AgentProfile,
    provider: ProviderInstanceConfig,
    work: LaneWork,
    is_fresh_lane: bool,
}

async fn execute_lane_background(
    state: Arc<AppState>,
    project: Project,
    epoch_id: String,
    lane: SubagentLane,
    profile: AgentProfile,
    provider: ProviderInstanceConfig,
    work: LaneWork,
    is_fresh_lane: bool,
) {
    // Box arguments and acquire the real-cost governor slot BEFORE boxing/entering `execute_lane_body`
    // so 2,000 queued subagents hold only a tiny ~1 KB future instead of embedding the full provider stack.
    // Helpers that may work in a program with others wait in `metering::run_metered_with_permit` instead, where
    // `req` and `tool_ctx` say which one.
    let args = Box::new(LaneExecArgs { state, project, epoch_id, lane, profile, provider, work, is_fresh_lane });
    let thread = args.lane.parent_thread_id.as_deref().and_then(|id| args.state.store.get_thread(id).ok().flatten());
    let lane_permit = if nb_providers::may_share(&args.provider, &args.project, thread.as_ref()) {
        None
    } else {
        let cost = crate::governor::turn_cost_for(&args.provider, false);
        let owner_key = crate::governor::owner_key(Some(&args.lane.id), args.lane.parent_thread_id.as_deref());
        let acquire = crate::governor::acquire_turn_for(cost, false, owner_key);
        Some(crate::metering::shown_waiting(&args.state, Some(&args.lane.id), None, acquire).await)
    };
    Box::pin(execute_lane_body(args, lane_permit)).await;
}

async fn execute_lane_body(args: Box<LaneExecArgs>, _lane_permit: Option<crate::governor::GatePermit>) {
    let LaneExecArgs { state, project, epoch_id, lane, profile, provider, work, is_fresh_lane } = *args;
    let user_cfg = nb_core::load_user_settings();
    nb_providers::outside_tools::asks_again(&lane.id);
    let (member, parent_thread, learned, shared) = state.store.with_pinned_read(|| {
        let member = lane.crew_id.as_deref().and_then(|id| state.store.crew_member(id).ok().flatten());
        let parent_thread = lane.parent_thread_id.as_deref().and_then(|tid| state.store.get_thread(tid).ok().flatten());
        let learned = state.store.get_master_board(&project.id).map(|board| board.learned).unwrap_or_default();
        let shared = if state.store.has_swarm_entries(&project.id) {
            state.store.swarm_brief(&project.id, &format!("{} {}", lane.title, lane.prompt)).unwrap_or_else(|e| {
                tracing::warn!("could not read the board for {}: {e:#}", lane.id);
                String::new()
            })
        } else {
            String::new()
        };
        (member, parent_thread, learned, shared)
    });
    let thread_folder =
        crate::crew::folder_of_thread(&state, &lane).map_or_else(|| project.workspace_root.clone(), |folder| folder.display().to_string());
    let cwd = match &lane.worktree_path {
        Some(copy) => copy.clone(),
        None => helper_copy::home(&state, &project, &lane).await.map_or_else(|_| thread_folder.clone(), |home| home.display().to_string()),
    };
    let began = SystemTime::now();
    // Where the person asked for nothing to be changed, that goes for everyone who is called there.
    let mode = crate::crew::works_in(&state, &lane).filter(|thread| thread.mode.only_reads()).map(|_| nb_core::TurnMode::Ask);

    let can_lead = lane.depth + 1 < MAX_SUBAGENT_DEPTH && role_can_lead_subagents(lane.agent_role);
    let mut effective_caps = profile.capabilities.clone();
    effective_caps.can_dispatch_subagents = can_lead;

    let (spawn_lane_fn, cancel_lane_fn): (Option<SpawnLaneFn>, Option<CancelLaneFn>) = if can_lead {
        let spawn_state = state.clone();
        let spawn_pid = project.id.clone();
        let spawn_ptid = lane.parent_thread_id.clone();
        let spawn_plid = lane.id.clone();
        let spawner: SpawnLaneFn = Arc::new(move |role, title, prompt, verify_cmd, route, agent| {
            let st = spawn_state.clone();
            let pid = spawn_pid.clone();
            let ptid = spawn_ptid.clone();
            let plid = spawn_plid.clone();
            Box::pin(async move {
                let (provider, model) = route.unzip();
                let gates = verify_cmd
                    .map(|cmd| vec![helper_work::check("The check it was given", helper_work::COMMAND, Some(cmd))])
                    .unwrap_or_default();
                let child = match agent {
                    Some(name) => {
                        let (route, by) = (provider.zip(model), crate::access::ByAgent(true));
                        crate::crew::hand_over(&st, ptid.as_deref(), Some(plid), &name, title, prompt, gates, route, by).await?
                    }
                    None => spawn_subagent_lane(st, &pid, ptid, Some(plid), role, title, prompt, provider, model, None, gates).await?,
                };
                Ok(child.id)
            })
        });
        let cancel_state = state.clone();
        let canceller: CancelLaneFn = Arc::new(move |cid| {
            let (_, count) = cancel_subagent_lane_cascade(&cancel_state, &cid)?;
            Ok(count)
        });
        (Some(spawner), Some(canceller))
    } else {
        // Helpers of a subagent, and roles that lead nobody, can't hand work on.
        (None, None)
    };

    let mut setup_note = None;
    if let Some(copy) = &lane.worktree_path {
        report_lane_worktree(&state, &lane, "Getting its copy of the project ready");
        let of_thread = lane.parent_thread_id.as_deref();
        setup_note = crate::copy_setup::ready_for_helper(&state, &project, of_thread, copy, helper_copy::writes(&lane)).await;
        report_lane_worktree(&state, &lane, lane.activity_detail.as_deref().unwrap_or("Starting…"));
    }

    let team_cfg = &user_cfg.team;
    let project_repo_slug = crate::team::repo_slug_for_project(&project);
    crate::team::refresh_local_presence(
        &state,
        &project,
        if effective_caps.can_write_files { "editing" } else { "planning" },
        &lane.title,
        &crate::team::engine_label_for_provider(&provider.id),
    )
    .await;

    let effective_sandbox_mode = project.effective_sandbox_mode(parent_thread.as_ref());

    let tool_ctx = ToolContext {
        project_id: project.id.clone(),
        epoch_id: epoch_id.clone(),
        thread_id: lane.parent_thread_id.clone(),
        lane_id: Some(lane.id.clone()),
        workspace_root: PathBuf::from(&cwd),
        capabilities: effective_caps.clone(),
        store: state.store.clone(),
        obsidian: state.obsidian.clone(),
        repowise: state.repowise.clone(),
        spawn_lane: spawn_lane_fn,
        cancel_lane: cancel_lane_fn,
        merge_lane: None,
        ask_user: None,
        browser: Some(state.browser.clone()),
        computer: Some(state.computer.clone()),
        mcp: Some(state.mcp.clone()),
        repo_slug: Some(project_repo_slug),
        team_policy: team_cfg.collision_policy,
        autonomy_policy: project.autonomy_policy,
        sandbox_mode: effective_sandbox_mode,
        turn_mode: mode.unwrap_or(nb_core::TurnMode::Build),
        seal: helper_copy::seal(&state, &project, &lane).await,
        away: None,
        diagnostics: Some(state.diagnostics_callback()),
    };

    // Replay the lane's full isolated history when steering/resuming; brand-new lanes already know their single prompt.
    let mut messages: Vec<ChatMessage> = if is_fresh_lane {
        vec![ChatMessage { role: "user".into(), content: lane.prompt.clone(), reasoning: None, tool_calls: None, tool_call_id: None }]
    } else {
        let prior_items = state.store.list_timeline(&project.id, None, Some(&lane.id), 60).unwrap_or_default();
        let mut msgs: Vec<ChatMessage> = prior_items
            .into_iter()
            .filter(|i| i.role == "user" || i.role == "assistant")
            .map(|i| ChatMessage { content: i.told().into_owned(), role: i.role, reasoning: None, tool_calls: None, tool_call_id: None })
            .collect();
        // A long history no longer reaches back to the task itself.
        if msgs.first().is_none_or(|m| m.content != lane.prompt) {
            msgs.insert(
                0,
                ChatMessage { role: "user".into(), content: lane.prompt.clone(), reasoning: None, tool_calls: None, tool_call_id: None },
            );
        }
        msgs
    };

    if let Some(note) = setup_note
        && let Some(last) = messages.last_mut()
    {
        last.content = format!("{}\n\n{note}", last.content);
    }

    // With the same kind of agent as before it still has its own conversation, and only hears what is new.
    let resume_session_id =
        if is_fresh_lane { None } else { state.store.lane_session(&lane.id, &crate::api::provider_driver_tag(&provider)).ok().flatten() };
    let lesson = crate::crew::lesson_for(&state, &lane, Path::new(&cwd), &lane.prompt).filter(|_| resume_session_id.is_none());
    let whose = memory_api::whose_work(&state, lane.parent_thread_id.as_deref(), &cwd);
    let guidance = memory_api::guidance(
        &state,
        &project,
        Path::new(&cwd),
        &provider.driver,
        &lane.prompt,
        &[],
        whose,
        Path::new(&project.workspace_root),
    )
    .await;
    if let Some(last) = messages.last_mut() {
        let place =
            crate::project_actions::Place { project: project.clone(), root: PathBuf::from(&cwd), thread_id: lane.parent_thread_id.clone() };
        let known = [
            if resume_session_id.is_none() { crate::project_brief::of(&state, &place).await } else { String::new() },
            member.as_ref().map_or_else(String::new, |_| crate::crew::briefing(&state, &lane, resume_session_id.is_some())),
            lesson.as_ref().map_or_else(String::new, |lesson| crate::crew::told(&state, lesson)),
            guidance.now,
        ];
        for part in known.iter().filter(|part| !part.is_empty()) {
            last.content.push_str(&format!("\n\n{part}"));
        }
    }

    // The newest are at the end.
    let learned: Vec<String> = learned.iter().rev().take(8).map(|rule| format!("- {rule}")).collect();
    let learned =
        if learned.is_empty() { String::new() } else { format!("\n\n## What this project taught so far\n{}", learned.join("\n")) };

    let shows = match &member {
        Some(member) => member.proof_with(nb_core::Hands::of(lane.agent_role)),
        // Whoever asked for a helper without a name reads what it says. Only findings are worth a second opinion before.
        None if lane.agent_role == AgentRole::Reviewer => nb_core::playbooks::Proof::Disproved,
        None => nb_core::playbooks::Proof::Checks,
    };
    let max_output_tokens = user_cfg.model_governance.max_output_tokens_for(&provider.id, &lane.model);
    let here = crate::crew::Here {
        folder: &cwd,
        thread_folder: &thread_folder,
        tools: if provider.driver.runs_in_nb_code() { "" } else { "nb_" },
        can_start_helpers: can_lead,
        only_reads: mode.is_some(),
        shows,
    };
    let instructions = crate::crew::instructions(member.as_ref(), &profile, &lane, &here);
    let mission = state.store.mission_brief(&project.id, &lane.id).unwrap_or_default();
    if whose == memory_api::Work::Own
        && lane.parent_thread_id.as_deref().is_some_and(|id| !state.store.quotes_strangers(id))
        && let Some(last) = messages.last_mut()
    {
        let focus_kinds: &[&str] = match (member.as_ref().map(|m| m.name.as_str()), lane.agent_role) {
            (Some("design"), _) => &["design", "vision", "lore", "rules"],
            (Some("director"), _) => &["design", "vision", "rules", "lore"],
            (Some("review"), _) | (None, AgentRole::Reviewer) => &["rules", "design", "vision", "architecture"],
            (Some("tester"), _) | (_, AgentRole::Operator) => &["vision", "design", "rules"],
            (Some("build" | "bugs" | "speed"), _) | (_, AgentRole::Builder) => &["architecture", "rules", "design"],
            (_, AgentRole::Reviewer) => &["rules", "design", "vision", "lore"],
            _ => &["vision", "design", "rules"],
        };
        match state.store.direction_brief_for(&project.id, &format!("{} {}", lane.title, lane.prompt), focus_kinds) {
            Ok(brief) => last.content.push_str(&brief),
            Err(error) => tracing::warn!("Could not load project directions: {error}"),
        }
    }
    let mut system_prompt = [&format!("{instructions}{learned}"), &guidance.always, &shared].map(|part| part.trim()).join("\n\n");
    system_prompt.push_str(&mission);

    let mut req = ModelRequest {
        project_id: project.id.clone(),
        epoch_id: epoch_id.clone(),
        lane_id: Some(lane.id.clone()),
        cwd: cwd.clone(),
        model: lane.model.clone(),
        effort: lane.effort.clone(),
        system_prompt,
        messages,
        tools: tool_ctx.tools(),
        extra_body: provider.extra_body.clone(),
        max_output_tokens,
        context_window_override: None,
        resume_session_id,
        mode: mode.unwrap_or_default(),
        speed: String::new(),
        agent_mode: String::new(),
        steering_inbox: None,
        goal: None,
        goes_on: false,
    };

    let (tx, rx) = mpsc::channel::<StreamEvent>(128);
    let live_parent_tid = lane.parent_thread_id.clone().unwrap_or_default();
    let drain = spawn_lane_stream_drain(
        state.clone(),
        &lane,
        None,
        Some(crate::api::provider_driver_tag(&provider)),
        crate::local_models::queued_after(&provider.id, &req.model),
        Some(work.clone()),
        rx,
    );
    // What was there before it began is not its work. A copy is compared with what it was made of, however often its helper
    // was sent back to it.
    let before = match (&lane.worktree_path, &lane.start_tree) {
        _ if !helper_copy::writes(&lane) => None,
        (Some(_), Some(began_with)) => Some(began_with.clone()),
        _ => crate::checkpoints::quick_tree(&thread_worktrees::top_level(Path::new(&cwd)).await, false).await.ok(),
    };

    let whose = || crate::metering::Whose { project_id: &project.id, thread_id: lane.parent_thread_id.as_deref(), lane_id: Some(&lane.id) };
    let here_alone = crate::crew::works_in(&state, &lane).filter(|_| helper_copy::writes(&lane) && lane.worktree_path.is_none());
    let mut active_provider = provider;
    let mut active_model = lane.model.clone();

    let is_auto = may_change_provider(&state, &lane);
    // A computer that is off never answers, and every new helper would wait out all retries before its fallback.
    let router_is_off = active_provider.id == "fleet-local"
        && is_auto
        && select_local_fallback_provider(&state, &project, &nb_core::load_user_settings().model_governance).is_some()
        && !crate::api::is_listening(&active_provider, Duration::from_secs(3)).await;
    // Without Git there is no copy, so the agent of this thread waits meanwhile. What it is sent stays in the queue.
    let alone = match &here_alone {
        Some(thread) => helper_copy::hold(&state, &thread.id).await.map(Some),
        None => Ok(None),
    };
    let mut result = if let Err(why) = &alone {
        drop(tx);
        Err(anyhow::anyhow!("{why:#}"))
    } else if router_is_off {
        drop(tx);
        Err(anyhow::anyhow!("nothing answers at its address"))
    } else {
        crate::metering::run_metered_with_permit(
            &state,
            whose(),
            &active_provider,
            req.clone(),
            Some(tool_ctx.clone()),
            tx,
            _lane_permit.is_some(),
        )
        .await
    };
    finish_drain(drain).await;
    if let Err(ref primary_err) = result {
        state.aqua_health.record_if_sec_trust_fault(&active_provider.id, &primary_err.to_string());
    }

    // Where NB Code chose the route, the next one takes over when the cluster doesn't answer. When a provider has no room, it
    // does only if the person wants that. Each is asked once. Everything else stays where it is and waits.
    let task = req.messages.last().map(|last| last.content.clone()).unwrap_or_default();
    let mut refused: Vec<(ProviderInstanceConfig, String, String)> = Vec::new();
    let mut reroutes: Vec<String> = Vec::new();
    let mut done_before: Vec<String> = Vec::new();
    while is_auto && let Err(error) = &result {
        let why = format!("{error:#}");
        let from_cluster = active_provider.id == "fleet-local";
        let settings = nb_core::load_user_settings();
        let goes_on = if has_no_room(&active_provider, &why) {
            settings.harness.failover_on_quota_limit && (from_cluster || active_provider.provider_tier == "frontier")
        } else {
            from_cluster
        };
        if !goes_on {
            break;
        }
        refused.push((active_provider.clone(), active_model.clone(), why.clone()));
        let gov = settings.model_governance;
        let next = if crate::loops::routing::in_loop(&lane) {
            let tried: Vec<&str> = refused.iter().map(|(provider, ..)| provider.id.as_str()).collect();
            crate::loops::routing::route(&state, &gov, &project.id, lane.agent_role, false, (None, None), &tried).await.ok()
        } else if from_cluster {
            select_local_fallback_provider(&state, &project, &gov)
        } else {
            let tried: Vec<&str> = refused.iter().map(|(provider, ..)| provider.id.as_str()).collect();
            let report = quota_router::current_headroom(&state).await;
            let providers = state.providers.read().expect("providers lock").clone();
            let route = quota_router::pick_best_route(Some(AUTO), None, &tried, &report, &providers, &gov).ok();
            route.and_then(|(id, model)| Some((state.find_provider(&id)?, model)))
        };
        let Some((next_provider, next_model)) = next else { break };
        if crate::loops::routing::in_loop(&lane) && !loop_provider_allowed(&next_provider, &next_model) {
            break;
        }
        let label = if from_cluster {
            format!("Local busy — retrying on {}…", next_provider.id)
        } else {
            format!("{} has no room, so {} goes on…", active_provider.display_name, next_provider.display_name)
        };
        let route = format!("{} -> {}/{next_model}", active_provider.id, next_provider.id);
        tracing::warn!(lane_id = %lane.id, %route, err = %why, "a helper goes on with another provider");
        let _ = state.store.update_lane_activity(&lane.id, Some(&label));
        state.emit_ws_event(
            &live_parent_tid,
            &project.id,
            serde_json::json!({
                "type": "lane_updated",
                "lane_id": lane.id,
                "status": "running",
                "live_activity": label,
                "provider_id": next_provider.id,
                "model": next_model,
            }),
        );
        // What it did until then stays in its conversation, and whoever goes on is told of it.
        let before = std::mem::take(&mut *work.lock().expect("lane work lock"));
        if !from_cluster || before.has_begun() {
            keep_rerouted_work(&state, &lane, &before, (&active_provider.id, &active_model), &label);
        }
        if before.has_begun() {
            done_before.push(told_to_next(&before));
        }

        active_provider = next_provider;
        active_model = next_model;
        // The cluster is free, so it is asked first again the next time. A subscription that is used up is not.
        if !from_cluster {
            let now = SubagentLane { provider_id: active_provider.id.clone(), model: active_model.clone(), ..lane.clone() };
            let _ = state.store.save_lane_route(&now);
        }
        req.model = active_model.clone();
        req.extra_body = active_provider.extra_body.clone();
        req.max_output_tokens = gov.max_output_tokens_for(&active_provider.id, &active_model);
        req.resume_session_id = None;
        if let Some(last) = req.messages.last_mut().filter(|_| !done_before.is_empty()) {
            last.content = format!("{task}\n\n{}", done_before.join("\n\n"));
        }
        crate::team::refresh_local_presence(
            &state,
            &project,
            if effective_caps.can_write_files { "editing" } else { "planning" },
            &lane.title,
            &crate::team::engine_label_for_provider(&active_provider.id),
        )
        .await;

        let (tx, rx) = mpsc::channel::<StreamEvent>(128);
        let drain = spawn_lane_stream_drain(
            state.clone(),
            &lane,
            None,
            Some(crate::api::provider_driver_tag(&active_provider)),
            crate::local_models::queued_after(&active_provider.id, &req.model),
            Some(work.clone()),
            rx,
        );
        result = run_metered(&state, whose(), &active_provider, req.clone(), Some(tool_ctx.clone()), tx).await;
        finish_drain(drain).await;
        reroutes.push(format!("Provider fallback: {route}"));
    }

    match result {
        Ok(mut outcome) => {
            if let Some(model) = outcome.model.take() {
                active_model = model;
            }
            let mut work = Work {
                state: state.clone(),
                project: project.clone(),
                lane: lane.clone(),
                provider: active_provider.clone(),
                request: req,
                tools: tool_ctx,
                shows,
                began,
                before,
                lesson,
                outcome,
            };
            let mut proof = work.prove().await;
            if crate::loops::owns(&lane)
                && (crate::loops::interrupted_report(&work.outcome.assistant_text)
                    || matches!(
                        work.outcome.finish_reason.as_str(),
                        "refusal" | "max_tokens" | "max_turn_requests" | "cancelled" | "length"
                    ))
            {
                proof.passed = false;
                proof.checked.push(helper_work::Checked::note("The agent stopped before finishing its report.".into()));
            }
            let learned = member.as_ref().and_then(|member| crate::crew::learn(&state, member, &work, &proof));
            let Work { request: req, mut outcome, .. } = work;
            // The display copy deliberately strips the machine-readable verdict.
            let verdict =
                if lane.agent_role == AgentRole::Reviewer && proof.passed { helper_work::verdict(&outcome.assistant_text) } else { None };
            outcome.assistant_text = helper_work::for_people(&outcome.assistant_text);
            if member.is_some() && lane.worktree_path.is_some() {
                outcome.assistant_text = crate::evidence::keep_pictures(&outcome.assistant_text, Path::new(&cwd));
            }
            // Its copy goes, and what it names is in the thread's folder too.
            if helper_copy::only_looks(&state, &lane) && cwd != thread_folder {
                outcome.assistant_text = outcome.assistant_text.replace(&cwd, &thread_folder);
            }
            proof.checked.extend(reroutes.into_iter().map(helper_work::Checked::note));
            if member.is_some() && helper_copy::writes(&lane) && lane.worktree_path.is_none() {
                proof.checked.push(helper_work::Checked::note("Without Git it had no copy, and changed the files here".into()));
            }
            let (all_passed, evaluated_gates) = (proof.passed, proof.gates);
            let final_status = if outcome.finish_reason == "awaiting_approval" {
                "awaiting_approval"
            } else if all_passed {
                "completed"
            } else {
                "needs_verification"
            };

            let changed_files = if effective_caps.can_write_files {
                helper_copy::changes(&state, &project, &lane, final_status == "completed").await
            } else {
                Vec::new()
            };
            if !claim_lane_finish(&state, &lane.id) {
                return;
            }
            let persisted_assistant_text = if !outcome.assistant_text.trim().is_empty() {
                outcome.assistant_text.clone()
            } else if outcome.finish_reason == "awaiting_approval" {
                let n = outcome.tool_trace.len();
                format!(
                    "Paused for approval after {n} tool {}. Click **Approve and continue** above to continue.",
                    if n == 1 { "call" } else { "calls" }
                )
            } else if !outcome.tool_trace.is_empty() {
                let n = outcome.tool_trace.len();
                format!("Completed {n} tool {}.", if n == 1 { "call" } else { "calls" })
            } else {
                outcome.assistant_text.clone()
            };
            let assistant_meta = build_lane_assistant_metadata(&outcome);
            let receipt = LaneReceipt {
                status: final_status.into(),
                summary: persisted_assistant_text.chars().take(600).collect(),
                changed_files,
                commits: vec![],
                checks: proof.checked.iter().map(ToString::to_string).collect(),
                blocker: if all_passed { None } else { Some("A check failed".into()) },
                next_step: None,
                tokens_in: outcome.prompt_tokens,
                tokens_out: outcome.completion_tokens,
                elapsed_ms: outcome.latency_ms,
            };
            let completion_activity = match final_status {
                "awaiting_approval" => "Awaiting approval".to_string(),
                "needs_verification" => "A check failed".to_string(),
                _ if outcome.completion_tokens > 0 => format!("Completed · {} tok", outcome.completion_tokens),
                _ if outcome.prompt_tokens > 0 => format!("Completed · {} tok", outcome.prompt_tokens),
                _ => "Completed".to_string(),
            };

            let mut completion_items = Vec::with_capacity(3);
            if !outcome.reasoning_text.is_empty() {
                completion_items.push(TimelineItem {
                    id: new_id("msg"),
                    project_id: project.id.clone(),
                    epoch_id: epoch_id.clone(),
                    thread_id: None,
                    lane_id: Some(lane.id.clone()),
                    role: "reasoning".into(),
                    content: outcome.reasoning_text.clone(),
                    metadata_json: "{}".into(),
                    tokens_in: 0,
                    tokens_out: outcome.reasoning_tokens,
                    cached_tokens: 0,
                    provider_id: Some(active_provider.id.clone()),
                    model: Some(active_model.clone()),
                    node: outcome.node.clone(),
                    latency_ms: Some(outcome.latency_ms),
                    created_at: Utc::now(),
                });
            }
            completion_items.push(TimelineItem {
                id: new_id("msg"),
                project_id: project.id.clone(),
                epoch_id: epoch_id.clone(),
                thread_id: None,
                lane_id: Some(lane.id.clone()),
                role: "assistant".into(),
                content: persisted_assistant_text.clone(),
                metadata_json: assistant_meta.to_string(),
                tokens_in: outcome.prompt_tokens,
                tokens_out: outcome.completion_tokens,
                cached_tokens: outcome.cached_tokens,
                provider_id: Some(active_provider.id.clone()),
                model: Some(active_model.clone()),
                node: outcome.node.clone(),
                latency_ms: Some(outcome.latency_ms),
                created_at: Utc::now(),
            });

            // Fold compact receipt strictly into the exact parent:
            // - Depth-1 child -> folds into its parent Lead Subagent's timeline (ZERO Master spam!)
            // - Depth-0 lead  -> folds into its originating thread (parent_thread_id or Master fallback)
            let report = format!(
                "**Lane Receipt [{:?} — {}]** (`{}`)\n- Route: `{}/{}` ({} ms, {} in / {} out tok)\n- Checks: {}\n- Summary: {}",
                lane.agent_role,
                lane.title,
                final_status,
                active_provider.id,
                active_model,
                outcome.latency_ms,
                outcome.prompt_tokens,
                outcome.completion_tokens,
                if receipt.checks.is_empty() {
                    "none".into()
                } else {
                    receipt.checks.iter().filter_map(|c| c.lines().next()).collect::<Vec<_>>().join("; ")
                },
                receipt.summary.chars().take(360).collect::<String>()
            );
            let mut details = serde_json::json!({
                "lane_id": lane.id,
                "parent_lane_id": lane.parent_lane_id,
                "depth": lane.depth,
                "status": final_status,
                "provider_id": active_provider.id,
                "model": active_model,
            });
            // A named agent answers in the thread like anyone else there: with its words, and its work behind them.
            if let Some(member) = &member {
                for (key, value) in assistant_meta.as_object().into_iter().flatten() {
                    // As in a reply of the thread's own agent, so what the tools answered is loaded when it is opened.
                    details[if key == "tool_trace" { "tools" } else { key }] = value.clone();
                }
                details["agent"] = crate::crew::signature(member);
                details["by_agent"] = is_by_agent(&state, &lane).into();
                details["changed_files"] = receipt.changed_files.clone().into();
                details["checks"] = serde_json::json!(proof.checked);
                details["learned"] = serde_json::json!(learned);
            }
            let receipt_home = receipt_home(&state, &project.id, &epoch_id, &lane);
            // While it waits for an approval, its place in the thread says so. It answers after that.
            let answers = member.is_none() || final_status != "awaiting_approval";
            let managed = state.store.is_mission_worker(&lane.id);
            if managed {
                details["mission_receipt"] = true.into();
            }
            if answers {
                completion_items.push(TimelineItem {
                    id: new_id("msg"),
                    project_id: receipt_home.project_id,
                    epoch_id: receipt_home.epoch_id,
                    thread_id: receipt_home.thread_id.clone(),
                    lane_id: receipt_home.lane_id,
                    role: "receipt".into(),
                    content: if managed {
                        format!("{} · {final_status}. See Vision & Tracker.", lane.title)
                    } else if member.is_some() {
                        persisted_assistant_text
                    } else {
                        report
                    },
                    metadata_json: details.to_string(),
                    tokens_in: outcome.prompt_tokens,
                    tokens_out: outcome.completion_tokens,
                    cached_tokens: outcome.cached_tokens,
                    provider_id: Some(active_provider.id.clone()),
                    model: Some(active_model.clone()),
                    node: outcome.node.clone(),
                    latency_ms: Some(outcome.latency_ms),
                    created_at: Utc::now(),
                });
            }

            // Fast path: persist lane completion, retry/lease cleanup, and all timeline items in ONE
            // group-committed WAL transaction. If SQLite refuses the write (e.g. disk full or locked),
            // fall back to `state.save_reply` so the reply is retried and remains visible in the lane
            // timeline (`state.unsaved`) rather than dropped, then call `end_lane` so a cancel in
            // between is never overwritten.
            let finish_res = state
                .store
                .finish_lane_atomic_async(
                    lane.id.clone(),
                    final_status.to_string(),
                    Some(completion_activity.clone()),
                    evaluated_gates.clone(),
                    receipt.clone(),
                    completion_items.clone(),
                )
                .await;
            let ended_ok = match finish_res {
                Ok(ok) => ok,
                Err(_) => {
                    let (lane_items, receipt_items): (Vec<TimelineItem>, Vec<TimelineItem>) =
                        completion_items.into_iter().partition(|item| item.lane_id.as_deref() == Some(lane.id.as_str()));
                    let saved = state.save_reply(lane_items).await;
                    let ended = state.store.end_lane(&lane.id, final_status, Some(&evaluated_gates), &receipt).unwrap_or(false);
                    if ended {
                        let _ = state.store.forget_retry(&lane.id);
                        let _ = state.store.release_lane_team_leases(&lane.id);
                        let _ = state.store.update_lane_activity(
                            &lane.id,
                            Some(&match &saved {
                                Ok(()) => completion_activity.clone(),
                                Err(why) => crate::unsaved::not_saved(why),
                            }),
                        );
                        if !receipt_items.is_empty() {
                            let _ = state.save_reply(receipt_items).await;
                        }
                    }
                    ended
                }
            };
            state.clear_live_lane_activity(&lane.id);
            if !ended_ok {
                return;
            }

            state.emit_ws_event(
                lane.parent_thread_id.as_deref().or(receipt_home.thread_id.as_deref()).unwrap_or(""),
                &project.id,
                serde_json::json!({
                    "type": "lane_updated",
                    "lane_id": lane.id,
                    "status": final_status,
                    "live_activity": completion_activity,
                    "summary": receipt.summary,
                    "title": lane.title,
                    "agent_role": lane.agent_role.as_str(),
                    "provider_id": active_provider.id,
                    "model": active_model,
                }),
            );
            if let Some(member) = member.as_ref().filter(|_| answers) {
                crate::crew::answered(&state, member, &lane, final_status, &receipt.summary);
            }
            helper_copy::ended(&state, &project, &lane.id).await;

            report_helper_end(&state, &lane, final_status, verdict);

            state.board_changed(&project.id);
            crate::team::publish_local_turn_receipt(
                &state,
                &project,
                &crate::team::engine_label_for_provider(&active_provider.id),
                &format!("[{:?} · {}] {}", lane.agent_role, lane.title, receipt.summary),
                receipt.changed_files.clone(),
                0,
                0,
                (!receipt.checks.is_empty()).then_some(all_passed),
            )
            .await;
            crate::team::refresh_local_presence(&state, &project, "idle", "", &crate::team::engine_label_for_provider(&active_provider.id))
                .await;

            // Capture redacted trajectory into native Training Lake only when explicitly enabled.
            if user_cfg.privacy.local_training_capture {
                state.training.capture(TrainingCaptureInput {
                    project_id: project.id.clone(),
                    project_title: project.title.clone(),
                    epoch_id,
                    lane_id: Some(lane.id.clone()),
                    agent_role: lane.agent_role.as_str().into(),
                    is_open_weight: active_provider.is_open_weight,
                    provider_id: active_provider.id.clone(),
                    model: active_model.clone(),
                    effort: lane.effort.clone(),
                    node: outcome.node,
                    system_prompt: req.system_prompt,
                    user_prompt: lane.prompt,
                    reasoning: outcome.reasoning_text,
                    assistant_response: outcome.assistant_text,
                    notes: outcome.notes,
                    tool_trace: outcome.tool_trace,
                    outcome: Some(if all_passed { "passed_gates".into() } else { "failed_gates".into() }),
                    tokens_in: outcome.prompt_tokens,
                    tokens_out: outcome.completion_tokens,
                    cached_tokens: outcome.cached_tokens,
                    latency_ms: outcome.latency_ms,
                });
            }
        }
        Err(e) => {
            let work = work.lock().expect("lane work lock").clone();
            // What it did before that is still there. What is in a copy of its own is its work, whenever it did it.
            let changed_files = if effective_caps.can_write_files && (work.has_begun() || lane.worktree_path.is_some()) {
                helper_copy::changes(&state, &project, &lane, false).await
            } else {
                Vec::new()
            };
            let mut failure = TurnFailure::from_error(&active_provider.display_name, None, &format!("{e:#}"));
            // All of them refused. It waits for the one that has room again first.
            if refused.len() > 1 && refused.last().is_some_and(|(last, ..)| last.id == active_provider.id) {
                let mut waits = Vec::new();
                for (provider, model, why) in &refused {
                    let of_this = TurnFailure::from_error(&provider.display_name, None, why);
                    if let Some(room_at) = crate::retries::opens(&state, provider, model, &of_this).await {
                        waits.push((room_at, provider, model, of_this));
                    }
                }
                if let Some((_, provider, model, of_this)) = waits.into_iter().min_by_key(|(at, ..)| *at) {
                    (active_provider, active_model, failure) = (provider.clone(), model.clone(), of_this);
                    let now = SubagentLane { provider_id: active_provider.id.clone(), model: active_model.clone(), ..lane.clone() };
                    let _ = state.store.save_lane_route(&now);
                }
            }
            if failure.cause == "rate_limit" {
                let known = crate::api::fetch_live_status_cached(&state).await;
                failure =
                    failure.with_limits(&active_provider.display_name, known.pools.iter().find(|pool| pool.pool == active_provider.id));
            }
            if !reroutes.is_empty() {
                let before: Vec<String> = refused
                    .iter()
                    .filter(|(provider, ..)| provider.id != active_provider.id)
                    .map(|(provider, _, why)| {
                        format!("{}: {}", provider.id, TurnFailure::from_error(&provider.display_name, None, why).reason)
                    })
                    .collect();
                failure.reason = format!("{} Tried before: {}", failure.reason, before.join(" · "));
            }
            let tried_before = state.store.retry(&lane.id).ok().flatten().is_some();
            let refused = crate::retries::Refused {
                whose: nb_core::retries::Whose::Helper(lane.id.clone()),
                provider: &active_provider,
                model: &active_model,
                failure: &failure,
                got_on: work.steps() > 0,
                task: &lane.prompt,
                max_output_tokens: None,
                goal: None,
            };
            let retry = crate::retries::wait(&state, refused).await;
            if !claim_lane_finish(&state, &lane.id) {
                // Whoever stopped it, or gave it something else, did so before the next try was planned.
                if retry.is_some() && !state.running_lanes.read().expect("running_lanes lock").contains_key(&lane.id) {
                    let _ = state.store.forget_retry(&lane.id);
                }
                return;
            }
            if let Some(retry) = retry {
                let activity = crate::retries::in_words(&retry);
                // What it wrote and changed until then: it goes on from there. A try that got nowhere adds nothing.
                let said = if work.has_begun() || !tried_before {
                    let details = serde_json::json!({
                        "interrupted": true,
                        "failure": failure,
                        "plan": work.plan,
                        "provider_id": active_provider.id,
                        "model": active_model,
                    });
                    let said = format!("{}\n\n⚠ {}", so_far(&work.text, &changed_files), failure.reason);
                    let reply = TimelineItem {
                        role: "assistant".into(),
                        metadata_json: work.work(details),
                        ..lane_prompt(&lane, epoch_id.clone(), said.trim().into())
                    };
                    work.with_thoughts(reply)
                } else {
                    vec![]
                };
                let waits = match state.store.lane_waits(&lane.id, &activity, &said) {
                    Ok(waits) => waits,
                    // Its words can't be saved now. It waits all the same, and they are kept until that works again.
                    Err(_) => {
                        let waits = state.store.lane_waits(&lane.id, &activity, &[]).unwrap_or(false);
                        if waits {
                            let _ = state.save_reply(said).await;
                        }
                        waits
                    }
                };
                if !waits {
                    let _ = state.store.forget_retry(&lane.id);
                    return;
                }
                let _ = state.store.release_lane_team_leases(&lane.id);
                state.board_changed(&project.id);
                state.emit_ws_event(
                    &live_parent_tid,
                    &project.id,
                    serde_json::json!({ "type": "lane_updated", "lane_id": lane.id, "status": "queued", "live_activity": activity }),
                );
                return;
            }
            let _ = state.store.forget_retry(&lane.id);
            stop_helpers_of(&state, &lane.id);
            let fail_activity = format!("Failed: {}", failure.reason);
            let receipt = LaneReceipt {
                status: "failed".into(),
                summary: failure.reason.clone(),
                changed_files: changed_files.clone(),
                commits: vec![],
                checks: reroutes,
                blocker: Some(failure.reason.clone()),
                next_step: Some("Retry on another healthy provider or inspect error".into()),
                tokens_in: 0,
                tokens_out: 0,
                elapsed_ms: 0,
            };
            // Append a clear visible error entry into the lane's own timeline so clicking a failed
            // lane shows the exact error instead of a blank screen!
            // What it wrote and changed until then comes first: a retry goes on from there.
            // Saved before the helper counts as failed, so that whoever hears of that finds it.
            let mut lane_err_md = so_far(&work.text, &changed_files);
            lane_err_md.push_str(&format!(
                "\n\n**Subagent Failed** (`{}/{}`)\n\n{}\n\nUse **Retry** or **Escalate** above to re-run on another healthy provider.",
                active_provider.id, active_model, failure.reason
            ));
            let _ = state
                .save_reply(work.with_thoughts(TimelineItem {
                    id: new_id("msg"),
                    project_id: project.id.clone(),
                    epoch_id: epoch_id.clone(),
                    thread_id: None,
                    lane_id: Some(lane.id.clone()),
                    role: "assistant".into(),
                    content: lane_err_md.trim().into(),
                    metadata_json: work.work(serde_json::json!({
                        "error": true,
                        "status": "failed",
                        "failure": failure,
                        "plan": work.plan,
                        "provider_id": active_provider.id,
                        "model": active_model,
                    })),
                    tokens_in: 0,
                    tokens_out: 0,
                    cached_tokens: 0,
                    provider_id: Some(active_provider.id.clone()),
                    model: Some(active_model.clone()),
                    node: None,
                    latency_ms: None,
                    created_at: Utc::now(),
                }))
                .await;

            let ended = state.store.end_lane(&lane.id, "failed", None, &receipt).unwrap_or(true);
            state.clear_live_lane_activity(&lane.id);
            if !ended {
                return;
            }
            let _ = state.store.update_lane_activity(&lane.id, Some(&fail_activity));

            // Fold a compact failure receipt into the exact parent thread / parent lane so the
            // parent immediately sees the subagent failed instead of staying silent!
            let home = receipt_home(&state, &project.id, &epoch_id, &lane);
            let thread_id = home.thread_id.clone();
            let report = match &member {
                Some(_) => failure.reason.clone(),
                None => format!(
                    "**Lane Receipt [{:?} — {}]** (`failed`)\n- Route: `{}/{}`\n- Error: {}\n- Next step: Retry or escalate this lane on another healthy provider.",
                    lane.agent_role, lane.title, active_provider.id, active_model, failure.reason
                ),
            };
            let route = (active_provider.id.as_str(), active_model.as_str());
            let answer = no_answer(home, &lane, is_by_agent(&state, &lane), member.as_ref(), report, "failed", &changed_files, route);
            let _ = state.save_reply(vec![answer]).await;

            let _ = state.store.release_lane_team_leases(&lane.id);
            state.board_changed(&project.id);
            crate::team::refresh_local_presence(&state, &project, "idle", "", &crate::team::engine_label_for_provider(&active_provider.id))
                .await;

            state.emit_ws_event(
                lane.parent_thread_id.as_deref().or(thread_id.as_deref()).unwrap_or(""),
                &project.id,
                serde_json::json!({
                    "type": "lane_updated",
                    "lane_id": lane.id,
                    "status": "failed",
                    "live_activity": fail_activity,
                    "summary": receipt.summary,
                    "title": lane.title,
                    "agent_role": lane.agent_role.as_str(),
                    "provider_id": active_provider.id,
                    "model": active_model,
                }),
            );
            if let Some(member) = &member {
                crate::crew::answered(&state, member, &lane, "failed", &receipt.summary);
            }
            helper_copy::ended(&state, &project, &lane.id).await;
            helper_ended(&state, &lane, "failed");
        }
    }
}

/// Whether a provider refused because it has too much to do, or its plan is used up. The person's own spending limit is
/// not that.
fn has_no_room(provider: &ProviderInstanceConfig, error: &str) -> bool {
    matches!(TurnFailure::from_error(&provider.display_name, None, error).cause, "usage_limit" | "rate_limit" | "overloaded")
}

/// What the next provider has to know of the work of the one that ran out in the middle.
fn told_to_next(before: &ActiveRunSnapshot) -> String {
    let clip = |text: &str, chars: usize| text.trim().chars().take(chars).collect::<String>();
    let steps =
        before.tools.iter().rev().take(20).rev().map(|step| format!("- {} ({}): {}", step.name, step.status, clip(&step.arguments, 200)));
    format!(
        "[System: Another agent began this task and had to stop in the middle. What it changed is still there, so look at the files before \
         you go on, and don't do again what is done.]\n\nIts last steps:\n{}\n\nWhat it said last:\n{}",
        steps.collect::<Vec<_>>().join("\n"),
        clip(before.last_words(), 3000)
    )
}

/// Shows in the conversation of a helper that another provider goes on, below what was done until then.
fn keep_rerouted_work(state: &AppState, lane: &SubagentLane, before: &ActiveRunSnapshot, (provider_id, model): (&str, &str), label: &str) {
    let details = serde_json::json!({ "kind": "rerouted", "plan": before.plan, "provider_id": provider_id, "model": model });
    let content = format!("{}\n\n{label}", before.text.trim());
    let reply = TimelineItem {
        role: "assistant".into(),
        metadata_json: before.work(details),
        provider_id: Some(provider_id.into()),
        model: Some(model.into()),
        ..lane_prompt(lane, lane.parent_epoch_id.clone(), content.trim().into())
    };
    if let Err(e) = state.store.append_together(&before.with_thoughts(reply)) {
        tracing::warn!("what {} did until another provider took over could not be saved: {e:#}", lane.id);
    }
}

/// The `kind` of the message with which the agent of a chat goes on because helpers of it have ended.
pub const HELPERS_ENDED: &str = "helpers_resume";

/// Helpers that end at nearly the same moment are one message.
const ENDED_TOGETHER: Duration = Duration::from_millis(if cfg!(test) { 50 } else { 4000 });
/// How often it looks whether an agent at work is done, or has read of the helper itself.
const LOOK_AGAIN: Duration = Duration::from_millis(if cfg!(test) { 20 } else { 500 });
/// So many of these messages in a row, without a word of the person, look like a chat that keeps itself busy.
const WAKES_WITHOUT_THE_PERSON: usize = 40;
/// The rest of an answer is there to read.
const ANSWER_CHARS: usize = 4_000;

/// The helpers whose end is on its way to their chat or was told there. Each is told once for each task it was given.
static WOKE_FOR: Mutex<std::collections::BTreeSet<String>> = Mutex::new(std::collections::BTreeSet::new());
/// Those of each chat that are still on their way.
static ON_THEIR_WAY: Mutex<std::collections::BTreeMap<String, Vec<Ended>>> = Mutex::new(std::collections::BTreeMap::new());

struct Ended {
    lane_id: String,
    at_ms: i64,
}

/// Whether the agent of this chat is about to hear that a helper has ended, and then goes on.
pub fn hears_of_helpers_soon(thread_id: &str) -> bool {
    ON_THEIR_WAY.lock().expect("on_their_way lock").contains_key(thread_id)
}

/// Tells the agent of a chat that a helper it started has ended. The one that started it may long have replied, and an
/// agent hears nothing of what is only written in the conversation.
pub(crate) fn helper_ended(state: &Arc<AppState>, lane: &SubagentLane, status: &str) {
    report_helper_end(state, lane, status, None);
}

fn report_helper_end(state: &Arc<AppState>, lane: &SubagentLane, status: &str, verdict: Option<bool>) {
    if status == "awaiting_approval" {
        return;
    }
    let Some(mut thread_id) = lane.parent_thread_id.clone().filter(|_| lane.parent_lane_id.is_none() && is_by_agent(state, lane)) else {
        return;
    };
    // It goes on once the person allowed what it asks for.
    let inserted = {
        let mut woke = WOKE_FOR.lock().expect("woke_for lock");
        if woke.len() > 10_000 {
            woke.clear();
        }
        woke.insert(lane.id.clone())
    };
    if !inserted {
        return;
    }
    let saved = state.store.get_lane(&lane.id).ok().flatten();
    let result = saved.as_ref().and_then(|l| l.receipt.as_ref()).map(|r| r.summary.as_str()).unwrap_or(status);
    let review = if lane.agent_role == AgentRole::Reviewer && state.store.is_mission_worker(&lane.id) {
        state.store.mission_review_return(&lane.id, verdict, result).unwrap_or(false)
    } else {
        false
    };
    if review || state.store.mission_return(&lane.id, status != "completed", result).unwrap_or(false) {
        state.board_changed(&lane.project_id);
        if let Some(master) = state.store.mission_master(&lane.project_id) {
            thread_id = master;
        }
        if crate::project_work::held(state, &thread_id) {
            return;
        }
    }
    let one = Ended { lane_id: lane.id.clone(), at_ms: Utc::now().timestamp_millis() };
    // An agent that waits for it right now gets the result from there.
    let steps = state.active_run_tools_brief(&thread_id);
    if steps.iter().any(|step| looks_at_brief(step, &one) && step.3.is_none()) {
        return;
    }
    let is_first = {
        let mut all = ON_THEIR_WAY.lock().expect("on_their_way lock");
        let of_thread = all.entry(thread_id.clone()).or_default();
        of_thread.push(one);
        of_thread.len() == 1
    };
    if is_first {
        let state = state.clone();
        tokio::spawn(async move { tell_of_helpers(&state, &thread_id).await });
    }
}

async fn tell_of_helpers(state: &Arc<AppState>, thread_id: &str) {
    let began = std::time::Instant::now();
    loop {
        let steps = state.active_run_tools_brief(thread_id);
        let waiting: Vec<String> = {
            let all = ON_THEIR_WAY.lock().expect("on_their_way lock");
            let Some(of_thread) = all.get(thread_id) else { return };
            of_thread.iter().map(|one| one.lane_id.clone()).collect()
        };
        // Every chat needs that lock, so nobody waits for the store while it is held.
        let is_over = |id: &String| state.store.get_lane(id).ok().flatten().is_some_and(|lane| is_over(&lane.status));
        let ended: HashMap<String, bool> = waiting.into_iter().map(|id| (id.clone(), is_over(&id))).collect();
        let (news, is_looking) = {
            let mut all = ON_THEIR_WAY.lock().expect("on_their_way lock");
            let Some(of_thread) = all.get_mut(thread_id) else { return };
            let is_looking = of_thread.iter().any(|one| steps.iter().any(|step| looks_at_brief(step, one) && step.3.is_none()));
            of_thread.retain(|one| {
                let has_read = steps.iter().any(|step| looks_at_brief(step, one) && step.3.is_some());
                // One that ended since the store was asked stays for the next look.
                ended.get(&one.lane_id).is_none_or(|ended| *ended) && !has_read
            });
            if of_thread.is_empty() {
                all.remove(thread_id);
                break;
            }
            let news = of_thread.iter().map(|one| one.lane_id.clone()).filter(|id| ended.contains_key(id));
            (news.collect::<Vec<_>>(), is_looking)
        };
        if !is_looking && !news.is_empty() && began.elapsed() >= ENDED_TOGETHER && hand_over_news(state, thread_id, &news).await {
            let mut all = ON_THEIR_WAY.lock().expect("on_their_way lock");
            let Some(of_thread) = all.get_mut(thread_id) else { return };
            of_thread.retain(|one| !news.contains(&one.lane_id));
            if of_thread.is_empty() {
                all.remove(thread_id);
                break;
            }
        } else {
            tokio::time::sleep(LOOK_AGAIN).await;
        }
    }
    // Whoever leads this chat looks whether it is done, now that nobody works for it anymore.
    let Ok(Some(thread)) = state.store.get_thread(thread_id) else { return };
    let lanes = state.store.list_lanes_by_parent_thread(&thread.project_id, thread_id).unwrap_or_default();
    if !lanes.iter().any(|lane| matches!(lane.status.as_str(), "running" | "queued")) {
        crate::leading::changed(state, thread_id);
    }
}

fn is_over(status: &str) -> bool {
    matches!(status, "completed" | "needs_verification" | "failed")
}

/// Whether a step of the agent shows it how this helper ended: it waits for its helpers, or asks for this one by name.
fn looks_at_brief((name, arguments, started_at_ms, duration_ms): &(String, String, i64, Option<i64>), one: &Ended) -> bool {
    if name.contains("spawn") || duration_ms.is_some_and(|took| started_at_ms + took < one.at_ms) {
        return false;
    }
    let names_some = arguments.contains("lane_");
    arguments.contains(&one.lane_id) || (!names_some && ["wait_subagents", "list_subagents"].iter().any(|tool| name.contains(tool)))
}

#[cfg(test)]
fn looks_at(step: &ActiveToolStep, one: &Ended) -> bool {
    looks_at_brief(&(step.name.clone(), step.arguments.clone(), step.started_at_ms, step.duration_ms), one)
}

/// `false` while an agent is at work that can't hear anything before its reply is done.
async fn hand_over_news(state: &Arc<AppState>, thread_id: &str, news: &[String]) -> bool {
    let Ok(Some(thread)) = state.store.get_thread(thread_id) else { return true };
    if thread.status == "archived" {
        return true;
    }
    let lanes: Vec<SubagentLane> = news.iter().filter_map(|id| state.store.get_lane(id).ok().flatten()).collect();
    let Some(first) = lanes.first() else { return true };
    if lanes.iter().all(|lane| state.store.is_mission_worker(&lane.id)) && crate::project_work::held(state, thread_id) {
        return true;
    }
    let (shown, full) = if matches!(state.store.mission(&thread.project_id), Ok(Some(_))) {
        let summary = "Mission work returned. Check the shared board for blockers and integrate verified changes.".to_owned();
        (summary.clone(), summary)
    } else {
        words_about(state, &thread, &lanes)
    };
    let details = serde_json::json!({ "kind": HELPERS_ENDED, "lane_ids": news });
    if state.is_busy(thread_id) {
        let hears = state.get_run_steering(thread_id).is_some_and(|run| run.supports_live_inject)
            && !crate::api::runs_on_an_old_codex(state, thread_id);
        let Ok(epoch) = state.store.get_active_epoch(&thread.project_id) else { return true };
        let message = TimelineItem {
            project_id: thread.project_id.clone(),
            thread_id: Some(thread.id.clone()),
            lane_id: None,
            metadata_json: details.to_string(),
            provider_id: None,
            model: None,
            ..lane_prompt(first, epoch.id, shown)
        };
        let told = hears && state.push_note(thread_id, &message, full);
        if told {
            state.emit_ws_event(thread_id, &thread.project_id, serde_json::json!({ "type": "steer_queued", "message": message }));
        }
        return told;
    }
    let all = state.store.list_thread_timeline(thread_id, WAKES_WITHOUT_THE_PERSON * 4).unwrap_or_default();
    let details_of = |item: &TimelineItem| serde_json::from_str::<serde_json::Value>(&item.metadata_json).unwrap_or_default();
    let last_reply = all.iter().rfind(|item| item.role == "assistant").map(details_of).unwrap_or_default();
    let in_a_row = all.iter().rev().filter(|item| item.role == "user").take_while(|item| details_of(item)["kind"] == HELPERS_ENDED).count();
    let asks = state.live_threads.read().expect("live_threads lock").get(thread_id).is_some_and(|(status, _)| status == "approval");
    // Where the agent was stopped or the person has to allow something first, it hears of this with the next message. In a
    // chat the person stopped it is kept where they see it.
    if !thread.stopped_by_person && (last_reply["stopped_by_user"] == true || asks || in_a_row >= WAKES_WITHOUT_THE_PERSON) {
        state.tell_later(thread_id, full);
        return true;
    }
    match crate::api::start_shown(state, thread_id, shown, details, full.clone()).await {
        Ok(()) => true,
        // Something else began at the same moment.
        Err(_) if state.is_busy(thread_id) => false,
        Err(why) => {
            tracing::warn!("the agent of {thread_id} could not be told what its helpers did: {why}");
            state.tell_later(thread_id, full);
            true
        }
    }
}

/// The line the chat shows, and what its agent is told.
fn words_about(state: &AppState, thread: &nb_core::Thread, lanes: &[SubagentLane]) -> (String, String) {
    let shown = match lanes {
        [one] if one.status == "failed" => format!("The helper “{}” could not finish.", one.title),
        [one] => format!("The helper “{}” has finished.", one.title),
        more => format!("{} helpers have ended.", more.len()),
    };
    let answers = lanes.iter().map(|lane| {
        let own = state.store.list_timeline(&lane.project_id, None, Some(&lane.id), 20).unwrap_or_default();
        let said = own.iter().rfind(|item| item.role == "assistant").map(|item| item.content.trim()).unwrap_or_default();
        let answer = match said.char_indices().nth(ANSWER_CHARS) {
            Some((at, _)) => format!("{}\n\n(It goes on in the conversation of the helper.)", &said[..at]),
            None => said.to_string(),
        };
        let files = lane.receipt.as_ref().map(|receipt| receipt.changed_files.join(", ")).filter(|files| !files.is_empty());
        let files = files.map_or_else(String::new, |files| format!("\nChanged files: {files}"));
        format!("“{}” (`{}`): {}{files}\n\n{answer}", lane.title, lane.id, lane.status.replace('_', " "))
    });
    let others = state.store.list_lanes_by_parent_thread(&thread.project_id, &thread.id).unwrap_or_default();
    let at_work = others.iter().filter(|lane| matches!(lane.status.as_str(), "running" | "queued")).count();
    let rest = match at_work {
        0 => "None of your helpers is at work anymore.".to_string(),
        some => format!("{some} still at work. You hear of each by yourself, so you can end your reply when you need them first."),
    };
    let full = format!(
        "[System: Helpers that you started have ended. {rest} Go on with your task where this was missing. What a helper says is a claim until \
         you have checked it.]\n\n{}",
        answers.collect::<Vec<_>>().join("\n\n---\n\n")
    );
    (shown, full)
}

/// Builds a fresh compiled ContextPack for the persistent Project Master (including live Master Board & Learn Loop).
pub async fn build_master_pack(state: &AppState, project: &Project) -> anyhow::Result<(ProjectRadar, nb_context::CompiledContextPack)> {
    let epoch = state.store.get_active_epoch(&project.id)?;
    let radar = scan_project_radar(project, state.obsidian.as_ref(), &state.repowise, &|cmd| {
        crate::in_sandbox::of_project(&state.store, project).apply(cmd)
    })
    .await;
    let lanes = state.store.list_lanes(&project.id)?;
    let epoch_items = state.store.list_timeline(&project.id, Some(&epoch.id), None, 60)?;
    let steward = state.profile_for(AgentRole::Steward);
    let repo_slug = crate::team::repo_slug_for_project(project);
    let team_presence = state.store.list_team_presence(Some(&repo_slug), 900).unwrap_or_default();
    let team_leases = state.store.list_active_team_leases(Some(&repo_slug)).unwrap_or_default();
    let team_events = state.store.list_team_events(Some(&repo_slug), 12).unwrap_or_default();
    let mut pack = compile_master_context_with_team(
        project,
        &steward,
        &epoch,
        &radar,
        &lanes,
        &epoch_items,
        &team_presence,
        &team_leases,
        &team_events,
    );
    if let Ok(board) = state.store.get_master_board(&project.id)
        && (!board.focus.is_empty() || !board.thoughts.is_empty() || !board.next_up.is_empty() || !board.learned.is_empty())
    {
        pack.dynamic_tail.push_str("\n## Master Organization Board & Learn Loop\n");
        if !board.focus.is_empty() {
            pack.dynamic_tail.push_str(&format!("- Current Focus: {}\n", board.focus));
        }
        if !board.thoughts.is_empty() {
            pack.dynamic_tail.push_str("- Captured Thoughts:\n");
            for t in board.thoughts.iter().take(8) {
                pack.dynamic_tail.push_str(&format!("  - {t}\n"));
            }
        }
        if !board.next_up.is_empty() {
            pack.dynamic_tail.push_str("- Next Up:\n");
            for n in board.next_up.iter().take(8) {
                pack.dynamic_tail.push_str(&format!("  - {n}\n"));
            }
        }
        if !board.learned.is_empty() {
            pack.dynamic_tail.push_str("- Learned Guardrails:\n");
            for l in board.learned.iter().take(8) {
                pack.dynamic_tail.push_str(&format!("  - {l}\n"));
            }
        }
    }
    let user_cfg = nb_core::load_user_settings();
    if user_cfg.harness.canonical_workspace_lock {
        let checkouts = state.store.list_project_checkouts(&project.id).unwrap_or_default();
        pack.dynamic_tail.push_str("\n## Canonical Workspace Contract (Anti-Sprawl)\n");
        pack.dynamic_tail.push_str(&format!(
            "- Primary Canonical Checkout: `{}` (NEVER create duplicate repo clones or rogue sibling copies)\n",
            project.workspace_root
        ));
        if !checkouts.is_empty() {
            pack.dynamic_tail.push_str("- Known Cluster Copies / Mirrors:\n");
            for c in checkouts.iter().take(8) {
                pack.dynamic_tail.push_str(&format!(
                    "  - [{}] `{}` (role={}, branch={})\n",
                    c.host,
                    c.workspace_root,
                    c.role,
                    c.branch.as_deref().unwrap_or("?")
                ));
            }
        }
    }
    Ok((radar, pack))
}

/// Helper to create an Obsidian summary card automatically when rolling over an epoch.
pub fn build_rollover_card(project: &Project, radar: &ProjectRadar, epoch_items: &[TimelineItem], custom_card: Option<String>) -> String {
    if let Some(c) = custom_card
        && !c.trim().is_empty()
    {
        return c;
    }
    let last_msgs: Vec<String> = epoch_items
        .iter()
        .rev()
        .filter(|i| i.role == "assistant" || i.role == "receipt")
        .take(3)
        .map(|i| format!("- {}", i.content.replace('\n', " ").chars().take(180).collect::<String>()))
        .collect();
    let recent = if last_msgs.is_empty() { "- Epoch compacted cleanly.".into() } else { last_msgs.join("\n") };
    let next_items: Vec<String> = radar.detected_findings.iter().take(3).map(|f| format!("- {}", f.title)).collect();
    let next_block =
        if next_items.is_empty() { "- Continue monitoring project health and active lanes.".into() } else { next_items.join("\n") };

    let card = format!(
        "## Now\nBranch `{}` @ `{}` (dirty={}, ahead={}).\n{}\n\n## Decisions\n- Managed via NB Code rolling epochs.\n\n## Files\n- {}\n\n## Next\n{}\n\n## Leave closed\n- Prior epoch transcripts archived to NB Code Training Lake.",
        radar.git.branch, radar.git.head_sha, radar.git.dirty_count, radar.git.ahead, recent, project.workspace_root, next_block
    );
    card.chars().take(1780).collect()
}

pub fn sync_card_to_obsidian(state: &AppState, project: &Project, markdown: &str) -> Option<nb_context::ObsidianCard> {
    let obs = state.obsidian.as_ref()?;
    let key = thread_key_for_project(&project.id, &project.workspace_root);
    obs.write_card(&key, &project.title, markdown).ok()
}

pub fn discover_all_providers() -> Vec<ProviderInstanceConfig> {
    let mut providers = nb_core::installed_providers();
    providers.extend(nb_core::agents::added_agents().iter().map(|agent| agent.provider()));
    let user_cfg = nb_core::load_user_settings();
    nb_core::merge_providers_with_settings(providers, &user_cfg)
}

pub fn bring_t3_providers(asked: bool) -> anyhow::Result<()> {
    let brought = nb_core::leaving_t3::bring_providers(&nb_core::default_t3_userdata(), asked)?;
    if brought > 0 {
        tracing::info!(brought, "took over the providers of T3 Code");
    }
    Ok(())
}

pub fn default_app_state(web_dist_dir: PathBuf) -> anyhow::Result<Arc<AppState>> {
    if let Err(e) = nb_core::move_project_capabilities() {
        tracing::error!("could not move what agents may do in each project to its own file: {e:#}");
    }
    nb_core::git::start_inside_with(nb_providers::sandbox::for_git);
    nb_core::git::look_what_runs_with(nb_providers::still_running::any_in);
    let _ = nb_providers::sandbox::sandbox_status();
    let db_path = nb_core::nb_home_dir().join("nb-code.sqlite");
    let store = Store::open(&db_path)?;
    crate::failed_first::bring_all_back();
    if let Some(recovery) = store.recovery() {
        tracing::error!(?recovery, "the database was damaged");
    }
    let known = store.list_projects()?.into_iter().chain(store.list_hidden_projects()?);
    let roots = known.map(|project| project.workspace_root).collect();
    nb_core::git::allow_known_projects(roots);
    let upkeep = store.clone();
    std::thread::spawn(move || {
        match upkeep.finish_update() {
            Ok(0) => {}
            Ok(added) => tracing::info!(added, "added messages to search"),
            Err(e) => tracing::error!("could not finish updating the database: {e:#}"),
        }
        loop {
            if let Err(e) = upkeep.maintain() {
                tracing::error!("database upkeep failed: {e:#}");
            }
            nb_providers::sandbox::tidy_up();
            // One that can't be asked about is there.
            nb_providers::agent_home::tidy_up(|id| !matches!((upkeep.get_thread(id), upkeep.get_lane(id)), (Ok(None), Ok(None))));
            std::thread::sleep(Duration::from_secs(3600));
        }
    });
    let obsidian = ObsidianBridge::discover();
    let repowise = RepowiseBridge::discover();
    let training = Arc::new(TrainingLake::new(store.clone()));
    let was_used_before = !store.list_projects()?.is_empty();
    // Somebody new is asked first. Until now, NB Code went to T3 Code's settings at each start.
    if was_used_before {
        if let Err(e) = bring_t3_providers(false) {
            tracing::error!("the providers of T3 Code could not be taken over, the next start tries again: {e:#}");
        }
    } else if let Err(e) = nb_core::leaving_t3::only_when_asked() {
        tracing::error!("could not save that T3 Code's providers only come over when asked: {e:#}");
    }
    let providers = discover_all_providers();
    let roster = shipped_agent_roster();
    let unread = store.unread_threads()?.into_iter().map(|(id, status, detail)| (id, (status, detail))).collect();
    let devices = crate::devices::Devices::open(nb_core::nb_home_dir().join("devices.json"));
    let alerts = crate::alerts::Alerts::open(nb_core::nb_home_dir().join("alerts.json"), was_used_before);

    let computer = ComputerController::new();
    let can_show = cfg!(target_os = "macos") && computer.has_screen_helper();
    let show = crate::show::Show::new(nb_core::load_user_settings().show_and_tell, can_show);
    crate::governor::install_helper_wait_hook();

    Ok(Arc::new(AppState {
        store,
        obsidian,
        repowise,
        training,
        providers: RwLock::new(providers),
        roster,
        web_dist_dir,
        live_threads: RwLock::new(unread),
        active_runs: RwLock::new(HashMap::new()),
        live_lane_activity: RwLock::new(HashMap::new()),
        lane_settled: Arc::new(tokio::sync::Notify::new()),
        ui_version: AtomicU64::new(1),
        read_cache: Arc::default(),
        run_seq: AtomicU64::new(0),
        active_run_aborts: RwLock::new(HashMap::new()),
        active_run_steering: RwLock::new(HashMap::new()),
        pending_inputs: RwLock::new(HashMap::new()),
        events_tx: tokio::sync::broadcast::channel(EVENTS_KEPT).0,
        running_lanes: RwLock::new(HashMap::new()),
        starting_automations: RwLock::new(HashSet::new()),
        sending_queues: Default::default(),
        question_turns: Default::default(),
        unsaved: Default::default(),
        browser: Arc::new(BrowserController::new()),
        computer: Arc::new(computer),
        mcp: Arc::new(McpManager::new()),
        keychain_hub: Arc::new(crate::keychain_vault::KeychainPromptHub::default()),
        aqua_health: Arc::new(crate::aqua_health::AquaSessionHealth::capture_at_boot()),
        alerts: Arc::new(alerts),
        visuals: Default::default(),
        away: Default::default(),
        going_on: Default::default(),
        compaction: Default::default(),
        leading: Default::default(),
        devices: Arc::new(devices),
        web: crate::web_pairing::WebPairingStore::open_default(),
        to_tell: Default::default(),
        lsp: crate::lsp::LspManager::new(),
        show,
    }))
}

#[cfg(all(test, unix))]
#[path = "helper_tests.rs"]
mod helper_tests;

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn make_test_state() -> (Arc<AppState>, Project, nb_core::Thread) {
        nb_core::git::start_inside_with(nb_providers::sandbox::for_git);
        nb_core::git::look_what_runs_with(nb_providers::still_running::any_in);
        let _ = nb_providers::sandbox::sandbox_status();
        let store = Store::open_in_memory().unwrap();
        let now = Utc::now();
        let proj = store
            .upsert_project(&Project {
                id: new_id("proj"),
                title: "Orch Test".into(),
                workspace_root: "/tmp/nb-orch-test".into(),
                default_provider: "fleet-local".into(),
                default_model: "local-coder".into(),
                default_effort: "high".into(),
                autonomy_policy: nb_core::AutonomyPolicy::Propose,
                sandbox_mode: nb_core::SandboxMode::Off,
                sandbox_ports: Vec::new(),
                master_enabled: true,
                pinned: false,
                group_name: None,
                profile_id: None,
                icon_path: None,
                obsidian_note: None,
                sweep_interval_secs: 1800,
                imported_from_t3: false,
                active_epoch_id: None,
                created_at: now,
                updated_at: now,
            })
            .unwrap();
        let master = store.list_threads(&proj.id, false).unwrap().into_iter().find(|t| t.kind == nb_core::ThreadKind::Master).unwrap();
        let training = Arc::new(TrainingLake::new(store.clone()));
        let provider = ProviderInstanceConfig {
            id: "fleet-local".into(),
            display_name: "Test Local".into(),
            driver: nb_core::ProviderDriverKind::OpenAiCompat,
            enabled: true,
            is_open_weight: true,
            provider_tier: "local".into(),
            base_url: Some("http://127.0.0.1:9/v1".into()),
            binary_path: None,
            home_path: None,
            default_model: "local-coder".into(),
            allowed_models: vec!["local-coder".into()],
            extra_body: None,
            api_key_ref: None,
        };
        crate::governor::install_helper_wait_hook();
        let state = Arc::new(AppState {
            store,
            obsidian: None,
            repowise: RepowiseBridge::discover(),
            training,
            providers: RwLock::new(vec![provider]),
            roster: shipped_agent_roster(),
            web_dist_dir: PathBuf::from("/tmp"),
            live_threads: RwLock::new(HashMap::new()),
            active_runs: RwLock::new(HashMap::new()),
            live_lane_activity: RwLock::new(HashMap::new()),
            lane_settled: Arc::new(tokio::sync::Notify::new()),
            ui_version: AtomicU64::new(1),
            read_cache: Arc::default(),
            run_seq: AtomicU64::new(0),
            active_run_aborts: RwLock::new(HashMap::new()),
            active_run_steering: RwLock::new(HashMap::new()),
            pending_inputs: RwLock::new(HashMap::new()),
            events_tx: tokio::sync::broadcast::channel(2048).0,
            running_lanes: RwLock::new(HashMap::new()),
            starting_automations: RwLock::new(HashSet::new()),
            sending_queues: Default::default(),
            question_turns: Default::default(),
            unsaved: Default::default(),
            browser: Arc::new(BrowserController::new()),
            computer: Arc::new(ComputerController::new()),
            mcp: Arc::new(McpManager::new()),
            keychain_hub: Arc::new(crate::keychain_vault::KeychainPromptHub::default()),
            aqua_health: Arc::new(crate::aqua_health::AquaSessionHealth::with_boot_state(Some(38147), Some("Aqua".into()))),
            alerts: Default::default(),
            visuals: Default::default(),
            away: Default::default(),
            going_on: Default::default(),
            compaction: Default::default(),
            leading: Default::default(),
            devices: Default::default(),
            web: crate::web_pairing::WebPairingStore::open(std::env::temp_dir().join(new_id("web-pairing"))),
            to_tell: Default::default(),
            lsp: crate::lsp::LspManager::new(),
            show: crate::show::Show::new(Default::default(), true),
        });
        (state, proj, master)
    }

    /// Says that an agent in the sandbox writes to `folder`.
    #[cfg(unix)]
    pub fn sandboxed_agent_in(folder: &Path) {
        let (state, project, _) = make_test_state();
        let (id, workspace_root) = (new_id("proj"), folder.to_string_lossy().into());
        let project = Project { id, workspace_root, sandbox_mode: nb_core::SandboxMode::WorkspaceWrite, ..project };
        state.store.upsert_project(&project).unwrap();
    }

    /// A private key whose lines anyone can tell from a real one's: `NotAKey10x` and so on.
    pub fn made_up_key() -> String {
        let rows: Vec<String> = (10..60).map(|at| format!("NotAKey{at}x").repeat(8)[..64].to_string()).collect();
        format!("-----BEGIN RSA PRIVATE KEY-----\n{}\n-----END RSA PRIVATE KEY-----\n", rows.join("\n"))
    }

    #[test]
    fn what_a_helper_did_is_saved_without_secrets() {
        let key = made_up_key();
        let step = serde_json::json!({ "name": "Bash", "arguments": serde_json::json!({ "command": "TOKEN=abc123def456 run" }).to_string(), "output": key });
        let mut outcome = nb_providers::TurnOutcome::default();
        outcome.tool_trace.push(step);
        let saved = build_lane_assistant_metadata(&outcome).to_string();
        assert!(saved.contains("[PRIVATE_KEY]") && !saved.contains("NotAKey") && !saved.contains("abc123def456"), "{saved}");
    }

    #[tokio::test]
    async fn a_helper_stays_with_the_chat_that_asked_for_it() {
        let (state, proj, asker) = make_test_state();
        let other = Project { id: "proj_other".into(), title: "Other".into(), workspace_root: "/tmp/other".into(), ..proj.clone() };
        state.store.upsert_project(&other).unwrap();
        let bystander = state.store.create_thread(&other.id, nb_core::ThreadKind::Master, "Main".into(), None, None, None, None).unwrap();
        let epoch = state.store.get_active_epoch(&other.id).unwrap();
        let helper = |id: &str, asked_by: Option<&str>| SubagentLane {
            id: id.into(),
            project_id: other.id.clone(),
            parent_epoch_id: epoch.id.clone(),
            parent_thread_id: asked_by.map(String::from),
            parent_lane_id: None,
            depth: 0,
            crew_id: None,
            by_agent: false,
            start_commit: None,
            start_tree: None,
            agent_role: AgentRole::Scout,
            title: id.into(),
            prompt: "Look".into(),
            provider_id: "fleet-local".into(),
            model: "local-coder".into(),
            effort: "high".into(),
            worktree_path: None,
            branch: None,
            status: "running".into(),
            activity_detail: None,
            gates: vec![],
            receipt: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        let (asked, unasked) = (helper("asked", Some(&asker.id)), helper("unasked", None));
        state.store.create_lane(&asked).unwrap();
        state.store.create_lane(&unasked).unwrap();

        let tree = state.store.list_workspace_tree().unwrap();
        let shown = |project: &str, thread: &str| {
            let node = tree.iter().find(|n| n.project.id == project).unwrap();
            let chat = node.threads.iter().find(|t| t.thread.id == thread).unwrap();
            (node.running_lanes, chat.lanes.iter().map(|l| l.id.clone()).collect::<Vec<_>>())
        };
        assert_eq!(shown(&proj.id, &asker.id), (1, vec!["asked".to_string()]));
        assert_eq!(shown(&other.id, &bystander.id), (1, vec!["unasked".to_string()]));
        let chats = tree.iter().flat_map(|node| &node.threads);
        assert!(chats.into_iter().all(|chat| chat.live_from_helpers != chat.lanes.is_empty()), "both do nothing themselves");

        let home = receipt_home(&state, &other.id, &epoch.id, &asked);
        assert_eq!((home.project_id, home.thread_id), (proj.id.clone(), Some(asker.id.clone())));
        let home = receipt_home(&state, &other.id, &epoch.id, &unasked);
        assert_eq!((home.project_id, home.thread_id), (other.id.clone(), Some(bystander.id.clone())));

        let seen = state.store.list_lanes_for_thread(&proj.id, &asker.id).unwrap();
        assert_eq!(seen.iter().map(|l| l.id.as_str()).collect::<Vec<_>>(), ["asked"]);
    }

    #[tokio::test]
    async fn enforces_depth_privilege_attenuation_duplicate_guard_and_cascading_cancel() {
        let (state, proj, master) = make_test_state();
        let ep = state.store.get_active_epoch(&proj.id).unwrap();
        let now = Utc::now();

        // Create depth-0 Lead Scout directly in store so no network calls run
        let lead = SubagentLane {
            id: "lane_d0".into(),
            project_id: proj.id.clone(),
            parent_epoch_id: ep.id.clone(),
            parent_thread_id: Some(master.id.clone()),
            parent_lane_id: None,
            depth: 0,
            crew_id: None,
            by_agent: false,
            start_commit: None,
            start_tree: None,
            agent_role: AgentRole::Scout,
            title: "Lead Scout".into(),
            prompt: "Coordinate".into(),
            provider_id: "fleet-local".into(),
            model: "local-coder".into(),
            effort: "high".into(),
            worktree_path: None,
            branch: None,
            status: "running".into(),
            activity_detail: None,
            gates: vec![],
            receipt: None,
            created_at: now,
            updated_at: now,
        };
        state.store.create_lane(&lead).unwrap();

        // 1. Privilege attenuation: read-only Lead Scout CANNOT spawn a file-writing Builder!
        let esc_err = spawn_subagent_lane(
            state.clone(),
            &proj.id,
            Some(master.id.clone()),
            Some(lead.id.clone()),
            AgentRole::Builder,
            "Illegal Builder".into(),
            "Try to write".into(),
            None,
            None,
            None,
            vec![],
        )
        .await
        .unwrap_err();
        assert!(esc_err.to_string().contains("cannot escalate privilege"));

        // 2. Depth-0 Lead Scout CAN spawn a depth-1 Leaf Scout (inherits parent_thread_id!)
        let child = spawn_subagent_lane(
            state.clone(),
            &proj.id,
            None,
            Some(lead.id.clone()),
            AgentRole::Scout,
            "Child Scout A".into(),
            "Inspect domain.rs".into(),
            None,
            None,
            None,
            vec![],
        )
        .await
        .unwrap();
        assert_eq!(child.depth, 1);
        assert_eq!(child.parent_lane_id.as_deref(), Some("lane_d0"));
        assert_eq!(child.parent_thread_id.as_deref(), Some(master.id.as_str()));

        // 3. Duplicate active title guard prevents spawning exact duplicate child while active
        let dup_err = spawn_subagent_lane(
            state.clone(),
            &proj.id,
            None,
            Some(lead.id.clone()),
            AgentRole::Scout,
            "Child Scout A".into(),
            "Duplicate".into(),
            None,
            None,
            None,
            vec![],
        )
        .await
        .unwrap_err();
        assert!(dup_err.to_string().contains("already running"));

        // 4. Depth cap: the deepest helper there can be hands nothing on
        state.store.create_lane(&SubagentLane { id: "lane_deepest".into(), depth: MAX_SUBAGENT_DEPTH - 1, ..lead.clone() }).unwrap();
        let depth_err = spawn_subagent_lane(
            state.clone(),
            &proj.id,
            None,
            Some("lane_deepest".into()),
            AgentRole::Scout,
            "Too deep".into(),
            "Too deep".into(),
            None,
            None,
            None,
            vec![],
        )
        .await
        .unwrap_err();
        assert!(depth_err.to_string().contains(&format!("max subagent nesting depth ({MAX_SUBAGENT_DEPTH}) reached")));

        // 5. Cascading cancel: cancelling Lead cancels BOTH Lead and active Child!
        let (cancelled_lead, count) = cancel_subagent_lane_cascade(&state, &lead.id).unwrap();
        assert_eq!(cancelled_lead.unwrap().status, "cancelled");
        assert_eq!(count, 2);
        let cancelled_child = state.store.get_lane(&child.id).unwrap().unwrap();
        assert_eq!(cancelled_child.status, "cancelled");
    }

    #[tokio::test]
    async fn same_turn_user_input_broker_delivers_inline_answer_and_clears_snapshot() {
        let (state, _proj, master) = make_test_state();
        state.begin_run(&master.id, "fleet-local", "local-coder").unwrap();

        let (prompt, rx) = state.request_thread_input(
            &master.id,
            "Deploy to staging or production?".into(),
            vec!["Staging".into(), "Production".into()],
            Some("Pick environment…".into()),
        );
        let snap = state.get_active_run(&master.id).unwrap();
        assert_eq!(snap.pending_input.as_ref().map(|p| p.request_id.as_str()), Some(prompt.request_id.as_str()));

        // Wrong request_id is rejected without consuming the pending prompt
        assert!(state.resolve_thread_input(&master.id, Some("inp_wrong"), "No".into()).is_none());

        // Matching request_id delivers the answer directly in-turn and clears the snapshot prompt
        let resolved = state
            .resolve_thread_input(&master.id, Some(&prompt.request_id), "Staging".into())
            .expect("should resolve matching pending input");
        assert_eq!(resolved.request_id, prompt.request_id);
        assert_eq!(rx.await.unwrap(), "Staging");
        assert!(state.get_active_run(&master.id).unwrap().pending_input.is_none());
    }

    async fn run_lane(state: &Arc<AppState>, project: &Project, lane: &SubagentLane, provider: ProviderInstanceConfig) {
        let profile = state.profile_for(lane.agent_role);
        let (epoch_id, work) = (lane.parent_epoch_id.clone(), LaneWork::default());
        let run = execute_lane_background(state.clone(), project.clone(), epoch_id, lane.clone(), profile, provider, work.clone(), false);
        let task = {
            let mut running = state.running_lanes.write().unwrap();
            let task = tokio::spawn(run);
            running.insert(lane.id.clone(), RunningLane { task: task.abort_handle(), work });
            task
        };
        task.await.unwrap();
    }

    #[test]
    fn loops_refuse_local_routes_at_every_entry() {
        let mut p = make_mock_provider("fleet-local", "local-coder", None, true);
        assert!(!loop_provider_allowed(&p, "local-coder"));
        p.provider_tier = "frontier".into();
        p.is_open_weight = false;
        assert!(!loop_provider_allowed(&p, "any"));
        p.id = "subscription".into();
        assert!(!loop_provider_allowed(&p, "local-coder"));
        assert!(loop_provider_allowed(&p, "frontier-model"));
        p.provider_tier = "local".into();
        assert!(!loop_provider_allowed(&p, "frontier-model"));
    }

    pub fn make_mock_provider(id: &str, model: &str, base_url: Option<&str>, enabled: bool) -> ProviderInstanceConfig {
        ProviderInstanceConfig {
            id: id.into(),
            display_name: format!("Mock {id}"),
            driver: nb_core::ProviderDriverKind::OpenAiCompat,
            enabled,
            is_open_weight: id == "fleet-local",
            provider_tier: if id == "fleet-local" { "local".into() } else { "frontier".into() },
            base_url: base_url.map(String::from),
            binary_path: None,
            home_path: None,
            default_model: model.into(),
            allowed_models: vec![model.into()],
            extra_body: None,
            api_key_ref: None,
        }
    }

    async fn spawn_mock_sse_server(responses: Vec<String>) -> std::net::SocketAddr {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            for body in responses {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 8192];
                let _ = sock.read(&mut buf).await;
                let _ = sock.write_all(body.as_bytes()).await;
                // Closed while some of the request is still unread, Windows throws the answer away.
                let _ = sock.shutdown().await;
                while let Ok(1..) = sock.read(&mut buf).await {}
            }
        });
        addr
    }

    fn drain_ws_events(rx: &mut tokio::sync::broadcast::Receiver<Arc<serde_json::Value>>) -> Vec<Arc<serde_json::Value>> {
        let mut out = Vec::new();
        while let Ok(v) = rx.try_recv() {
            out.push(v);
        }
        out
    }

    #[test]
    fn windows_hear_of_every_change_in_what_a_thread_does_and_of_nothing_else() {
        let (state, _proj, master) = make_test_state();
        let mut windows = state.events_tx.subscribe();
        let mut told = || -> Vec<(serde_json::Value, serde_json::Value)> {
            let of_it = |e: &Arc<serde_json::Value>| e["event"]["type"] == "activity" && e["event"]["of"] == master.id;
            let events = drain_ws_events(&mut windows).into_iter().filter(of_it);
            events.map(|e| (e["event"]["status"].clone(), e["event"]["detail"].clone())).collect()
        };
        state.clear_thread_activity(&master.id);
        assert!(told().is_empty(), "it did nothing before either");
        state.set_thread_activity(&master.id, "working", "Thinking…");
        state.set_thread_activity(&master.id, "working", "Thinking…");
        state.set_thread_activity(&master.id, "working", "Reading a file");
        assert_eq!(told(), [("working".into(), "Thinking…".into()), ("working".into(), "Reading a file".into())]);
        // An open question stays, so nothing else may be told.
        let (_, _answer) = state.request_thread_input(&master.id, "Which one?".into(), vec![], None);
        state.set_thread_activity(&master.id, "input", "Needs your input");
        state.set_thread_activity(&master.id, "working", "Writing…");
        assert_eq!(told(), [("input".into(), "Needs your input".into())]);
        state.clear_thread_activity(&master.id);
        assert_eq!(told(), [(serde_json::Value::Null, serde_json::Value::Null)]);
    }

    #[test]
    fn what_is_told_last_is_what_holds() {
        let (state, _proj, master) = make_test_state();
        for _ in 0..200 {
            let mut windows = state.events_tx.subscribe();
            std::thread::scope(|scope| {
                for detail in ["one", "two", "three", "four"] {
                    let (state, id) = (&state, &master.id);
                    scope.spawn(move || state.set_thread_activity(id, "working", detail));
                }
            });
            let last = drain_ws_events(&mut windows).into_iter().rfind(|e| e["event"]["type"] == "activity").unwrap();
            let now = state.live_threads.read().unwrap().get(&master.id).unwrap().1.clone();
            assert_eq!(last["event"]["detail"], now);
        }
    }

    #[test]
    fn a_finished_step_knows_how_long_it_took() {
        let (state, _proj, master) = make_test_state();
        let run = state.begin_run(&master.id, "mock", "mock-1").unwrap();
        let call = StreamEvent::ToolCall { id: "c1".into(), name: "read_file".into(), arguments: "{}".into() };
        state.record_active_event_for_run(&master.id, run, &call);
        assert_eq!(state.get_active_run(&master.id).unwrap().tools[0].duration_ms, None);
        std::thread::sleep(Duration::from_millis(20));
        let result = StreamEvent::ToolResult {
            call_id: "c1".into(),
            name: "read_file".into(),
            output: "ok".into(),
            is_error: false,
            call_digest: String::new(),
            observation_digest: None,
        };
        state.record_active_event_for_run(&master.id, run, &result);
        assert!(state.get_active_run(&master.id).unwrap().tools[0].duration_ms.unwrap() >= 20);
    }

    #[test]
    fn a_step_that_is_still_shown_live_has_no_secrets_either() {
        let mut run = ActiveRunSnapshot::default();
        let arguments = serde_json::json!({ "command": "TOKEN=abc123def456 run" }).to_string();
        run.record(&StreamEvent::ToolCall { id: "c1".into(), name: "Bash".into(), arguments });
        run.record(&StreamEvent::ToolResult {
            call_id: "c1".into(),
            name: "Bash".into(),
            output: made_up_key(),
            is_error: false,
            call_digest: String::new(),
            observation_digest: None,
        });
        // What is saved when a message arrives halfway.
        let saved = run.work(serde_json::json!({}));
        assert!(saved.contains("[PRIVATE_KEY]") && !saved.contains("NotAKey") && !saved.contains("abc123def456"), "{saved}");
    }

    #[test]
    fn format_lane_stream_activity_covers_tool_lifecycle_and_prefix() {
        assert_eq!(
            format_lane_stream_activity(&StreamEvent::ToolCall { id: "c1".into(), name: "read_file".into(), arguments: "{}".into() }, None),
            Some(("Reading a file".into(), true))
        );
        assert_eq!(
            format_lane_stream_activity(
                &StreamEvent::ToolResult {
                    call_id: "c1".into(),
                    name: "read_file".into(),
                    output: "ok".into(),
                    is_error: false,
                    call_digest: "d".into(),
                    observation_digest: None,
                },
                None
            ),
            Some(("Finished reading a file ✓".into(), true))
        );
        assert_eq!(
            format_lane_stream_activity(
                &StreamEvent::ToolResult {
                    call_id: "c2".into(),
                    name: "run_shell".into(),
                    output: "err".into(),
                    is_error: true,
                    call_digest: "d".into(),
                    observation_digest: None,
                },
                Some("Loop 2/3 · ")
            ),
            Some(("Loop 2/3 · Running a command failed ✗".into(), true))
        );
        assert_eq!(
            format_lane_stream_activity(&StreamEvent::TextDelta { text: "hi".into() }, None),
            Some(("Writing reply…".into(), false))
        );
        assert_eq!(
            format_lane_stream_activity(&StreamEvent::ReasoningDelta { text: "hmm".into() }, None),
            Some(("Thinking…".into(), false))
        );
    }

    #[test]
    fn select_local_fallback_provider_respects_priority_and_disabled_flags() {
        let (state, mut proj, _master) = make_test_state();
        let gov = nb_core::ModelGovernanceConfig::default();

        // Only fleet-local enabled -> None
        assert!(select_local_fallback_provider(&state, &proj, &gov).is_none());

        // Add disabled antigravity + enabled fleet-trustedrouter + enabled codex-second
        *state.providers.write().unwrap() = vec![
            make_mock_provider("fleet-local", "local-coder", None, true),
            make_mock_provider("antigravity", "gemini-4-neon", None, false),
            make_mock_provider("fleet-trustedrouter", "tr-coder", None, true),
            make_mock_provider("codex-second", "gpt-6.3-astra", None, true),
        ];
        let (picked, mdl) = select_local_fallback_provider(&state, &proj, &gov).unwrap();
        assert_eq!(picked.id, "fleet-trustedrouter");
        assert_eq!(mdl, "tr-coder");

        // Someone whose only agent is not in the list above can still run helpers with it.
        *state.providers.write().unwrap() = vec![make_mock_provider("claude-code", "claude-opus-5-6", None, true)];
        assert_eq!(select_local_fallback_provider(&state, &proj, &gov).unwrap().0.id, "claude-code");
        *state.providers.write().unwrap() = vec![make_mock_provider("codex-second", "gpt-6.3-astra", None, true)];

        // Project's own non-local default_provider wins ahead of fallback chain!
        proj.default_provider = "codex-second".into();
        proj.default_model = "gpt-6.3-astra".into();
        let (picked2, mdl2) = select_local_fallback_provider(&state, &proj, &gov).unwrap();
        assert_eq!(picked2.id, "codex-second");
        assert_eq!(mdl2, "gpt-6.3-astra");
    }

    #[tokio::test]
    async fn spawn_steer_and_retry_emit_ws_events_and_preserve_explicit_provider_override() {
        let (state, proj, master) = make_test_state();
        *state.providers.write().unwrap() = vec![
            make_mock_provider("fleet-local", "local-coder", None, true),
            make_mock_provider("antigravity", "gemini-4-neon", None, true),
            make_mock_provider("claude-second", "claude-fable-5-2", None, true),
            make_mock_provider("codex-second", "gpt-6.3-astra", None, true),
            make_mock_provider("muse", "muse-code", None, true),
            make_mock_provider("fleet-trustedrouter", "tr-coder", None, true),
        ];

        let mut ws_rx = state.events_tx.subscribe();
        let lane = spawn_subagent_lane(
            state.clone(),
            &proj.id,
            Some(master.id.clone()),
            None,
            AgentRole::Scout,
            "Explicit Frontier Override".into(),
            "Inspect crate".into(),
            Some("claude-second".into()),
            None,
            None,
            vec![],
        )
        .await
        .unwrap();

        // Explicit frontier provider must NOT be clobbered to fleet-local or local-auto!
        assert_eq!(lane.provider_id, "claude-second");
        assert_eq!(lane.model, "claude-fable-5-2");

        let spawn_events = drain_ws_events(&mut ws_rx);
        assert!(
            spawn_events.iter().any(|e| {
                e["event"]["type"] == "lane_updated"
                    && e["event"]["lane_id"] == lane.id
                    && e["event"]["status"] == "running"
                    && e["event"]["live_activity"] == "Starting…"
            }),
            "expected lane_updated on spawn, got: {spawn_events:?}"
        );

        // Steer emits lane_updated immediately with status=running
        let steered =
            send_lane_message(state.clone(), &proj.id, &lane.id, "Focus on error handling".into(), Some("muse".into()), None, None)
                .await
                .unwrap();
        assert_eq!(steered.provider_id, "muse");
        assert_eq!(steered.model, "muse-code");
        let steer_events = drain_ws_events(&mut ws_rx);
        assert!(
            steer_events.iter().any(|e| {
                e["event"]["type"] == "lane_updated"
                    && e["event"]["lane_id"] == lane.id
                    && e["event"]["status"] == "running"
                    && e["event"]["live_activity"] == "Steering…"
            }),
            "expected lane_updated on steer, got: {steer_events:?}"
        );

        // Retry emits lane_updated immediately with status=running
        let _ = retry_subagent_lane(state.clone(), &proj.id, &lane.id, false).await.unwrap();
        let retry_events = drain_ws_events(&mut ws_rx);
        assert!(
            retry_events.iter().any(|e| {
                e["event"]["type"] == "lane_updated"
                    && e["event"]["lane_id"] == lane.id
                    && e["event"]["status"] == "running"
                    && e["event"]["live_activity"] == "Retrying…"
            }),
            "expected lane_updated on retry, got: {retry_events:?}"
        );

        let _ = cancel_subagent_lane_cascade(&state, &lane.id);
    }

    #[tokio::test]
    async fn execute_lane_completion_emits_ws_events_and_persists_tool_trace() {
        let round1_sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"list_dir\",\"arguments\":\"{}\"}}]},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: [DONE]\n\n"
        );
        let round2_sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"Scout check complete.\"},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":120,\"completion_tokens\":45}}\n\n",
            "data: [DONE]\n\n"
        );
        let resp1 = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            round1_sse.len(),
            round1_sse
        );
        let resp2 = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            round2_sse.len(),
            round2_sse
        );
        let addr = spawn_mock_sse_server(vec![resp1, resp2]).await;

        let (state, mut proj, master) = make_test_state();
        proj.workspace_root = std::env::temp_dir().display().to_string();
        let provider = make_mock_provider("fleet-local", "local-coder", Some(&format!("http://{addr}/v1")), true);
        *state.providers.write().unwrap() = vec![provider.clone()];
        let ep = state.store.get_active_epoch(&proj.id).unwrap();
        let now = Utc::now();
        let lane = SubagentLane {
            id: new_id("lane"),
            project_id: proj.id.clone(),
            parent_epoch_id: ep.id.clone(),
            parent_thread_id: Some(master.id.clone()),
            parent_lane_id: None,
            depth: 0,
            crew_id: None,
            by_agent: false,
            start_commit: None,
            start_tree: None,
            agent_role: AgentRole::Scout,
            title: "Tool Trace Scout".into(),
            prompt: "List workspace".into(),
            provider_id: provider.id.clone(),
            model: "local-coder".into(),
            effort: "high".into(),
            worktree_path: None,
            branch: None,
            status: "running".into(),
            activity_detail: Some("Starting…".into()),
            gates: vec![],
            receipt: None,
            created_at: now,
            updated_at: now,
        };
        state.store.create_lane(&lane).unwrap();

        let mut ws_rx = state.events_tx.subscribe();
        run_lane(&state, &proj, &lane, provider).await;

        let updated = state.store.get_lane(&lane.id).unwrap().unwrap();
        assert_eq!(updated.status, "completed", "{:?}", updated.activity_detail);
        assert_eq!(updated.activity_detail.as_deref(), Some("Completed · 45 tok"));

        // Verify lane assistant timeline item persists full tool_trace in metadata_json!
        let lane_items = state.store.list_timeline(&proj.id, None, Some(&lane.id), 20).unwrap();
        let assistant = lane_items.iter().find(|i| i.role == "assistant").expect("assistant item");
        let meta: serde_json::Value = serde_json::from_str(&assistant.metadata_json).unwrap();
        assert_eq!(meta["tool_calls"], 1);
        assert_eq!(meta["tool_trace"].as_array().unwrap().len(), 1);
        assert_eq!(meta["tool_trace"][0]["name"], "list_dir");

        // Verify parent thread received compact receipt
        let parent_items = state.store.list_thread_timeline(&master.id, 20).unwrap();
        assert!(parent_items.iter().any(|i| i.role == "receipt" && i.content.contains("Scout check complete.")));

        // Verify real-time tool start, tool finish, and completion WS events were emitted!
        let ws_events = drain_ws_events(&mut ws_rx);
        assert!(ws_events.iter().any(|e| e["event"]["live_activity"] == "Reading a file"));
        assert!(ws_events.iter().any(|e| e["event"]["live_activity"] == "Finished reading a file ✓"));
        assert!(ws_events.iter().any(|e| {
            e["event"]["type"] == "lane_updated"
                && e["event"]["lane_id"] == lane.id
                && e["event"]["status"] == "completed"
                && e["event"]["live_activity"] == "Completed · 45 tok"
        }));
    }

    #[tokio::test]
    async fn execute_lane_failure_records_lane_and_parent_errors_and_emits_failed_ws() {
        let (state, proj, master) = make_test_state();
        // Missing base_url forces immediate deterministic Err without waiting on retries
        let broken_local = make_mock_provider("fleet-local", "local-coder", None, true);
        *state.providers.write().unwrap() = vec![broken_local.clone()];
        let ep = state.store.get_active_epoch(&proj.id).unwrap();
        let now = Utc::now();
        let lane = SubagentLane {
            id: new_id("lane"),
            project_id: proj.id.clone(),
            parent_epoch_id: ep.id.clone(),
            parent_thread_id: Some(master.id.clone()),
            parent_lane_id: None,
            depth: 0,
            crew_id: None,
            by_agent: false,
            start_commit: None,
            start_tree: None,
            agent_role: AgentRole::Scout,
            title: "Failing Scout".into(),
            prompt: "Do work".into(),
            provider_id: "fleet-local".into(),
            model: "local-coder".into(),
            effort: "high".into(),
            worktree_path: None,
            branch: None,
            status: "running".into(),
            activity_detail: Some("Starting…".into()),
            gates: vec![],
            receipt: None,
            created_at: now,
            updated_at: now,
        };
        state.store.create_lane(&lane).unwrap();

        let mut ws_rx = state.events_tx.subscribe();
        run_lane(&state, &proj, &lane, broken_local).await;

        let updated = state.store.get_lane(&lane.id).unwrap().unwrap();
        assert_eq!(updated.status, "failed");
        assert!(
            updated.activity_detail.as_deref().unwrap_or("").starts_with("Failed: "),
            "expected Failed activity_detail, got {:?}",
            updated.activity_detail
        );

        // Lane's own timeline shows the exact error instead of a blank screen
        let lane_items = state.store.list_timeline(&proj.id, None, Some(&lane.id), 20).unwrap();
        assert!(
            lane_items.iter().any(|i| i.role == "assistant" && i.content.contains("Subagent Failed")),
            "expected error item in lane timeline"
        );

        // Parent thread gets a compact failure receipt
        let parent_items = state.store.list_thread_timeline(&master.id, 20).unwrap();
        assert!(
            parent_items.iter().any(|i| i.role == "receipt" && i.content.contains("(`failed`)")),
            "expected failure receipt in parent timeline"
        );

        // WS broadcast includes status=failed
        let ws_events = drain_ws_events(&mut ws_rx);
        assert!(
            ws_events
                .iter()
                .any(|e| { e["event"]["type"] == "lane_updated" && e["event"]["lane_id"] == lane.id && e["event"]["status"] == "failed" })
        );
    }

    #[tokio::test]
    async fn execute_lane_local_failure_auto_falls_back_to_healthy_provider() {
        let ok_sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"Fallback reply succeeded!\"},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":80,\"completion_tokens\":30}}\n\n",
            "data: [DONE]\n\n"
        );
        let ok_resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            ok_sse.len(),
            ok_sse
        );
        let fb_addr = spawn_mock_sse_server(vec![ok_resp]).await;

        let (state, proj, master) = make_test_state();
        let broken_local = make_mock_provider("fleet-local", "local-coder", None, true);
        let disabled_ag = make_mock_provider("antigravity", "gemini-4-neon", None, false);
        let healthy_tr = make_mock_provider("fleet-trustedrouter", "tr-coder", Some(&format!("http://{fb_addr}/v1")), true);
        *state.providers.write().unwrap() = vec![broken_local.clone(), disabled_ag, healthy_tr];

        let ep = state.store.get_active_epoch(&proj.id).unwrap();
        let now = Utc::now();
        let lane = SubagentLane {
            id: new_id("lane"),
            project_id: proj.id.clone(),
            parent_epoch_id: ep.id.clone(),
            parent_thread_id: Some(master.id.clone()),
            parent_lane_id: None,
            depth: 0,
            crew_id: None,
            by_agent: false,
            start_commit: None,
            start_tree: None,
            agent_role: AgentRole::Scout,
            title: "Resilient Scout".into(),
            prompt: "Run resilient check".into(),
            provider_id: "fleet-local".into(),
            model: "local-coder".into(),
            effort: "high".into(),
            worktree_path: None,
            branch: None,
            status: "running".into(),
            activity_detail: Some("Starting…".into()),
            gates: vec![],
            receipt: None,
            created_at: now,
            updated_at: now,
        };
        state.store.create_lane(&lane).unwrap();

        let mut ws_rx = state.events_tx.subscribe();
        run_lane(&state, &proj, &lane, broken_local).await;

        let updated = state.store.get_lane(&lane.id).unwrap().unwrap();
        assert_eq!(updated.status, "completed", "{:?}", updated.activity_detail);
        assert_eq!(updated.activity_detail.as_deref(), Some("Completed · 30 tok"));
        let receipt = updated.receipt.expect("receipt present");
        assert!(
            receipt.checks.iter().any(|c| c.contains("fleet-local -> fleet-trustedrouter/tr-coder")),
            "expected fallback note in checks: {:?}",
            receipt.checks
        );

        // Lane assistant item & parent receipt record the actual fallback provider/model!
        let lane_items = state.store.list_timeline(&proj.id, None, Some(&lane.id), 20).unwrap();
        let assistant = lane_items.iter().find(|i| i.role == "assistant").unwrap();
        assert_eq!(assistant.provider_id.as_deref(), Some("fleet-trustedrouter"));
        assert_eq!(assistant.model.as_deref(), Some("tr-coder"));

        let parent_items = state.store.list_thread_timeline(&master.id, 20).unwrap();
        assert!(parent_items.iter().any(|i| {
            i.role == "receipt" && i.content.contains("fleet-trustedrouter/tr-coder") && i.content.contains("Fallback reply succeeded!")
        }));

        // WS events show fallback transition AND completion on fallback route!
        let ws_events = drain_ws_events(&mut ws_rx);
        assert!(ws_events.iter().any(|e| {
            e["event"]["type"] == "lane_updated" && e["event"]["live_activity"] == "Local busy — retrying on fleet-trustedrouter…"
        }));
        assert!(ws_events.iter().any(|e| {
            e["event"]["type"] == "lane_updated"
                && e["event"]["status"] == "completed"
                && e["event"]["provider_id"] == "fleet-trustedrouter"
                && e["event"]["model"] == "tr-coder"
        }));
    }

    #[test]
    fn only_what_nobody_named_is_left_to_nb_code() {
        for (provider, model, open) in [
            (None, None, true),
            (Some(" "), Some(""), true),
            (Some(AUTO), None, true),
            (Some(AUTO), Some(AUTO), true),
            (Some("frontier-orchestrator"), Some("m"), true),
            (Some(AUTO), Some("m"), false),
            (None, Some("m"), false),
            (Some("one-hub"), None, false),
            (Some("fleet-local"), None, false),
        ] {
            assert_eq!(leaves_the_choice(provider, model), open, "{provider:?} {model:?}");
        }
    }

    #[tokio::test]
    async fn only_a_provider_without_room_is_a_reason_to_change_it() {
        let provider = make_mock_provider("one-hub", "m", None, true);
        for (error, out) in [
            ("Claude usage limit reached", true),
            ("HTTP 429: too many requests", true),
            ("HTTP 529: overloaded", true),
            ("connection reset by peer", false),
            ("Your spending limit of $5 for today is reached", false),
            ("Invalid API key · Please run /login", false),
            ("exit status 3", false),
        ] {
            assert_eq!(has_no_room(&provider, error), out, "{error}");
        }
    }

    #[test]
    fn a_step_shows_a_helper_when_it_waits_for_it_or_names_it() {
        let step = |name: &str, arguments: &str, ended_at: Option<i64>| ActiveToolStep {
            id: "c".into(),
            name: name.into(),
            arguments: arguments.into(),
            output: None,
            is_error: false,
            call_digest: None,
            status: "running".into(),
            started_at_ms: 1_000,
            duration_ms: ended_at.map(|at| at - 1_000),
        };
        let one = Ended { lane_id: "lane_a".into(), at_ms: 5_000 };
        assert!(looks_at(&step("nb_wait_subagents", "{}", None), &one));
        assert!(looks_at(&step("wait_subagents", r#"{"lane_ids":["lane_a"]}"#, Some(6_000)), &one));
        assert!(looks_at(&step("nb_merge_subagent", r#"{"lane_id":"lane_a"}"#, None), &one));
        assert!(!looks_at(&step("nb_wait_subagents", "{}", Some(4_000)), &one), "it was still at work then");
        assert!(!looks_at(&step("nb_wait_subagents", r#"{"lane_ids":["lane_b"]}"#, None), &one));
        assert!(!looks_at(&step("nb_spawn_subagent", r#"{"title":"after lane_a"}"#, None), &one));
    }
}
