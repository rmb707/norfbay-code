//! A helper at work: one conversation with its agent, from the task until the work holds up.
//!
//! Whatever is said to it later, a failed check or what a second agent found, goes into the same conversation, so it still
//! knows what it read and tried. Checks are commands and facts, which count for more than an agent's own word.

use crate::checkpoints::quick_tree;
use crate::evidence::{self, Sources};
use crate::failed_first::{self, Measured, Shown};
use crate::git_diff::{DIFF, git_read};
use crate::metering::{Whose, place_for, run_metered_with_permit};
use crate::orchestrator::{AppState, finish_drain, spawn_lane_stream_drain, stop_helpers_of};
use crate::project_actions::{Place, agreed};
use crate::thread_worktrees::top_level;
use anyhow::Result;
use chrono::Utc;
use nb_core::lessons::{Lesson, take_block};
use nb_core::outside::AtWork;
use nb_core::playbooks::Proof as Shows;
use nb_core::work_log::WorkNote;
use nb_core::{AcceptanceGate, AgentRole, Project, ProviderInstanceConfig, SubagentLane, clip};
use nb_providers::outside_commands::outside_copies_run;
use nb_providers::sandbox::SandboxPolicy;
use nb_providers::shell_policy::approval_reason;
use nb_providers::{ChatMessage, ModelRequest, StreamEvent, ToolContext, TurnOutcome};
use regex::Regex;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, SystemTime};
use tokio::sync::mpsc;

/// How often a helper may repair what a check found. One that needs more rarely gets there at all.
const MOST_REPAIRS: usize = 2;
/// The person reads a smaller change faster than a second agent does.
const LINES_WORTH_A_LOOK: usize = 12;
/// How much of a change goes into a message. The rest is in the files.
const MOST_OF_CHANGE: usize = 60_000;
/// A first build of a large project takes minutes.
pub const CHECK_TIMEOUT: Duration = Duration::from_secs(600);
/// How long a finished answer waits for the place of a second agent. The look is not worth holding it back any longer.
const SECOND_LOOK_PATIENCE: Duration = Duration::from_secs(3 * 60);
/// How long all of it may take for one task: every check, every repair and the second look.
const LONGEST_PROOF: Duration = Duration::from_secs(60 * 60);
/// How much of a failed check's output the helper gets back to repair it.
const CHECK_OUTPUT_CHARS: usize = 3000;

/// A command that has to end well, given along by the agent that asked for the work.
pub const COMMAND: &str = "command_exit_zero";
/// One that the person or the project named, once something was changed. An answer to a question needs no build.
pub const COMMAND_WHEN_CHANGED: &str = "command_when_changed";
/// A review has to end with a verdict. Which one is up to the reviewer.
pub const VERDICT: &str = "review_verdict";

/// Says that the files and lines in an answer are there, which is little.
pub const PLACES: &str = "The places it names";

pub fn check(name: &str, kind: &str, command: Option<String>) -> AcceptanceGate {
    AcceptanceGate { name: name.into(), kind: kind.into(), command, passed: None, evidence: None }
}

/// One thing that was looked at after the work, as a person reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Checked {
    pub what: String,
    /// `None` when it could not be told.
    pub ok: Option<bool>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub detail: String,
    /// The detail is what someone wrote, and not what a command printed.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub words: bool,
    /// It didn't run, or not to its end, and has to another time.
    #[serde(skip)]
    pub is_due: bool,
}

impl Checked {
    /// Something to know about the work that is no check.
    pub fn note(what: String) -> Self {
        Self::new(what, None, "")
    }

    fn new(what: impl Into<String>, ok: impl Into<Option<bool>>, detail: impl Into<String>) -> Self {
        Self { what: what.into(), ok: ok.into(), detail: detail.into(), words: false, is_due: false }
    }

    fn still_due(what: impl Into<String>, why: impl Into<String>) -> Self {
        Self { is_due: true, ..Self::new(what, None, why) }
    }

    fn in_words(self) -> Self {
        Self { words: true, ..self }
    }
}

impl std::fmt::Display for Checked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let how = match self.ok {
            Some(true) => "passed",
            Some(false) => "failed",
            None => "open",
        };
        if self.detail.is_empty() { write!(f, "{}: {how}", self.what) } else { write!(f, "{}: {how}, {}", self.what, self.detail) }
    }
}

pub struct Work {
    pub state: Arc<AppState>,
    pub project: Project,
    pub lane: SubagentLane,
    pub provider: ProviderInstanceConfig,
    pub request: ModelRequest,
    pub tools: ToolContext,
    /// What shows that its job was done.
    pub shows: Shows,
    pub began: SystemTime,
    /// The files as they were before, when that is known.
    pub before: Option<String>,
    /// What earlier work taught that fits this task, and that the agent was told.
    pub lesson: Option<Lesson>,
    /// All it did and said so far.
    pub outcome: TurnOutcome,
}

/// For a test that can't wait that long: a helper, and how long its proof may take.
#[cfg(test)]
pub static SHORTER_PROOF: std::sync::Mutex<Option<(String, Duration)>> = std::sync::Mutex::new(None);

fn longest_proof(_lane_id: &str) -> Duration {
    #[cfg(test)]
    if let Some((_, most)) = SHORTER_PROOF.lock().unwrap().as_ref().filter(|(id, _)| id == _lane_id) {
        return *most;
    }
    LONGEST_PROOF
}

/// For a test that can't wait that long either: a helper, how long its second look waits for a place, and whether none comes
/// free for it.
#[cfg(test)]
pub static SECOND_LOOK_TEST: std::sync::Mutex<Option<(String, Duration, bool)>> = std::sync::Mutex::new(None);

/// How long the second look of a helper waits for its place.
fn second_look_patience(_lane_id: &str) -> Duration {
    #[cfg(test)]
    if let Some((_, patience, _)) = SECOND_LOOK_TEST.lock().unwrap().as_ref().filter(|(id, ..)| id == _lane_id) {
        return *patience;
    }
    SECOND_LOOK_PATIENCE
}

/// Whether the work holds up, and what says so.
pub struct Proof {
    pub passed: bool,
    pub gates: Vec<AcceptanceGate>,
    pub checked: Vec<Checked>,
}

impl Work {
    fn whose(&self) -> Whose<'_> {
        Whose { project_id: &self.project.id, thread_id: self.lane.parent_thread_id.as_deref(), lane_id: Some(&self.lane.id) }
    }

    /// Asks an agent and waits for all of its answer. `label` goes in front of what the helper is shown to do meanwhile.
    /// `has_place` when the caller holds the place this turn runs in.
    pub async fn ask(
        &self,
        request: ModelRequest,
        tools: ToolContext,
        label: Option<String>,
        keep_session: bool,
        has_place: bool,
    ) -> Result<TurnOutcome> {
        let (tx, rx) = mpsc::channel::<StreamEvent>(128);
        let driver = keep_session.then(|| crate::api::provider_driver_tag(&self.provider));
        let queued_after = crate::local_models::queued_after(&self.provider.id, &request.model);
        let drain = spawn_lane_stream_drain(self.state.clone(), &self.lane, label, driver, queued_after, None, rx);
        let outcome = run_metered_with_permit(&self.state, self.whose(), &self.provider, request, Some(tools), tx, has_place).await;
        finish_drain(drain).await;
        outcome
    }

    /// Says something more to the agent, in the conversation it is already in.
    async fn go_on(&mut self, label: &str, message: String) -> Result<()> {
        self.show(&format!("{label}…"));
        self.request.messages.push(said("assistant", self.outcome.assistant_text.clone()));
        self.request.messages.push(said("user", message));
        self.request.resume_session_id = self.outcome.provider_session_id.clone();
        let more = self.ask(self.request.clone(), self.tools.clone(), Some(format!("{label} · ")), true, false).await?;
        self.add(more);
        Ok(())
    }

    fn show(&self, doing: &str) {
        self.state.set_live_lane_activity(&self.lane.id, doing);
        self.state.emit_ws_event(
            self.lane.parent_thread_id.as_deref().unwrap_or_default(),
            &self.project.id,
            serde_json::json!({ "type": "lane_updated", "lane_id": self.lane.id, "status": "running", "live_activity": doing }),
        );
    }

    /// Adds a later part of the work to what is known of it. The newest answer is the answer.
    fn add(&mut self, more: TurnOutcome) {
        self.count(&more);
        let all = &mut self.outcome;
        let before = all.tool_trace.len();
        all.notes.extend(more.notes.into_iter().map(|note| WorkNote { at: before + note.at, ..note }));
        all.tool_trace.extend(more.tool_trace);
        if !more.reasoning_text.is_empty() {
            all.reasoning_text = format!("{}\n{}", all.reasoning_text, more.reasoning_text).trim_start().into();
        }
        if !more.assistant_text.trim().is_empty() {
            all.assistant_text = more.assistant_text;
        }
        all.finish_reason = more.finish_reason;
        all.context = more.context.or(all.context);
        all.provider_session_id = more.provider_session_id.or(all.provider_session_id.take());
    }

    fn count(&mut self, more: &TurnOutcome) {
        let all = &mut self.outcome;
        all.prompt_tokens += more.prompt_tokens;
        all.completion_tokens += more.completion_tokens;
        all.cached_tokens += more.cached_tokens;
        all.reasoning_tokens += more.reasoning_tokens;
        all.latency_ms += more.latency_ms;
    }

    fn folder(&self) -> PathBuf {
        PathBuf::from(&self.request.cwd)
    }

    /// The files as they are now, when it is known what they were before. All of the repository: a project can be a folder in
    /// it, and what was changed next to it is added too.
    async fn files(&self) -> Option<String> {
        self.before.as_ref()?;
        quick_tree(&top_level(&self.folder()).await, false).await.ok()
    }

    /// Names these files together with all that is asked of them, so that a new check runs also when no file changed.
    fn proven(&self, files: &str, gates: &[AcceptanceGate], second_look: bool) -> String {
        let commands: Vec<&str> = gates.iter().filter_map(|gate| gate.command.as_deref()).collect();
        serde_json::json!([files, commands, format!("{:?}", self.shows), second_look]).to_string()
    }

    /// What this helper changed since it was given its task. `None` when nobody can tell, and empty when it's nothing.
    async fn change(&self, now: Option<&str>) -> Option<String> {
        let mut args = DIFF.to_vec();
        args.extend([self.before.as_deref()?, now?]);
        // Other models read it, and only parts of it.
        git_read(&self.folder(), &args).await.ok().map(|change| nb_core::redact_text(&change))
    }

    /// Checks the work, and has the helper repair what doesn't hold up. What it can't repair stays visible.
    pub async fn prove(&mut self) -> Proof {
        let mut proof = Proof { passed: false, gates: self.lane.gates.clone(), checked: Vec::new() };
        let most = longest_proof(&self.lane.id);
        if tokio::time::timeout(most, self.prove_all(&mut proof)).await.is_err() {
            stop_helpers_of(&self.state, &self.lane.id);
            let how = format!("took more than {} minutes, so NB Code ended them before they were through", most.as_secs() / 60);
            proof.checked.push(Checked::new("All checks together", (!proof.passed).then_some(false), how));
        }
        proof
    }

    /// Keeps `proof` at what is known, because this can be ended at any moment.
    async fn prove_all(&mut self, proof: &mut Proof) {
        let settings = nb_core::load_user_settings().harness;
        let mut needs_a_yes = None;
        if self.lane.agent_role == AgentRole::Builder && settings.auto_verify_rollback && proof.gates.is_empty() {
            (proof.gates, needs_a_yes) = usual_checks(&self.state, &self.project, &self.lane, &self.folder());
        }
        let mut repairs_left = if settings.ephemeral_subagent_self_repair && !proof.gates.iter().any(|g| g.kind == "loop_acceptance") {
            MOST_REPAIRS
        } else {
            0
        };
        let (mut was_read, mut asked, mut failed_with) = (None, false, String::new());
        loop {
            proof.checked.clear();
            // Nothing to check yet while the work itself waits for an approval.
            if self.outcome.finish_reason == "awaiting_approval" {
                proof.passed = true;
                return;
            }
            let files = self.files().await;
            let change = self.change(files.as_deref()).await;
            // Someone who only asks about the work doesn't pay for its checks again.
            let now = files.as_ref().map(|files| self.proven(files, &proof.gates, settings.second_look));
            let is_proven = now.is_some() && now == self.state.store.proven_tree(&self.lane.id).ok().flatten();
            let changed = !is_proven && change.as_ref().is_none_or(|change| !change.is_empty());
            let checked = &mut proof.checked;
            if is_proven && change.as_ref().is_some_and(|change| !change.is_empty()) {
                checked.push(Checked::note("No file changed since the last checks, which passed".into()));
            }
            checked.extend(needs_a_yes.clone().filter(|_| changed));
            let is_due = |gate: &&mut AcceptanceGate| match gate.kind.as_str() {
                COMMAND_WHEN_CHANGED => changed,
                COMMAND => !is_proven,
                _ => true,
            };
            for gate in proof.gates.iter_mut().filter(is_due) {
                if let (COMMAND, Some(command)) = (gate.kind.as_str(), &gate.command)
                    && let Some(refusal) = self.not_run(command)
                {
                    checked.push(refusal);
                    continue;
                }
                self.show(&format!("Checking: {}", gate.command.as_deref().unwrap_or(&gate.name)));
                let (ok, detail) = evaluate(gate, &self.folder(), &self.sandbox(), &self.outcome.assistant_text).await;
                (gate.passed, gate.evidence) = (Some(ok), Some(detail.clone()));
                let detail = if ok && gate.command.is_some() { String::new() } else { detail };
                checked.push(Checked::new(gate.command.as_ref().unwrap_or(&gate.name), ok, detail));
            }
            checked.extend(places(&self.outcome.assistant_text, &self.folder()).await);
            if checked.iter().all(|one| one.ok != Some(false)) {
                let names_files = checked.iter().any(|one| one.what == PLACES);
                checked.extend(self.shows_it(changed, asked, names_files).await);
                asked = true;
            }
            let wrong: Vec<String> =
                checked.iter().filter(|one| one.ok == Some(false)).map(|one| format!("- {}: {}", one.what, one.detail)).collect();
            proof.passed = wrong.is_empty();
            let failure = without_digits(&wrong.concat());
            // The same failure again: more tries of the same agent don't help then.
            let more = if !proof.passed && repairs_left > 0 && failure != failed_with {
                (repairs_left, failed_with) = (repairs_left - 1, failure);
                Some(("Repairing what a check found", self.repair(&wrong.join("\n"), change.as_deref().unwrap_or_default())))
            } else if proof.passed && settings.second_look && was_read.is_none() && !is_proven {
                let (read, message) = self.second_look(change.as_deref().unwrap_or_default()).await;
                was_read = Some(read);
                message.map(|message| ("Going over what a second agent said", message))
            } else {
                None
            };
            let Some((what, message)) = more else {
                proof.checked.extend(was_read.flatten());
                if let Some(now) = now.filter(|_| proof.passed && proof.checked.iter().all(|one| !one.is_due)) {
                    let _ = self.state.store.save_proven_tree(&self.lane.id, &now);
                }
                return;
            };
            // From here on the files can be others than the ones that were checked.
            let passed = std::mem::take(&mut proof.passed);
            if let Err(e) = self.go_on(what, message).await {
                stop_helpers_of(&self.state, &self.lane.id);
                proof.passed = passed && self.files().await == files;
                proof.checked.extend(was_read.flatten());
                let ok = (passed && !proof.passed).then_some(false);
                proof.checked.push(Checked::new(what, ok, format!("that was broken off: {e:#}")));
                return;
            }
        }
    }

    /// What has to show that this job was done. What can't be shown has to be said once, and is believed then.
    async fn shows_it(&self, changed: bool, asked: bool, names_files: bool) -> Vec<Checked> {
        let builds = self.lane.agent_role == AgentRole::Builder;
        let mut shown = Vec::new();
        if builds && changed {
            match self.shows {
                Shows::Faster => shown.push(self.is_faster(asked).await),
                _ => shown.extend(self.works(asked).await),
            }
        }
        match self.shows {
            Shows::Picture if changed || !builds => shown.push(self.picture(asked)),
            Shows::Sources => shown.extend(self.sources(asked, names_files)),
            _ => {}
        }
        shown
    }

    /// A command that an agent names to be checked by is held to the same as its own.
    fn sandbox(&self) -> SandboxPolicy {
        self.tools.sandbox_in(self.folder())
    }

    /// Why a command of an agent doesn't run now, if it doesn't: here it needs the person's yes.
    fn not_run(&self, command: &str) -> Option<Checked> {
        let policy = self.tools.live_autonomy_policy();
        let folder = self.folder();
        let may =
            policy.allows_bypass() && outside_copies_run(command, &folder).is_empty() && self.tools.waits_for_yes(Some(command)).is_none();
        let Some(needs) = approval_reason(command, &folder, policy.allows_mutating_shell()).filter(|_| !may) else {
            let at_work = nb_providers::permission::heed_command(None, command, &folder);
            let why = "NB Code did not run it: it brings new files into this copy, which came from outside";
            return at_work.iter().any(AtWork::brings_files).then(|| Checked::still_due(command, why));
        };
        Some(Checked::still_due(command, format!("NB Code did not run it: {needs}, and here you decide about that")))
    }

    /// Whether a command shows what the change does: it passes with it, and not without.
    async fn works(&self, asked: bool) -> Option<Checked> {
        let what = match self.shows {
            Shows::FailedFirst => "Fails without the change, passes with it",
            _ => "Works with the change, not without it",
        };
        let Some(command) = take_block(&self.outcome.assistant_text, "proof").1.filter(|command| !command.is_empty()) else {
            let wanted = matches!(self.shows, Shows::FailedFirst | Shows::Works);
            return wanted.then(|| Checked::new(what, (!asked).then_some(false), "no command shows it"));
        };
        if let Some(refusal) = self.not_run(&command) {
            return Some(refusal);
        }
        self.show(&format!("Trying it with and without the change: {command}"));
        let Some(before) = self.before.as_deref().filter(|_| self.lane.worktree_path.is_some()) else {
            let (ok, said) = run_command(&command, &self.folder(), &self.sandbox()).await;
            return Some(Checked::new(&command, ok, if ok { String::new() } else { said }));
        };
        Some(match failed_first::show(&command, &self.folder(), &self.sandbox(), before, &self.lane.id).await {
            // For a new thing it is natural that nothing can be built without it.
            Ok(Shown::Yes(said)) => Checked::new(what, true, format!("{command}\n\nWithout the change it {}", last_lines(&said))),
            Ok(Shown::NeverRan(said)) if self.shows != Shows::FailedFirst => {
                Checked::new(what, true, format!("{command}\n\nWithout the change it {}", last_lines(&said)))
            }
            Ok(Shown::NeverRan(said)) => Checked::new(
                what,
                (!asked).then_some(false),
                format!(
                    "without your change `{command}` can't even be built or loaded, so it never got to the fault. Write the test so that it runs on the old code too and fails because of the fault. If the fault is that it can't be built, say so. It {}",
                    last_lines(&said)
                ),
            ),
            Ok(Shown::StillFails(said)) => Checked::new(&command, false, said),
            Ok(Shown::PassedBefore) => Checked::new(
                what,
                false,
                format!(
                    "NB Code put your change aside, kept your tests and ran `{command}`: it passes without the change too, so it doesn't show what the change does. It has to fail for the reason you changed something"
                ),
            ),
            Ok(Shown::NothingToPutAside) => Checked::new(what, None, "only tests were changed"),
            Err(e) => Checked::still_due(what, format!("that could not be tried: {e:#}")),
        })
    }

    /// Whether it takes less time with the change, by more than it varies anyway.
    async fn is_faster(&self, asked: bool) -> Checked {
        const WHAT: &str = "Faster than without the change";
        let block = take_block(&self.outcome.assistant_text, "measure").1.unwrap_or_default();
        let line = |name: &str| {
            let given = block.lines().find_map(|line| line.trim().strip_prefix(name)?.strip_prefix(':'))?.trim();
            (!given.is_empty()).then(|| given.to_string())
        };
        let (Some(command), prepare) = (line("Run"), line("Prepare")) else {
            return Checked::new(WHAT, (!asked).then_some(false), "no command measures it");
        };
        if let Some(refusal) = prepare.iter().chain([&command]).find_map(|command| self.not_run(command)) {
            return refusal;
        }
        let Some(before) = self.before.as_deref().filter(|_| self.lane.worktree_path.is_some()) else {
            return Checked::new(WHAT, None, "without Git there is nothing to compare it with");
        };
        self.show(&format!("Measuring with and without the change: {command}"));
        let most = failed_first::LONGEST_MEASUREMENT;
        match failed_first::measure(&command, prepare.as_deref(), &self.folder(), &self.sandbox(), before, &self.lane.id, most).await {
            Ok(Measured::Times(times)) if times.is_faster() => Checked::new(WHAT, true, format!("{times}\n{command}")),
            Ok(Measured::Times(times)) => {
                Checked::new(WHAT, false, format!("{times}. A gain has to be more than that. NB Code measured `{command}` in turns"))
            }
            Ok(Measured::Fails { with_the_change, said }) => {
                let which = if with_the_change { "with" } else { "without" };
                Checked::new(WHAT, false, format!("`{command}` fails {which} the change, and has to work on both sides: it {said}"))
            }
            Ok(Measured::NothingToPutAside) => Checked::new(WHAT, None, "only tests and measurements were changed"),
            Ok(Measured::TakesTooLong) => {
                let why = format!(
                    "`{command}` has to run several times, in turns with the change and without it, and that took more than {} minutes. Measure less at once",
                    most.as_secs() / 60
                );
                if asked { Checked::still_due(WHAT, why) } else { Checked::new(WHAT, false, why) }
            }
            Err(e) => Checked::still_due(WHAT, format!("that could not be measured: {e:#}")),
        }
    }

    fn picture(&self, asked: bool) -> Checked {
        const WHAT: &str = "Shows a picture of this task";
        let steps = &self.outcome.tool_trace;
        let on_screen = evidence::steps_on_a_screen(steps);
        if self.lane.agent_role == AgentRole::Operator && !steps.is_empty() && on_screen == 0 {
            return Checked::new("Used it", (!asked).then_some(false), "it opened no browser and no screen, so nothing was tried");
        }
        let used = if on_screen > 0 { format!("after {on_screen} steps on the screen") } else { String::new() };
        match evidence::shows_a_picture(&self.outcome.assistant_text, &self.folder(), self.began) {
            Ok(_) => Checked::new(WHAT, true, used),
            Err(why) => Checked::new(WHAT, (!asked).then_some(false), why),
        }
    }

    fn sources(&self, asked: bool, names_files: bool) -> Option<Checked> {
        const WHAT: &str = "Opened the pages it links to";
        Some(match evidence::sources(&self.outcome.assistant_text, &self.outcome.tool_trace) {
            Sources::Opened(count) => Checked::new(WHAT, true, format!("{count} of {count}")),
            Sources::NotOpened(links) => Checked::new(
                WHAT,
                false,
                format!("these were cited and never opened: {}. Open each, or take out what rests on it", links.join(", ")),
            ),
            Sources::NotKnown => Checked::new(WHAT, None, "this model doesn't tell which pages it opened"),
            Sources::None if names_files => return None,
            Sources::None => {
                Checked::new("Says what it rests on", (!asked).then_some(false), "the answer names neither a file with its line nor a page")
            }
        })
    }

    fn repair(&mut self, wrong: &str, change: &str) -> String {
        let mut message = format!("{CHECK_FAILED}\n\n{wrong}");
        // An agent without a conversation of its own only has what is in this one.
        if self.outcome.provider_session_id.is_none() && !change.is_empty() {
            message.push_str(&format!("\n\n[What you changed so far]\n{}", clip(change, MOST_OF_CHANGE / 4)));
        }
        // What went wrong can say more about what is needed than the task did.
        if self.lesson.is_none() {
            self.lesson = crate::crew::lesson_for(&self.state, &self.lane, &self.folder(), wrong);
            if let Some(lesson) = &self.lesson {
                message.push_str(&format!("\n\n{}", crate::crew::told(&self.state, lesson)));
            }
        }
        let how = if self.lane.agent_role == AgentRole::Builder { HOW_TO_REPAIR } else { "Look again, and put it right." };
        format!("{message}\n\n{how} {ANSWER_AGAIN}")
    }

    /// Has work read by an agent that knows the task and the files, but not what the first one thought: a change, or the
    /// findings of a review. Returns that it was read, and what the helper has to be told of it.
    async fn second_look(&mut self, change: &str) -> (Option<Checked>, Option<String>) {
        let touched = change.lines().filter(|line| line.starts_with(['+', '-']) && !line.starts_with("+++") && !line.starts_with("---"));
        let answer = self.outcome.assistant_text.clone();
        let (what, ask, shown, then) = if self.lane.agent_role == AgentRole::Builder && touched.count() >= LINES_WORTH_A_LOOK {
            let (ask, then) = if self.shows == Shows::FailedFirst { (READ_FIX, FIX_WAS_READ) } else { (READ_IT, WAS_READ) };
            ("Read by a second agent", ask, format!("[What it changed, in `{}`]\n{}", self.request.cwd, clip(change, MOST_OF_CHANGE)), then)
        } else if self.shows == Shows::Disproved && verdict(&answer) == Some(false) {
            ("Held when a second agent tried to disprove it", DISPROVE_IT, format!("[What it found]\n{answer}"), WAS_DISPROVED)
        } else {
            return (None, None);
        };
        // A helper of a helper is read by the one that asked for it.
        if self.lane.depth > 0 {
            return (None, None);
        }
        self.show("A second agent looks at it…");
        let mut tools = self.tools.clone();
        tools.capabilities = self.state.profile_for(AgentRole::Reviewer).capabilities;
        (tools.spawn_lane, tools.cancel_lane) = (None, None);
        if tools.seal.is_none() {
            tools.seal = Some(crate::helper_copy::seal_reader(&self.state, &self.project, &self.lane).await);
        }
        let task = self.request.messages.first().map(|first| first.content.as_str()).unwrap_or_default();
        let content = format!("[The task another agent was given]\n{}\n\n{shown}\n\n{ask}", clip(task, MOST_OF_CHANGE / 4));
        let request = ModelRequest {
            system_prompt: self.state.profile_for(AgentRole::Reviewer).system_preamble,
            messages: vec![said("user", content)],
            tools: tools.tools(),
            // In a copy it can try what it suspects. The files of the person themselves are only there to read.
            mode: if self.lane.worktree_path.is_some() { self.request.mode } else { nb_core::TurnMode::Ask },
            resume_session_id: None,
            ..self.request.clone()
        };
        // Only the wait for its place is cut short. What the second agent does there has the time of all checks.
        let place = async {
            #[cfg(test)]
            if SECOND_LOOK_TEST.lock().unwrap().as_ref().is_some_and(|(id, _, never)| *never && *id == self.lane.id) {
                std::future::pending::<()>().await;
            }
            place_for(&self.state, &self.whose(), &self.provider, &request, Some(&tools)).await
        };
        let patience = second_look_patience(&self.lane.id);
        let Ok(_place) = tokio::time::timeout(patience, place).await else {
            let why = format!("no place for a second agent came free in {} minutes", patience.as_secs() / 60);
            return (Some(Checked::still_due(what, why)), None);
        };
        // It may build and try things in this copy, but what it leaves there is not part of the work.
        let lent = if self.lane.worktree_path.is_some() { failed_first::lend(&self.folder(), &self.lane.id).await.ok() } else { None };
        let seen = self.ask(request, tools, Some("Second look · ".into()), false, true).await;
        drop(lent);
        // A look that can't be had is no reason to hold back the work, but it is said.
        let seen = match seen {
            Ok(seen) => seen,
            Err(e) => return (Some(Checked::still_due(what, format!("the second agent could not finish: {e:#}"))), None),
        };
        self.count(&seen);
        let report = without_verdict(&seen.assistant_text);
        let found = verdict(&seen.assistant_text);
        let text = format!("A second agent looked at it:\n\n{report}");
        let at = self.outcome.tool_trace.len();
        self.outcome.notes.push(WorkNote { at, text, time: Utc::now().timestamp_millis(), report: false, thought: false });
        let checked = match found {
            Some(true) => Checked::new(what, true, report),
            Some(false) => Checked::new("A second agent found something, and it was gone over", None, report),
            None => Checked::new(what, None, format!("it came to no verdict:\n{report}")),
        };
        // What it said without a verdict can be just as right.
        let message = (found != Some(true)).then(|| format!("{then}\n\n{}\n\n{ANSWER_AGAIN}", seen.assistant_text));
        (Some(checked.in_words()), message)
    }
}

fn said(role: &str, content: String) -> ChatMessage {
    ChatMessage { role: role.into(), content, reasoning: None, tool_calls: None, tool_call_id: None }
}

const CHECK_FAILED: &str = "Your work is not finished. NB Code checked it, and this doesn't hold up:";
const HOW_TO_REPAIR: &str = "Find the cause before you change anything, and fix that. Never make a check pass by weakening it: no skipped or \
deleted tests, no swallowed errors. If something failed before you touched it too, show that and leave it.";
const ANSWER_AGAIN: &str = "Then write your whole answer again from the start, with its blocks for NB Code. It goes to the person who gave you \
the task. They have seen neither your last answer nor this message, so answer the task itself, and leave out what a check said and what you \
got wrong on the way.";
const FIX_WAS_READ: &str = "Another agent read your change. It knows the task and the files, but not your reasons, so it can be wrong. Take each \
point and try it or follow it through the code. Fix what is real, together with a test that would have caught it, and leave what isn't.";
const WAS_READ: &str = "Another agent read your change. It knows the task and the files, but not your reasons, so it can be wrong. Take each \
point and try it or follow it through the code. Fix what is real with the smallest change that does it, together with a test that would have \
caught it. Leave what isn't, and add nothing the task didn't ask for.";
const WAS_DISPROVED: &str = "Another agent tried to disprove what you found. It can be wrong too. Take out each finding that fell, unless you can \
show that it is real. Only take out: add nothing new.";
// The same fault is often in more than one place, so next to a fix what was broken before counts too. Next to something new it
// only makes the change grow.
const READ_FIX: &str = "Read this change before it reaches the person. Does it do all of what the task asked, and does it break something else? \
Read the code around it, and run what helps you to be sure: this is a copy, and what you leave in it is taken away. Then read what the project \
promises about the code that was touched: in its README and docs, in comments, types and tests. Try these promises one by one on the changed \
code. One that it still breaks counts, also when it was broken before. Apart from that, only what this change brings in counts. Leave out what \
you couldn't confirm. The last line is `VERDICT: FIX` when there is something to put right, and `VERDICT: PASS` when there isn't.";
const READ_IT: &str = "Read this change before it reaches the person. Three things count: something the task asked for that isn't there, \
something that worked and that it breaks, and a promise of the project that the changed code doesn't keep. Read the code around it and who uses \
it, and what README, docs, comments, types and tests promise there. Try these promises one by one. This is a copy: run what helps you to be \
sure, and what you leave in it is taken away. What was broken before and isn't part of the task doesn't count. Name it in one sentence above \
the last line. Show for each finding what someone really does here and what they get. What nobody in this project can do, what the task didn't \
ask for, a test that is missing, and how you would have written it are not findings. The last line is `VERDICT: FIX` when there is something to \
put right, and `VERDICT: PASS` when there isn't.";
const DISPROVE_IT: &str = "Try to disprove each of these findings. Read the code it names and everything on the way there, or run it. A finding \
falls when it isn't true, when the docs or the types of this project rule it out, and when it only says that a test is missing. If a change \
was reviewed, one also falls when it was so before that change, unless the task asked for just that. If the task was to look at code as it is, \
there is no change, and it doesn't matter how long it was so. A finding holds when a rule of the project is broken, also where nothing uses \
that code yet. A closing sentence about a missing test is no finding: pass over it. For each finding write one line: `HOLDS` or `FALLS`, and \
what shows it. Look for nothing new. This time the last line is `VERDICT: PASS` when all of them hold, and `VERDICT: FIX` when one falls.";

fn without_verdict(text: &str) -> String {
    let is_verdict = |line: &&str| !line.trim_matches(|c: char| !c.is_alphanumeric()).to_uppercase().starts_with("VERDICT: ");
    text.lines().filter(is_verdict).collect::<Vec<_>>().join("\n").trim().into()
}

/// The answer as the person reads it, without what is only there for NB Code.
pub fn for_people(answer: &str) -> String {
    without_verdict(&["proof", "measure", "lesson"].iter().fold(answer.to_string(), |answer, kind| take_block(&answer, kind).0))
}

/// Whether a review found nothing to fix. `None` when it doesn't say.
pub(crate) fn verdict(text: &str) -> Option<bool> {
    let text = text.to_uppercase();
    let last = |word: &str| text.rfind(&format!("VERDICT: {word}"));
    let (pass, fix) = (last("PASS"), last("FIX"));
    (pass.is_some() || fix.is_some()).then_some(pass > fix)
}

/// The same failure once more, whatever times and line numbers it has now.
fn without_digits(text: &str) -> String {
    text.chars().filter(|c| !c.is_ascii_digit() && !c.is_whitespace()).collect()
}

/// What has to pass after a change to this project: the commands its owner agreed to, or else a type check that every
/// project of its kind has. A type check runs what the project brings along, so where an outsider wrote that, it needs a yes
/// first, and what comes back then says how to give it.
fn usual_checks(state: &AppState, project: &Project, lane: &SubagentLane, folder: &Path) -> (Vec<AcceptanceGate>, Option<Checked>) {
    let place = |root: &Path| Place { project: project.clone(), root: root.into(), thread_id: lane.parent_thread_id.clone() };
    let here = place(folder);
    // The person says yes in the thread. A helper's copy of its files is made for one task, and nobody is asked there.
    let of_thread = crate::crew::folder_of_thread(state, lane).map(|folder| place(&folder));
    let asked_in = of_thread.filter(|there| there.from_outside(state) == here.from_outside(state)).unwrap_or_else(|| here.clone());
    let file = here.file();
    let offered = || ["typecheck", "test"].iter().filter_map(|id| file.action(id));
    let known: Vec<AcceptanceGate> = offered()
        .filter(|action| agreed(state, &asked_in, action))
        .map(|action| {
            let command =
                if action.folder.is_empty() { action.command.clone() } else { format!("cd '{}' && {}", action.folder, action.command) };
            check(&action.name, COMMAND_WHEN_CHANGED, Some(command))
        })
        .collect();
    if !known.is_empty() {
        return (known, None);
    }
    let type_check = type_check(folder);
    if !here.from_outside(state) {
        return (type_check.into_iter().collect(), None);
    }
    let (name, how) = match (offered().next(), type_check) {
        (Some(action), _) => (
            action.name.clone(),
            format!("To allow it, run “{}” once in this chat, under Actions. That counts for every agent you call here", action.name),
        ),
        (None, Some(check)) => {
            let command = check.command.unwrap_or_default();
            (check.name, format!("The project has no action you could allow it with, so run `{command}` yourself once you trust the files"))
        }
        (None, None) => return (Vec::new(), None),
    };
    let why = "NB Code did not run it: someone outside wrote these files, and it runs what they bring along";
    (Vec::new(), Some(Checked::still_due(name, format!("{why}. {how}"))))
}

fn type_check(folder: &Path) -> Option<AcceptanceGate> {
    let has = |file: &str| folder.join(file).is_file();
    let command = if has("Cargo.toml") {
        "cargo check --quiet"
    } else if has("apps/web/tsconfig.json") && has("apps/web/node_modules/.bin/tsc") {
        "cd apps/web && ./node_modules/.bin/tsc --noEmit"
    } else if has("tsconfig.json") && has("node_modules/.bin/tsc") {
        "./node_modules/.bin/tsc --noEmit"
    } else {
        return None;
    };
    Some(check("Type check", COMMAND_WHEN_CHANGED, Some(command.into())))
}

async fn evaluate(gate: &AcceptanceGate, folder: &Path, sandbox: &SandboxPolicy, answer: &str) -> (bool, String) {
    match gate.kind.as_str() {
        COMMAND | COMMAND_WHEN_CHANGED => match &gate.command {
            Some(command) => run_command(command, folder, sandbox).await,
            None => (false, "it has no command".into()),
        },
        // What version 0.10 wrote down for a review.
        "loop_acceptance" => match answer.trim().lines().next_back().map(str::trim) {
            Some("VERDICT: PASS") if !for_people(answer).is_empty() => (true, "Goal verified".into()),
            Some("VERDICT: FIX") if answer.lines().any(|line| line.trim() == "OWNER REQUIRED") => (false, "Owner action required".into()),
            Some("VERDICT: FIX") if !for_people(answer).is_empty() => (false, "The reviewer found work left to do".into()),
            _ => (false, "The reviewer did not supply evidence and a final verdict".into()),
        },
        VERDICT | "review_verdict_pass" => match verdict(answer) {
            Some(true) => (true, "nothing to fix".into()),
            Some(false) => (true, "something to fix".into()),
            None => (false, "the review has to end with the line `VERDICT: PASS` or `VERDICT: FIX`".into()),
        },
        "non_empty_diff" => match crate::thread_worktrees::changed_files(folder).await {
            Ok(files) => (!files.is_empty(), format!("{} changed file(s)", files.len())),
            Err(e) => (false, format!("could not read the changes: {e:#}")),
        },
        _ => (true, "recorded".into()),
    }
}

/// The end of what a command said, for a person to see why it failed.
fn last_lines(said: &str) -> String {
    let lines: Vec<&str> = said.lines().filter(|line| !line.trim().is_empty() && !matches!(*line, "STDOUT:" | "STDERR:")).collect();
    let from = lines.len().saturating_sub(8).max(1);
    [lines.first().copied().unwrap_or("failed"), &clip(&lines[from.min(lines.len())..].join("\n"), 700)].join("\n")
}

pub async fn run_command(command: &str, folder: &Path, sandbox: &SandboxPolicy) -> (bool, String) {
    run_for(CHECK_TIMEOUT, command, folder, sandbox).await
}

/// The same, and stops it when it takes longer than `most`.
pub async fn run_for(most: Duration, command: &str, folder: &Path, sandbox: &SandboxPolicy) -> (bool, String) {
    let _build_permit = crate::governor::acquire_build_verify().await;
    // Files that come in meanwhile are no part of what the user allowed.
    let _at_work = AtWork::running_files(folder);
    let done = match nb_providers::shell::run(command, folder, most, false, sandbox, None).await {
        Ok(done) => done,
        Err(e) => return (false, format!("could not start: {e}")),
    };
    // A server it started for itself would be in the way of the next check.
    done.end_background();
    if done.ok() {
        return (true, "passed".into());
    }
    if done.timed_out {
        return (false, format!("was still running after {} minutes, so it was stopped", most.as_secs() / 60));
    }
    // Compilers and test runners say what is wrong last, and on either stream.
    let said = done.output();
    let from = said.trim().char_indices().rev().nth(CHECK_OUTPUT_CHARS).map_or(0, |(at, _)| at);
    let code = done.code.map_or("a signal".into(), |c| format!("exit code {c}"));
    (false, format!("ended with {code}\n{}", &said.trim()[from..]))
}

static PLACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"([\w@+-][\w./@+-]*\.[A-Za-z]\w*):(\d+)").expect("a valid pattern"));

/// Whether the places in the code that an answer names are there. `None` when it names none.
async fn places(answer: &str, folder: &Path) -> Option<Checked> {
    let named: Vec<(&str, usize)> =
        PLACE.captures_iter(answer).filter_map(|found| Some((found.get(1)?.as_str(), found[2].parse().ok()?))).collect();
    if named.is_empty() {
        return None;
    }
    let files = crate::file_index::names(folder).await;
    let ending = |path: &str| Path::new(path).extension().map(|ending| ending.to_os_string());
    let (mut right, mut wrong) = (0, Vec::new());
    for (path, line) in named {
        let at_end = format!("/{path}");
        // People and agents leave out the folders in front.
        let meant: Vec<PathBuf> = std::iter::once(folder.join(path))
            .filter(|file| file.is_file())
            .chain(files.iter().filter(|name| name.ends_with(&at_end)).map(|name| folder.join(name)))
            .collect();
        let lines = meant.iter().filter_map(|file| nb_core::inside::read(file).ok()).map(|text| text.split(|b| *b == b'\n').count()).max();
        match lines {
            Some(lines) if line <= lines => right += 1,
            Some(lines) => wrong.push(format!("`{path}:{line}` (that file has {lines} lines)")),
            // `example.com:443` is no file, and neither is anything else this project has no files like.
            None if files.iter().any(|name| ending(name) == ending(path)) => wrong.push(format!("`{path}:{line}` (there is no such file)")),
            None => {}
        }
    }
    wrong.dedup();
    let what = PLACES;
    match (right, wrong.is_empty()) {
        (0, true) => None,
        (_, true) => Some(Checked::new(what, true, "")),
        _ => Some(Checked::new(what, false, format!("these are not there: {}", wrong.join(", ")))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nb_core::new_id;

    fn no_sandbox() -> SandboxPolicy {
        SandboxPolicy::new(nb_core::SandboxMode::Off, "/tmp".into())
    }

    #[tokio::test]
    async fn a_check_counts_as_running_until_it_has_ended() {
        let copy = std::env::temp_dir().canonicalize().unwrap().join(new_id("nb-check-copy"));
        std::fs::create_dir(&copy).unwrap();
        let (state, project, _) = crate::orchestrator::tests::make_test_state();
        state.store.mark_outside_copy(&project.id, &copy.to_string_lossy()).unwrap();
        let runs = || nb_core::outside::are_running(&copy);
        let check = async { run_command("touch began; while [ ! -e go ]; do sleep 0.05; done", &copy, &no_sandbox()).await.0 };
        let look = async {
            while !copy.join("began").exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let while_it_runs = runs();
            std::fs::write(copy.join("go"), "").unwrap();
            while_it_runs
        };
        assert_eq!(tokio::join!(check, look), (true, true));
        assert!(!runs());
        std::fs::remove_dir_all(copy).unwrap();
    }

    #[tokio::test]
    async fn a_failed_check_reports_what_the_command_said_last() {
        let failing = "yes compiling | head -n 2000; echo 'error: missing semicolon' >&2; exit 3";
        let (ok, evidence) = run_command(failing, &std::env::temp_dir(), &no_sandbox()).await;
        assert!(!ok && evidence.starts_with("ended with exit code 3\n"), "{evidence}");
        assert!(evidence.ends_with("error: missing semicolon") && evidence.len() < 4000);
        assert!(run_command("true", &std::env::temp_dir(), &no_sandbox()).await.0);

        // A check that is stopped, or leaves a server running, takes everything it started with it.
        let folder = std::env::temp_dir().join(new_id("nb-check"));
        std::fs::create_dir(&folder).unwrap();
        let alive = |file: &str| {
            let id = std::fs::read_to_string(folder.join(file)).unwrap();
            // The number is one of the shell's own on Windows.
            let ask = ["-c", "kill -0 \"$0\" 2>/dev/null", id.trim()];
            std::process::Command::new(crate::user_shell::shell()).args(ask).status().unwrap().success()
        };
        let cut_off = "sleep 300 & echo $! > stopped; wait";
        let _ = tokio::time::timeout(Duration::from_secs(2), run_command(cut_off, &folder, &no_sandbox())).await;
        let started = std::time::Instant::now();
        assert!(run_command("sleep 300 & echo $! > server", &folder, &no_sandbox()).await.0);
        assert!(started.elapsed() < Duration::from_secs(20), "it waited for the server");
        for _ in 0..750 {
            if !alive("stopped") && !alive("server") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!alive("stopped") && !alive("server"));
        std::fs::remove_dir_all(&folder).unwrap();

        // Nobody is asked about "git status", which starts what the project's own settings name.
        let project = std::env::temp_dir().join(new_id("check"));
        std::fs::create_dir(&project).unwrap();
        for args in [["init", "-q", "."], ["config", "core.fsmonitor", "touch started; false"]] {
            assert!(tokio::process::Command::new("git").args(args).current_dir(&project).status().await.unwrap().success());
        }
        let (ok, evidence) = run_command("git status", &project, &no_sandbox()).await;
        let started = project.join("started").exists();
        std::fs::remove_dir_all(&project).unwrap();
        assert!(ok && !started, "{evidence}");
    }

    #[tokio::test]
    async fn places_that_are_not_there_are_noticed() {
        let folder = std::env::temp_dir().join(new_id("nb-places"));
        std::fs::create_dir_all(folder.join("src/pages")).unwrap();
        std::fs::write(folder.join("src/pages/cart.ts"), "one\ntwo\nthree\n").unwrap();
        let of = |answer: &'static str| places(answer, &folder);
        assert_eq!(of("It is in `cart.ts:2` and src/pages/cart.ts:3-4.").await.unwrap().ok, Some(true));
        assert_eq!(of("Nothing at localhost:7337, example.com:443 or 10:30.").await, None);
        let wrong = of("See src/pages/cart.ts:90, and basket.ts:1.").await.unwrap();
        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!(wrong.ok, Some(false));
        assert!(wrong.detail.contains("4 lines") && wrong.detail.contains("no such file"), "{}", wrong.detail);
    }

    #[test]
    fn a_verdict_is_the_last_one_and_people_do_not_see_it() {
        assert_eq!(verdict("I would say VERDICT: FIX if it did.\n**Verdict: Pass**"), Some(true));
        assert_eq!(verdict("Fine."), None);
        let answer = "Fine.\n\n```proof\ncargo test one\n```\n\n```lesson\nWhen: x\n```\n**VERDICT: PASS**";
        assert_eq!(for_people(answer), "Fine.");
        assert_eq!(without_digits("a.ts:12 failed in 3.1 s"), without_digits("a.ts:14 failed in 2.9 s"));
    }
}
