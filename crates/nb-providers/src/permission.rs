//! Puts an agent's permission question to the user and waits for the answer.

use crate::ToolContext;
use crate::outside_commands::{
    WAIT_FOR_FILES, WHAT_YES_MEANS, brings_files_unseen, can_run_files_of, copies_that_get_files, copies_with_running_files,
    goes_on_unseen, needs_own_yes,
};
use crate::outside_tools;
use crate::types::StreamEvent;
use nb_core::outside::{self, AtWork};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tokio::sync::mpsc;

pub const ALLOW: &str = "Allow";
const ALLOW_REPLY: &str = "Allow for the rest of this reply";
pub const DENY: &str = "Don't allow";

/// The answers to choose from.
pub const OPTIONS: [&str; 3] = [ALLOW, ALLOW_REPLY, DENY];

/// Goes before what the user said instead of an answer.
const BUT_SAID: &str = "The user did not allow this and said: ";

/// What an agent is told when a thread is set to plan or to answer only.
pub const ONLY_READS: &str = "This thread is set to change nothing. Leave this step out, and say in your reply what you would do.";

/// Shown in the text box below them.
pub const OR_SAY: &str = "Or say what to do instead";

/// What a tool is called with, for the person who decides. Long values come last, so a text that is cut off still says which
/// file or chat it is about.
pub fn describe_arguments(arguments: &Value) -> String {
    let Some(arguments) = arguments.as_object() else { return arguments.to_string() };
    let mut parts: Vec<String> = arguments.iter().map(|(name, value)| format!("{}:{value}", Value::from(name.as_str()))).collect();
    parts.sort_by_key(String::len);
    format!("{{{}}}", parts.join(","))
}

/// How much of a text the person sees before they decide.
const SHOWN: usize = 1_500;

/// The beginning of a long text, and how long all of it is.
fn beginning(text: &str) -> (&str, Option<String>) {
    match text.char_indices().nth(SHOWN) {
        Some((end, _)) => (&text[..end], Some(format!("… {} characters in all", text.chars().count()))),
        None => (text, None),
    }
}

pub(crate) fn shortened(text: &str) -> String {
    let (shown, length) = beginning(text);
    length.map_or_else(|| shown.into(), |length| format!("{shown}\n{length}"))
}

/// A change the way the message box shows one: what goes has a `-` in front, and what comes a `+`.
pub(crate) fn change(goes: &str, comes: &str) -> String {
    let signed = |sign: char, text: &str| -> Vec<String> {
        let (shown, length) = beginning(text);
        shown.lines().map(|line| format!("{sign}{line}")).chain(length).collect()
    };
    [signed('-', goes), signed('+', comes)].concat().join("\n")
}

/// The same for a file that is written as a whole.
pub(crate) fn whole_file(text: &str) -> String {
    if text.is_empty() { "The file will be empty.".into() } else { change("", text) }
}

#[derive(Debug, PartialEq)]
pub enum Permission {
    Once,
    /// This and everything like it until the reply is finished.
    Reply,
    /// Holds what to tell the agent.
    Denied(String),
}

impl Permission {
    /// What the user said instead of choosing, for an agent whose permission requests only take yes or no.
    pub(crate) fn words(&self) -> Option<&str> {
        match self {
            Self::Denied(message) => message.strip_prefix(BUT_SAID),
            _ => None,
        }
    }
}

/// Whether an answer is one of the choices offered here, which say nothing without their question.
pub fn is_permission_choice(answer: &str) -> bool {
    [ALLOW, ALLOW_REPLY, DENY].contains(&answer)
}

pub fn is_for_the_reply(answer: &str) -> bool {
    answer.trim() == ALLOW_REPLY
}

/// Stops an agent from starting where it would take the project's word for which programs to start with it.
pub(crate) async fn heed_project_settings(agent: &str, name: &str, cwd: &str, tx: &mpsc::Sender<StreamEvent>) -> anyhow::Result<()> {
    let Some(message) = unseen_project_settings(agent, name, Path::new(cwd)).await else { return Ok(()) };
    let _ = tx.send(StreamEvent::Error { code: "project_settings".into(), message: message.clone(), retryable: false }).await;
    anyhow::bail!(message)
}

/// Whether this agent takes a project's own settings as they are: it never has to ask, and nobody in the sandbox can have
/// left them there for it. In the sandbox itself they do no harm.
pub(crate) async fn trusts_project(ctx: Option<&ToolContext>, cwd: &str) -> bool {
    let Some(ctx) = ctx.filter(|ctx| ctx.has_full_access()) else { return false };
    let folder = cwd.to_string();
    // This waits for Git.
    let was_here = move || nb_core::outside::an_agent_was_here(Path::new(&folder));
    ctx.is_confined() || !tokio::task::spawn_blocking(was_here).await.unwrap_or(true)
}

pub(crate) async fn settings_left_out(agent: &str, folder: &Path) -> Vec<String> {
    let (agent, dir) = (agent.to_string(), folder.to_path_buf());
    let found = tokio::task::spawn_blocking(move || nb_core::agent_settings::left_out_by(&agent, &dir)).await;
    // It never ends in another way, and then nothing may be followed.
    found.unwrap_or_else(|_| vec![folder.display().to_string()])
}

/// What to tell the person when a project has settings for this agent that nobody has allowed.
pub(crate) async fn unseen_project_settings(agent: &str, name: &str, folder: &Path) -> Option<String> {
    let files = settings_left_out(agent, folder).await;
    (!files.is_empty()).then(|| {
        format!(
            "{name} may follow this project's own settings in {}, which can start programs. Look at them, then allow them under Changes.",
            files.join(", ")
        )
    })
}

/// Asks where the project does. `command` is the one it is about, if it is one.
pub(crate) async fn ask(ctx: Option<&ToolContext>, agent: &str, wants_to: &str, command: Option<&str>) -> Permission {
    // Read again each time, because the user can change it while the agent works.
    let Some(free) = ctx.filter(|c| c.live_autonomy_policy().allows_bypass()) else {
        return ask_person(ctx, agent, wants_to).await;
    };
    let Some(copy) = free.waits_for_yes(command) else { return Permission::Once };
    let because = whose_files_are_here(&copy);
    ask_once(ctx, agent, wants_to, &BTreeSet::from([copy]), &because, false).await
}

/// Asks whatever the project allows, for a tool that may change something in a thread that should change nothing.
pub(crate) async fn ask_person(ctx: Option<&ToolContext>, agent: &str, wants_to: &str) -> Permission {
    let Some(ask_user) = ctx.and_then(|c| c.ask_user.as_ref()) else {
        return Permission::Denied("Nobody is here to approve this. Go on without it and say in your reply what you could not do.".into());
    };
    match ask_user(format!("{agent} wants to {wants_to}"), OPTIONS.map(String::from).to_vec(), Some(OR_SAY.into())).await {
        Ok(answer) => Permission::from_answer(&answer),
        Err(error) => Permission::Denied(format!("The user did not answer: {error}")),
    }
}

/// Each message with the copies the person allowed nothing for in the reply to it, and why.
static REFUSED: Mutex<BTreeMap<(String, PathBuf), String>> = Mutex::new(BTreeMap::new());

/// Asks before `command` runs the files of `copies`, which came from outside.
pub(crate) async fn ask_about_copies(
    ctx: Option<&ToolContext>,
    agent: &str,
    wants_to: &str,
    command: &str,
    copies: &BTreeSet<PathBuf>,
) -> Permission {
    if brings_files_unseen(command) {
        return Permission::Denied(WAIT_FOR_FILES.into());
    }
    ask_once(ctx, agent, wants_to, copies, &can_run_files_of(copies), needs_own_yes(command, copies)).await
}

/// Asks what a yes settles for these copies until new files come in, and a no until the person writes again. `about_new_files`
/// when an earlier yes isn't enough.
async fn ask_once(
    ctx: Option<&ToolContext>,
    agent: &str,
    wants_to: &str,
    copies: &BTreeSet<PathBuf>,
    because: &str,
    about_new_files: bool,
) -> Permission {
    // Another question may have settled it since.
    if !about_new_files && copies.iter().all(|copy| outside::unallowed_copy(copy).is_none()) {
        return Permission::Once;
    }
    let refused = |why: &str| {
        Permission::Denied(format!(
            "This did not run: {because}, and {why}. Go on without it. Reading and changing files here is fine. Say in your reply what you could not run."
        ))
    };
    let message = ctx.and_then(|ctx| began_with(&ctx.store, ctx.thread_id.as_ref()?)).map(|(id, _)| id);
    let about: BTreeSet<_> = message.iter().flat_map(|id| copies.iter().map(move |copy| (id.clone(), copy.clone()))).collect();
    let earlier = REFUSED.lock().expect("refused lock").iter().find(|(one, _)| about.contains(one)).map(|(_, why)| why.clone());
    if let Some(why) = earlier {
        return refused(&why);
    }
    let Some(ask_user) = ctx.and_then(someone_to_ask) else { return refused(NOBODY) };
    let before = as_they_are(copies);
    let question = format!("{agent} wants to {wants_to}\n\nNB Code asks because {because}. {WHAT_YES_MEANS}.");
    let why = match ask_user(question, [ALLOW, DENY].map(String::from).to_vec(), Some(OR_SAY.into())).await {
        Ok(answer) => match Permission::from_answer(&answer) {
            // What they say can be another way to do it, which is asked about again.
            Permission::Denied(said) if answer.trim() != DENY => return Permission::Denied(said),
            Permission::Denied(_) => NOT_ALLOWED.into(),
            _ if as_they_are(copies) != before => {
                return Permission::Denied("New files came in while the user was asked, so this did not run. Try it again.".into());
            }
            _ => {
                allow_commands(before);
                return Permission::Once;
            }
        },
        Err(error) => format!("the user did not answer whether it may ({error})"),
    };
    REFUSED.lock().expect("refused lock").extend(about.into_iter().map(|one| (one, why.clone())));
    refused(&why)
}

const NOT_ALLOWED: &str = "the user did not allow it";
const NOBODY: &str = "nobody is here to allow it";

/// Asks before an agent that works with a stranger's files uses a connected service, whatever the project allows: the files can
/// talk it into that. `given` is all that the tool gets, and `also` what it can do here.
pub(crate) async fn ask_to_reach_out(ctx: &ToolContext, agent: &str, tool: &str, given: &Value, also: Option<String>) -> Permission {
    let whose = outside_tools::whose(&ctx.workspace_root);
    let id = ctx.lane_id.as_deref().or(ctx.thread_id.as_deref()).unwrap_or_default();
    let written = || last_message(&ctx.store, ctx.thread_id.as_deref()?);
    let wish = outside_tools::Wish::new(agent, outside_tools::visible(tool), given, also);
    outside_tools::ask_first(id, &whose, someone_to_ask(ctx), &written, &wish).await.map_or_else(Permission::Denied, |()| Permission::Once)
}

fn whose_files_are_here(folder: &Path) -> String {
    outside::whose(folder).map_or("the files here came from outside".into(), |whose| format!("the files here are from {whose}"))
}

/// Whom to ask, if anybody is there.
pub(crate) fn someone_to_ask(ctx: &ToolContext) -> Option<&crate::AskUserFn> {
    ctx.ask_user.as_ref().filter(|_| !ctx.thread_id.as_ref().is_some_and(|chat| is_unattended(&ctx.store, chat)))
}

/// Whether a chat works by itself now: for an automation, a goal that goes on, or a pull request that it watches.
pub fn is_unattended(store: &nb_core::Store, chat: &str) -> bool {
    let kind = began_with(store, chat).map(|(_, kind)| kind);
    match kind.as_deref() {
        // A request from somebody else is shown like an automation, but it waits for the owner.
        Some("automation") => !store.is_from_outside(chat),
        kind => matches!(kind, Some("goal_check" | "goal_resume" | "watch")),
    }
}

/// The message that the work of a chat began with, by its id and kind. After a restart, a refusal of the provider or the end of
/// something in the background, the work goes on for whoever it was for.
fn began_with(store: &nb_core::Store, chat: &str) -> Option<(String, String)> {
    let sent = store.list_sent_messages(chat, None, 50).unwrap_or_default();
    let mut messages = sent.into_iter().map(|message| {
        let details: serde_json::Value = serde_json::from_str(&message.metadata_json).unwrap_or_default();
        // A pull request that it watches had news.
        let kind = if details["watch"] == true { "watch" } else { details["kind"].as_str().unwrap_or_default() };
        (message.id, kind.to_string())
    });
    messages.find(|(_, kind)| kind == "goal_resume" || !kind.ends_with("_resume") && !["background_task", "try_again"].contains(&&**kind))
}

/// The message that came into a chat last, also one that the agent got while it works.
pub(crate) fn last_message(store: &nb_core::Store, chat: &str) -> Option<String> {
    Some(store.list_sent_messages(chat, None, 1).ok()?.pop()?.id)
}

/// Copies with what came into each of them last.
pub(crate) type AsTheyAre = BTreeMap<PathBuf, Option<String>>;

pub(crate) fn as_they_are(copies: &BTreeSet<PathBuf>) -> AsTheyAre {
    copies.iter().map(|copy| (copy.clone(), outside::came_last(copy))).collect()
}

pub(crate) fn allow_commands(copies: AsTheyAre) {
    for (copy, last) in copies {
        if let Err(e) = outside::allow_commands(&copy, last) {
            tracing::warn!("could not keep that commands may run in {}: {e:#}", copy.display());
        }
    }
}

/// Call this when a command is let through. Files that it takes from other commits are none that the user was asked about, and Git
/// doesn't always write in its log that they came. Keep what this returns until the command has ended.
#[must_use]
///
/// What `ctx` runs on another computer or in a container is nothing of this one. The files that come from there are heeded when they
/// arrive.
pub fn heed_command(ctx: Option<&ToolContext>, command: &str, folder: &Path) -> Vec<AtWork> {
    if ctx.is_some_and(|ctx| ctx.away.is_some()) {
        return Vec::new();
    }
    let (copies, is_noted) = copies_that_get_files(command, folder);
    for copy in copies.iter().filter(|_| !is_noted) {
        if let Err(e) = outside::has_changed(copy) {
            tracing::warn!("could not note that files came into {}: {e:#}", copy.display());
        }
    }
    let running: Vec<_> = copies_with_running_files(command, folder).iter().filter_map(|copy| AtWork::running_files(copy)).collect();
    if goes_on_unseen(command) {
        // Nobody hears when it ends, so it counts for as long as NB Code runs.
        running.into_iter().for_each(std::mem::forget);
        return copies.iter().filter_map(|copy| AtWork::bringing_files(copy)).collect();
    }
    copies.iter().filter_map(|copy| AtWork::bringing_files(copy)).chain(running).collect()
}

/// Why a thread that changes nothing leaves such a command out.
pub(crate) fn only_reads_copies(copies: &BTreeSet<PathBuf>) -> String {
    format!("This did not run: {}. {ONLY_READS}", can_run_files_of(copies))
}

impl Permission {
    pub fn from_answer(answer: &str) -> Self {
        match answer.trim() {
            ALLOW => Self::Once,
            ALLOW_REPLY => Self::Reply,
            DENY => Self::Denied("The user did not allow this.".into()),
            said => Self::Denied(format!("{BUT_SAID}{said}")),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use nb_core::AutonomyPolicy;
    use std::sync::{Arc, Mutex};

    /// A chat turn whose user gives `answer` to every question. Returns the questions asked.
    pub(crate) fn turn(policy: AutonomyPolicy, answer: Option<&str>) -> (ToolContext, Arc<Mutex<Vec<String>>>) {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let ask_user = answer.map(|answer| {
            let (answer, asked) = (answer.to_string(), asked.clone());
            let ask: crate::AskUserFn = Arc::new(move |question, _, _| {
                asked.lock().unwrap().push(question);
                let answer = answer.clone();
                Box::pin(async move { Ok(answer) })
            });
            ask
        });
        let ctx = ToolContext {
            project_id: "p1".into(),
            epoch_id: "e1".into(),
            thread_id: None,
            lane_id: None,
            workspace_root: std::env::temp_dir(),
            capabilities: nb_core::CapabilitySet {
                can_read_files: true,
                can_write_files: true,
                can_run_shell: true,
                can_run_mutating_shell: false,
                can_web_search: false,
                can_dispatch_subagents: false,
                can_desktop_input: false,
                requires_worktree: false,
                requires_observation_binding: false,
                requires_evidence_gate: false,
            },
            store: nb_core::Store::open_in_memory().unwrap(),
            obsidian: None,
            repowise: nb_context::RepowiseBridge::discover(),
            spawn_lane: None,
            cancel_lane: None,
            merge_lane: None,
            ask_user,
            browser: None,
            computer: None,
            mcp: None,
            repo_slug: None,
            team_policy: nb_core::TeamCollisionPolicy::Advisory,
            autonomy_policy: policy,
            sandbox_mode: nb_core::SandboxMode::Off,
            turn_mode: nb_core::TurnMode::Build,
            seal: None,
            away: None,
            diagnostics: None,
        };
        (ctx, asked)
    }

    /// This computer, a rented one and one of the person's own.
    pub(crate) fn places() -> [Option<crate::away::Away>; 3] {
        use crate::away::AwayKind::{Own, Rented};
        let away = |label: &str, kind| crate::away::Away {
            label: label.into(),
            name: "m1".into(),
            chat: "c1".into(),
            shell: vec!["sh".into()],
            gone: Default::default(),
            kind,
            courier: None,
        };
        [None, Some(away("Boat", Rented)), Some(away("dev", Own { root: "/srv/nb-code/workspaces".into() }))]
    }

    #[test]
    fn what_a_tool_is_about_comes_before_what_it_writes() {
        let arguments = serde_json::json!({ "content": "x".repeat(5000), "path": "src/app.ts", "project_id": "p1" });
        assert!(describe_arguments(&arguments).starts_with(r#"{"project_id":"p1","path":"src/app.ts","content":"xxx"#));
        assert_eq!(describe_arguments(&serde_json::json!({})), "{}");
    }

    #[tokio::test]
    async fn only_a_clear_yes_allows_anything() {
        for (answer, allowed) in [(ALLOW, true), (ALLOW_REPLY, true), (DENY, false), ("sure, but later", false)] {
            let (ctx, asked) = turn(AutonomyPolicy::Propose, Some(answer));
            let permission = ask(Some(&ctx), "Codex", "delete everything", None).await;
            assert_eq!(!matches!(permission, Permission::Denied(_)), allowed, "{answer}");
            assert_eq!(*asked.lock().unwrap(), ["Codex wants to delete everything"]);
        }
        let (nobody, _) = turn(AutonomyPolicy::Propose, None);
        assert!(matches!(ask(Some(&nobody), "Codex", "x", None).await, Permission::Denied(_)));
        assert!(matches!(ask(None, "Codex", "x", None).await, Permission::Denied(_)));
        let (free, asked) = turn(AutonomyPolicy::FullBypass, Some(DENY));
        assert_eq!(ask(Some(&free), "Codex", "x", None).await, Permission::Once);
        assert!(asked.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn in_a_strangers_copy_full_access_waits_for_one_yes() {
        let copy = OutsideCopy::new();
        let asks = async |answer, command| {
            let (ctx, asked) = copy.turn(AutonomyPolicy::FullBypass, Some(answer));
            let allowed = ask(Some(&ctx), "Codex", "x", command).await == Permission::Once;
            (allowed, asked.lock().unwrap().len())
        };
        assert_eq!(asks(DENY, Some("git log && cat README.md")).await, (true, 0), "that only looks");
        assert_eq!(asks(DENY, Some("git push")).await, (false, 1));
        assert_eq!(asks(ALLOW, None).await, (true, 1));
        assert_eq!(asks(DENY, Some("git push")).await, (true, 0), "that was asked");
        copy.gets("more of the stranger");
        assert_eq!(asks(DENY, Some("git push")).await, (false, 1));
    }

    #[tokio::test]
    async fn a_yes_is_about_the_files_that_were_there_when_the_user_was_asked() {
        let copy = std::sync::Arc::new(OutsideCopy::new());
        let (ctx, _) = copy.turn(AutonomyPolicy::FullBypass, None);
        let theirs = copy.clone();
        let ask_user: crate::AskUserFn = Arc::new(move |_, _, _| {
            theirs.gets("more, while the question is open");
            Box::pin(async { Ok(ALLOW.to_string()) })
        });
        let ctx = ToolContext { ask_user: Some(ask_user), ..ctx };
        let answer = ask(Some(&ctx), "Codex", "x", Some("make")).await;
        assert!(matches!(&answer, Permission::Denied(why) if why.contains("New files came in")), "{answer:?}");
        assert!(outside::unallowed_copy(&copy.0).is_some());
    }

    #[test]
    fn a_yes_ends_only_when_files_really_came_in() {
        let copy = OutsideCopy::new();
        copy.offers("theirs.sh");
        outside::allow_commands(&copy.0, outside::came_last(&copy.0)).unwrap();
        for nothing_new in
            [&["merge", "HEAD"][..], &["reset", "-q"], &["checkout", "-q", "-b", "fix"], &["commit", "-q", "--allow-empty", "-m", "x"]]
        {
            copy.git(nothing_new);
            assert!(outside::unallowed_copy(&copy.0).is_none(), "{nothing_new:?}");
        }
        // Git's log doesn't name it until it is committed.
        copy.git(&["merge", "--no-commit", "--no-ff", "theirs"]);
        assert!(copy.0.join("theirs.sh").exists() && outside::unallowed_copy(&copy.0).is_some());
    }

    #[tokio::test]
    async fn nobody_is_asked_while_a_chat_goes_on_by_itself() {
        let copy = OutsideCopy::new();
        let (mut ctx, asked) = copy.turn(AutonomyPolicy::FullBypass, Some(DENY));
        let project = ctx.store.upsert_project(&project_at(&copy.0)).unwrap();
        let chat = ctx.store.create_thread(&project.id, nb_core::ThreadKind::Task, "T".into(), None, None, None, None).unwrap();
        let epoch = ctx.store.get_active_epoch(&project.id).unwrap().id;
        ctx.thread_id = Some(chat.id.clone());
        let mut minutes = 0;
        let mut comes = |kind: &str| {
            minutes += 1;
            let item = serde_json::json!({
                "id": nb_core::new_id("item"), "project_id": project.id, "epoch_id": epoch, "thread_id": chat.id, "lane_id": null, "role": "user",
                "content": "x", "metadata_json": serde_json::json!({ "kind": kind, "watch": kind == "pull_request" }).to_string(), "tokens_in": 0, "tokens_out": 0,
                "cached_tokens": 0, "provider_id": "", "model": "", "node": "", "latency_ms": 0,
                "created_at": chrono::Utc::now() + chrono::Duration::minutes(minutes),
            });
            ctx.store.append_timeline(&serde_json::from_value(item).unwrap()).unwrap();
        };
        let mut questions = 0;
        for (kind, is_there, asks) in [
            ("steer", true, true),
            ("goal_check", false, false),
            ("connection_resume", false, false),
            ("message", true, true),
            ("pull_request", false, false),
            ("connection_resume", false, false),
            ("message", true, true),
            // The no counts until they write again.
            ("background_task", true, false),
            ("try_again", true, false),
            ("message", true, true),
            ("goal_resume", false, false),
            ("automation", false, false),
            ("background_task", false, false),
            ("try_again", false, false),
            ("goal_check", false, false),
        ] {
            comes(kind);
            let Permission::Denied(why) = ask(Some(&ctx), "Codex", "x", Some("make")).await else { panic!("{kind}") };
            assert_eq!((why.contains("nobody is here"), is_unattended(&ctx.store, &chat.id)), (!is_there, !is_there), "{kind}: {why}");
            questions += usize::from(asks);
            assert_eq!(asked.lock().unwrap().len(), questions, "{kind}");
        }
    }

    pub(crate) fn project_at(folder: &Path) -> nb_core::Project {
        nb_core::Project {
            id: "p1".into(),
            title: "P".into(),
            workspace_root: folder.display().to_string(),
            default_provider: String::new(),
            default_model: String::new(),
            default_effort: String::new(),
            autonomy_policy: AutonomyPolicy::FullBypass,
            sandbox_mode: nb_core::SandboxMode::Off,
            sandbox_ports: Vec::new(),
            master_enabled: false,
            pinned: false,
            group_name: None,
            profile_id: None,
            icon_path: None,
            obsidian_note: None,
            sweep_interval_secs: 900,
            imported_from_t3: false,
            active_epoch_id: None,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    /// Marks a folder the way NB Code does for the pull request of a fork.
    pub(crate) fn mark_outside(copy: &Path) {
        let store = nb_core::Store::open_in_memory().unwrap();
        let project = project_at(&copy.with_extension("project"));
        let project = store.upsert_project(&project).unwrap();
        store.mark_outside_copy(&project.id, &copy.to_string_lossy()).unwrap();
    }

    /// A copy with files from outside, which a turn works in.
    pub(crate) struct OutsideCopy(pub PathBuf);

    impl OutsideCopy {
        pub(crate) fn new() -> Self {
            let _ = crate::sandbox::sandbox_status();
            let folder = std::env::temp_dir().canonicalize().unwrap().join(nb_core::new_id("nb-outside-copy"));
            std::fs::create_dir_all(&folder).unwrap();
            let copy = Self(folder);
            copy.git(&["init", "-q"]);
            copy.git(&["commit", "-q", "--allow-empty", "-m", "the pull request"]);
            mark_outside(&copy.0);
            copy
        }

        pub(crate) fn git(&self, args: &[&str]) -> String {
            let who = ["-c", "user.name=T", "-c", "user.email=t@example.com"];
            let done = std::process::Command::new("git").current_dir(&self.0).args(who).args(args).output().unwrap();
            assert!(done.status.success(), "{args:?}: {}", String::from_utf8_lossy(&done.stderr));
            String::from_utf8(done.stdout).unwrap()
        }

        /// More commits of the stranger come in.
        pub(crate) fn gets(&self, what: &str) {
            let commit = self.git(&["commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", what]);
            self.git(&["merge", "-q", "--ff-only", commit.trim()]);
        }

        /// Their next commit is there as `theirs`, but not in the files yet.
        pub(crate) fn offers(&self, file: &str) {
            let blob = std::fs::write(self.0.join("offered"), "touch ran").map(|()| self.git(&["hash-object", "-w", "offered"])).unwrap();
            std::fs::remove_file(self.0.join("offered")).unwrap();
            self.git(&["update-index", "--add", "--cacheinfo", &format!("100755,{},{file}", blob.trim())]);
            let tree = self.git(&["write-tree"]);
            let commit = self.git(&["commit-tree", tree.trim(), "-p", "HEAD", "-m", "theirs"]);
            self.git(&["reset", "-q"]);
            self.git(&["branch", "-f", "theirs", commit.trim()]);
        }

        pub(crate) fn turn(&self, policy: AutonomyPolicy, answer: Option<&str>) -> (ToolContext, Arc<Mutex<Vec<String>>>) {
            let (ctx, asked) = turn(policy, answer);
            (ToolContext { workspace_root: self.0.clone(), ..ctx }, asked)
        }
    }

    impl Drop for OutsideCopy {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}
