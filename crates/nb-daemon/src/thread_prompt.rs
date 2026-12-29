//! What an agent in a chat is told about where it works and which tools it has. Agents come with different tools:
//! NB Code's own loop has its built-in ones, the others get NB Code's over MCP under other names, or not at all.
//! Naming one an agent doesn't have costs it a failed call, so every hint is tied to the tool it is about.

use crate::nb_mcp_toolsets::Choice;
use crate::orchestrator::AppState;
use crate::project_actions::Place;
use nb_core::{AgentRole, CapabilitySet, Project, ProviderDriverKind, ProviderInstanceConfig, Thread, inside, playbooks};
use nb_providers::away::{Away, AwayKind};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const SPAWN: [&str; 2] = ["spawn_subagent", "nb_spawn_subagent"];

/// The tools of NB Code that an agent can really call, by name.
#[derive(Default)]
pub struct Tools(BTreeSet<String>);

impl Tools {
    pub fn of(state: &AppState, provider: &ProviderInstanceConfig, capabilities: &CapabilitySet, away: Option<&Away>) -> Self {
        let over_mcp = match provider.driver {
            ProviderDriverKind::OpenAiCompat | ProviderDriverKind::AnthropicApi => {
                return Self(nb_providers::builtin_tool_defs(capabilities, away).into_iter().map(|tool| tool.name).collect());
            }
            ProviderDriverKind::CursorCli => {
                let in_its_settings = state.mcp.list().iter().any(|server| {
                    server.enabled && server.name.eq_ignore_ascii_case("nb-code") && server.sources.iter().any(|app| app == "cursor")
                });
                cursor_has_them(capabilities, nb_providers::own_tools::are_there(), in_its_settings)
            }
            _ => nb_providers::own_tools::are_there(),
        };
        if over_mcp { Self::over_mcp() } else { Self(BTreeSet::new()) }
    }

    fn over_mcp() -> Self {
        let listed = crate::nb_mcp::listed_tools(false, &Choice::of_started_agent()).unwrap_or_default();
        Self(listed.iter().filter_map(|tool| tool["name"].as_str()).map(String::from).collect())
    }

    /// The first of these names that the agent has, ready to be put in a sentence.
    fn any(&self, names: &[&str]) -> Option<String> {
        names.iter().find(|name| self.0.contains(**name)).map(|name| format!("`{name}`"))
    }

    fn all(&self, names: &[&str]) -> bool {
        names.iter().all(|name| self.0.contains(*name))
    }

    /// Puts the names this agent knows in a text written for NB Code's own loop, and says which it lacks.
    pub fn translate(&self, text: &str) -> String {
        let mut missing = BTreeSet::new();
        let every = CapabilitySet {
            can_read_files: true,
            can_write_files: true,
            can_run_shell: true,
            can_run_mutating_shell: true,
            can_web_search: true,
            can_dispatch_subagents: true,
            can_desktop_input: true,
            requires_worktree: false,
            requires_observation_binding: false,
            requires_evidence_gate: false,
        };
        let mut text = text.to_string();
        for tool in nb_providers::builtin_tool_defs(&every, None) {
            let native = format!("`{}`", tool.name);
            if self.0.contains(&tool.name) || !text.contains(&native) {
                continue;
            }
            if let Some(known) = self.any(&[&format!("nb_{}", tool.name)]) {
                text = text.replace(&native, &known);
            } else {
                missing.insert(native);
            }
        }
        if !missing.is_empty() {
            let missing: Vec<String> = missing.into_iter().collect();
            text.push_str(&format!("\nYou don't have {} here. Do that part another way, or say what is left.", missing.join(", ")));
        }
        text
    }
}

/// Cursor gets NB Code's tools where it may change something. To plan or answer it only has the servers in its own settings,
/// because it would have to approve all of them at once.
fn cursor_has_them(capabilities: &CapabilitySet, are_there: bool, in_its_settings: bool) -> bool {
    in_its_settings || (are_there && capabilities.can_write_files)
}

/// What the agent of a chat about one task is told first: its job, where it works, what the project is like and whom it can
/// call. The master chat has its own page, see `build_master_pack`.
pub async fn about_task(state: &AppState, project: &Project, thread: &Thread, root: &str, tools: &Tools) -> String {
    let mut text = format!("{}\n{}", playbooks::THREAD, about_place(project, thread, root, tools));
    if nb_core::git::is_off(Path::new(root)).await {
        // Without the reason itself: that can have names in it which the project chose.
        text.push_str(
            "\nIt isn't clear which repository Git would use in this folder. So NB Code keeps Git from working here, and you may see errors about `/dev/null`. Don't work around it. When the task needs Git, say so: the user finds the reason under Changes.",
        );
    }
    if project.id != nb_core::organize::NO_PROJECT {
        let place = Place { project: project.clone(), root: PathBuf::from(root), thread_id: Some(thread.id.clone()) };
        text.push_str(&format!("\n\n{}", crate::project_brief::of(state, &place).await));
        text.push_str(&about_agents(state, &project.id, tools));
    }
    text.push_str(&crate::leading::about_leader(state, thread));
    text
}

/// The named agents, for an agent that can call them.
pub fn about_agents(state: &AppState, project_id: &str, tools: &Tools) -> String {
    let merge = tools.any(&["merge_subagent", "nb_merge_subagent"]);
    tools.any(&SPAWN).and_then(|spawn| crate::crew::roster(state, project_id, &spawn, merge.as_deref())).unwrap_or_default()
}

/// Where a chat works, and how. A chat is a conversation: it gets no contract and owes no report, unlike a subagent.
fn about_place(project: &Project, thread: &Thread, root: &str, tools: &Tools) -> String {
    let mut text = if project.id == nb_core::organize::NO_PROJECT {
        format!("This conversation belongs to no project. `{root}` is a folder of its own for files you make here.")
    } else {
        // Without the thread's title: that can be the title of an issue, which anybody can write.
        format!("You are working in project `{}`, in the folder `{root}`{}.", project.title, git_note(thread, Path::new(root)))
    };
    if tools.all(&["workspace_symbols", "find_references"]) {
        text.push_str("\nFind where something is defined with `workspace_symbols` and what uses it with `find_references`.");
    }
    if let Some(symbols) = tools.any(&["read_symbols"]) {
        text.push_str(&format!("\nFind code with {symbols} before you read parts of a file with `read_file`."));
    }
    if tools.all(&["anchor_edit", "edit_and_verify"]) {
        text.push_str(
            " Edit with `anchor_edit`, using the exact `LINE:HASH` anchors you read, or with `edit_and_verify`, which takes the change back when the check fails.",
        );
    }
    text.push_str("\nAnswer questions directly. When you change code, check it with the project's own build or tests.");
    text
}

/// For a question on the side, while the chat goes on.
pub fn of_side_question(state: &AppState, folder: &str) -> String {
    let job = state.profile_for(AgentRole::Scout).system_preamble;
    format!(
        "{job}\nThe person asks you something on the side, while another agent works in this chat. Be quick: answer from what you know of the chat, and look up only what the answer needs. You work in `{folder}`."
    )
}

pub(crate) fn git_note(thread: &Thread, root: &Path) -> String {
    let Some(entry) = root.ancestors().map(|folder| folder.join(".git")).find(|entry| inside::exists(entry)) else {
        return ", which is not in a Git repository".into();
    };
    match &thread.branch {
        // Git marks a worktree with a file where a repository has a folder.
        Some(branch) if thread.worktree_path.is_some() && inside::is_file(&entry) => {
            format!(", a Git worktree of this chat's own on branch `{branch}`")
        }
        _ => String::new(),
    }
}

/// For a message that asks to go on until something is reached.
pub fn about_goals(tools: &Tools) -> String {
    let mut text = String::from(
        "\n\n## Working towards a goal\n- Write down what has to be true at the end, as things someone could check, and work until each of them is.",
    );
    if let Some(spawn) = tools.any(&SPAWN) {
        text.push_str(&format!("\n- Give bounded parts, such as a build, a search or a check, to helpers with {spawn}."));
    }
    text.push_str(
        "\n- After each part, check it with a real build, a test or a look at the result. A part that isn't checked isn't done. When a check fails, read the exact error and go on until it passes.\
         \n- When the same thing fails three times, change the approach, not the details.\
         \n- Stop only when everything on your list is true, or when only the person can decide how it goes on. Then say what exactly is in the way.",
    );
    text
}

/// For a chat about another computer.
pub fn about_host(host: &str, tools: &Tools) -> String {
    let mut text = format!(
        "\n\n## This thread is about the PC `{host}`\n- You run on the Mac. Reach the PC with `ssh {host} \"<command>\"`; its shell is PowerShell, so join commands with `;`, not `&&`."
    );
    if tools.all(&["computer_observe", "computer_act"]) {
        text.push_str(&format!("\n- See and control its screen with `computer_observe` and `computer_act` (`host=\"{host}\"`)."));
    }
    text.push_str("\n- Your file tools work on Mac paths. Read and edit the PC's files over SSH.");
    text
}

/// For a chat whose agent works somewhere else than on this computer.
pub fn about_environment(away: &nb_providers::away::Away, state: &AppState, project: &Project, root: &str) -> String {
    match &away.kind {
        AwayKind::Rented => about_boat(state, project, root),
        AwayKind::Container { .. } => format!(
            "\n\n## You work in a container\nYour commands run in a Docker container, not on the user's computer. `{root}` is the chat's own copy of the project, the same in there and on their computer, so what you change and commit is theirs.\n\
             - Keys, `.env` files that Git ignores and the user's other folders are not here unless the project put them there.\n\
             - A server has to listen on `0.0.0.0` to be reached from the user's computer, and only the ports the project forwards are.\n\
             - Commit on this branch as usual. Pushing and pull requests happen on the user's computer.\n\
             - NB Code's other tools don't reach into the container."
        ),
        AwayKind::Own { .. } => {
            let there = away.path_there(Path::new(root));
            format!(
                "\n\n## You work on `{}`\nThis is a computer of the user's that NB Code reaches over SSH, not the one they sit at. `{there}` there and `{root}` on theirs are kept the same: what you change and commit is there after your reply.\n\
                 - Paths of theirs in a message are found below `{}` there.\n\
                 - Files that Git ignores don't travel. Install dependencies here yourself.\n\
                 - Commit on this branch as usual. Pushing and pull requests happen on the user's computer.\n\
                 - It is their computer: leave what is outside this folder alone, and stop what you started once you are done with it.\n\
                 - NB Code's other tools don't reach this computer.",
                away.label,
                away.path_there(Path::new("")),
            )
        }
    }
}

/// For a chat whose agent works on a rented machine.
pub fn about_boat(state: &AppState, project: &Project, root: &str) -> String {
    let machine = state.away.machines.of(&project.id).unwrap_or_default();
    let cores = machine.cores.map(|cores| format!(" with {cores} cores")).unwrap_or_default();
    let setup = crate::project_file::read(Path::new(root), Path::new(&project.workspace_root));
    let setup = setup.automatic(crate::project_file::SETUP).map(|setup| format!(" This project sets itself up with `{}`.", setup.command));
    format!(
        "\n\n## You work on a rented machine\nThis is a Linux machine{cores}, not the user's computer. NB Code keeps `{root}` the same on both: what you change and commit is there after your reply, and what the user changed is here before the next one.\n\
         - Files that Git ignores don't travel. Install dependencies here yourself.{}\n\
         - Of another Git repository inside this folder only the files travel, not its history. When a tool makes one for a new project, delete its `.git`.\n\
         - Keys, `.env` files and the user's other folders are not here. If you need one, say which, and don't look for it.\n\
         - Commit on this branch as usual. Pushing and pull requests happen on the user's computer.\n\
         - Your reply lasts until everything you left running in the background has ended, so stop a server once you are done with it.\n\
         - You have `sudo`. The machine is thrown away once nobody uses it, so everything the user should keep belongs in this folder. NB Code's other tools don't reach this machine.",
        setup.unwrap_or_default()
    )
}

/// How an answer can be more than text.
const VISUALS: &str = r#"

## Show it
People take in a picture faster than a paragraph. When your answer has something to see, give the result in one line, then the visual. After it comes only what can't be seen in it: never list its numbers or steps again as text. The chat draws these fenced blocks:
- Numbers to compare, a change over time, progress: ```chart with one JSON object, such as `{"type":"bar","title":"Build time by crate","unit":"s","labels":["core","daemon"],"values":[41,212]}`. `type` is `bar` to compare, `column`, `line` or `area` for time, `share` for parts of a whole, `stats` for up to six key figures (`"items":[{"label":"Tests passed","value":610,"was":540}]`) or `meter` for progress (`"items":[{"label":"Files moved","value":34,"of":50}]`). Several lines or bars: `"series":[{"name":"Before","values":[…]},{"name":"After","values":[…]}]`. Also possible: `"goal":{"name":"Limit","value":60}`, `"highlight":"daemon"`, `"stacked":true`, `"good":"down"` in an item where less is better, and `"note"` for where the numbers come from. Values are plain numbers.
- Steps, states, parts that depend on each other, a plan: ```mermaid.
- A layout, a before and after, something to try out: ```html-preview or ```svg. Make it work like the real thing, so the person can click through it. Several ideas for one design go into one preview, with a numbered button for each, a line on what makes it different, and the one you would choose first. Take the colors from `var(--fg)`, `var(--fg-muted)`, `var(--surface-elevated)`, `var(--border)`, `var(--accent)` and `var(--chart-1)` to `var(--chart-8)`, then it fits the person's theme. Keep scripts, data and images inside: files from the network are blocked until the person allows them.
- Something you built or changed that can be seen: a screenshot of it.

Mostly one is enough. Draw only numbers you measured or read, never invented ones. A short answer, a question or a plain fact needs no visual."#;

/// For an agent that goes on with its own conversation and so doesn't read `VISUALS` again.
const VISUALS_AGAIN: &str = "[NB Code: this chat draws ```chart (JSON: type bar, column, line, area, share, stats or meter; title, unit, labels, values or series, goal, items with label, value, was, of), ```mermaid, ```svg and ```html-preview blocks. When your answer has numbers to compare, steps, a layout or something you built, show it that way or with a screenshot, and don't list the same numbers or steps again as text. Only real numbers. A short answer needs none.]";
/// So many replies with nothing to see, and the agent hears of it again.
const REPLIES_WITHOUT: usize = 10;

/// Replies without a visual, for each chat, since its agent last heard how to make one.
#[derive(Default)]
pub struct Visuals(std::sync::Mutex<std::collections::HashMap<String, usize>>);

impl Visuals {
    /// What to add to the instructions of an agent that reads them now, and to the message for one that goes on.
    pub fn told(&self, on: bool, thread_id: &str, goes_on: bool, last_reply: Option<&str>) -> (&'static str, Option<&'static str>) {
        if !on {
            return ("", None);
        }
        let mut known = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let without = match known.get(thread_id) {
            _ if !goes_on => 0,
            _ if last_reply.is_some_and(has_visual) => 0,
            Some(without) if without + 1 < REPLIES_WITHOUT => without + 1,
            _ => {
                known.insert(thread_id.into(), 0);
                return (VISUALS, Some(VISUALS_AGAIN));
            }
        };
        known.insert(thread_id.into(), without);
        (VISUALS, None)
    }
}

fn has_visual(reply: &str) -> bool {
    reply.contains("![")
        || reply
            .lines()
            .filter_map(|line| line.trim_start().strip_prefix("```"))
            .any(|block| ["chart", "mermaid", "svg", "html-preview"].contains(&block.trim_start_matches('`').trim()))
}

/// What the app can show, and what its tools are for.
pub fn about_app(tools: &Tools) -> String {
    let mut lines = Vec::new();
    if let Some(post) = tools.any(&["post_media", "nb_post_media"]) {
        let picture =
            tools.any(&["computer_observe"]).map(|look| format!(" A picture from {look} comes with it already.")).unwrap_or_default();
        lines.push(format!(
            "To show the user a picture, chart, video or 3D model (self-contained GLB/glTF, OBJ or STL), check the file with {post} and paste the `markdown` it returns into your final reply.{picture}"
        ));
    } else {
        lines.push("To show the user a picture or video, put `![Caption](/absolute/path/to/file.png)` into your final reply.".into());
    }
    if tools.any(&["computer_open"]).is_some() {
        lines.push("To show a browser you opened here, leave it open and put its live_markdown link on a line by itself. Only this chat can show it.".into());
    }
    lines.push("Link files and lines with `[file.ts](file:///abs/path/file.ts#L10-L20)`, so the user can open them here.".into());
    lines.push("Say little between your steps. The app shows them next to your answer.".into());
    if let Some(ask) = tools.any(&["ask_user", "nb_ask_user"]) {
        lines.push(format!("When you need a decision from the user to go on, ask with {ask}. They can answer without ending your turn."));
    }
    lines.push(
        "A reply that only says how things stand ends with “Nothing needed from you.”, so that it calls nobody. What you do need stands \
         last, as a question."
            .into(),
    );
    let secret = match (tools.any(&["nb_request_secret"]), tools.any(&["nb_secret_run"])) {
        (Some(request), Some(run)) => format!(" Ask for it with {request}, which keeps it in the keychain, and use it with {run}."),
        (Some(request), None) => format!(" Ask for it with {request}, which keeps it in the keychain."),
        (None, _) => String::new(),
    };
    lines.push(format!("Never ask the user to paste a password, key or token into the chat.{secret}"));
    if tools.all(&["nb_mcp_list", "nb_mcp_save", "nb_mcp_probe", "nb_mcp_auth"]) {
        lines.push("When an MCP server is missing or signed out, set it up yourself with `nb_mcp_list`, `nb_mcp_save`, `nb_mcp_probe` and `nb_mcp_auth` instead of asking the user to edit files.".into());
    }
    if tools.all(&["computer_open", "computer_sign_in"]) {
        lines.push("Before asking for sign-in, reuse the authorized tab and profile for this account. If `computer_open` shows no saved sign-in, check for an existing session in the permitted browser first. Apple Passwords and Google Password Manager can fill the site in their own browser. Never read or copy passwords or cookies. Use `computer_sign_in` for NB Code sign-ins, then verify the destination. Never request a password in chat or repeat a pending prompt.".into());
    }
    if let Some(spawn) = tools.any(&SPAWN) {
        let wait =
            tools.any(&["wait_subagents", "nb_wait_subagents"]).map(|wait| format!(" {wait} waits for all of them.")).unwrap_or_default();
        lines.push(format!("Work that can go on side by side can go to helpers with {spawn}. Say which command has to pass, and NB Code checks the work before you get it.{wait} The chat shows how they are doing."));
        if tools.all(&["nb_models_list", "nb_usage"]) {
            let read =
                tools.any(&["nb_read_subagent"]).map(|read| format!(" Read all of a helper's answer with {read}.")).unwrap_or_default();
            lines.push(format!("You choose who helps you. Look at what each provider has left with `nb_models_list` and `nb_usage`, then give {spawn} a provider and model that fit the part, also for an agent with a name: a strong one for what is hard, a light one for what is clear, and none that is used up.{read}"));
        }
    }
    if tools.all(&["nb_swarm_read", "nb_swarm_claim", "nb_swarm_note", "nb_swarm_review"]) {
        lines.push("Other agents work in this project too, and they share a board. Search it with `nb_swarm_read` (`query`) before you research something, reserve files with `nb_swarm_claim` before you change them, save facts others need with `nb_swarm_note`, and check another agent's finding with `nb_swarm_review` before you build on it.".into());
    }
    format!("\n\n## NB Code\n- {}", lines.join("\n- "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::orchestrator::tests::make_test_state;
    use nb_core::{AgentRole, ThreadKind};

    /// Every word in backticks that looks like the name of a tool.
    fn named(text: &str) -> BTreeSet<String> {
        let is_tool = |word: &&str| word.contains('_') && word.chars().all(|c| c.is_ascii_lowercase() || c == '_');
        text.split('`').skip(1).step_by(2).filter(is_tool).map(String::from).collect()
    }

    fn native() -> Tools {
        let (state, _, _) = make_test_state();
        let mut capabilities = state.profile_for(AgentRole::Builder).capabilities.clone();
        capabilities.can_dispatch_subagents = true;
        Tools::of(&state, &state.find_provider("fleet-local").unwrap(), &capabilities, None)
    }

    async fn chat_prompt(tools: &Tools, root: &Path, change: impl FnOnce(&mut Thread)) -> String {
        let (state, project, _) = make_test_state();
        let bugs = serde_json::from_value(serde_json::json!({ "id": "crew_bugs", "name": "bugs", "does": "Finds bugs" })).unwrap();
        state.store.save_crew_member(&bugs).unwrap();
        let mut thread = state.store.create_thread(&project.id, ThreadKind::Task, "Hello".into(), None, None, None, None).unwrap();
        change(&mut thread);
        let task = about_task(&state, &project, &thread, root.to_str().unwrap(), tools).await;
        [task, about_goals(tools), about_host("pc", tools), about_app(tools)].concat()
    }

    #[test]
    fn agents_hear_how_to_show_things_again_when_they_stop_doing_it() {
        let visuals = Visuals::default();
        let heard = |goes_on, reply| visuals.told(true, "chat", goes_on, reply).1.is_some();
        assert!(heard(true, Some("From before the update.")), "its instructions didn't say it");
        assert!(!heard(true, Some("Text")));
        assert!(!heard(false, None), "a new conversation reads it in the instructions");
        for (at, reply) in [Some("Text"); 9].into_iter().chain([Some("Here:\n\n```chart\n{}\n```")]).chain([Some("Text"); 9]).enumerate() {
            assert!(!heard(true, reply), "{at}");
        }
        assert!(heard(true, Some("Text")));
        assert!(!heard(true, Some("Text")));
        assert_eq!(visuals.told(false, "other", true, None), ("", None), "switched off");
        assert!(visuals.told(true, "other", true, None).1.is_some(), "each chat for itself");
        for (reply, seen) in [
            ("![Shot](/a.png)", true),
            ("  ````html-preview\n<p>", true),
            ("```mermaid \ngraph", true),
            ("```charts.py\nx", false),
            ("`chart`", false),
        ] {
            assert_eq!(has_visual(reply), seen, "{reply}");
        }
    }

    #[tokio::test]
    async fn a_chat_outside_git_gets_no_contract_and_only_tools_it_has() {
        let root = nb_core::files::Temporary::at(std::env::temp_dir().join(nb_core::new_id("nb-chat")));
        std::fs::create_dir_all(&*root).unwrap();
        let over_mcp = Tools::over_mcp();
        for (tools, some) in [(&over_mcp, true), (&native(), true), (&Tools(BTreeSet::new()), false)] {
            let prompt = chat_prompt(tools, &root, |thread| {
                // Left over from a worktree that is gone.
                thread.branch = Some("nb/old".into());
                thread.worktree_path = Some("/gone".into());
            })
            .await;
            for wrong in ["Builder", "subagent in an", "worktree", "contract", "receipt", "Changed Files"] {
                assert!(!prompt.contains(wrong), "{wrong}: {prompt}");
            }
            assert!(prompt.contains("not in a Git repository"), "{prompt}");
            let named = named(&prompt);
            assert_eq!(!named.is_empty(), some, "{named:?}");
            assert!(prompt.starts_with(playbooks::THREAD) && prompt.contains("[The project "), "{prompt}");
            assert_eq!(prompt.contains("- bugs: Finds bugs"), some, "{prompt}");
            assert!(named.iter().all(|tool| tools.0.contains(tool)), "{named:?}");
        }
        let prompt = chat_prompt(&over_mcp, &root, |_| {}).await;
        for native in ["read_symbols", "anchor_edit", "edit_and_verify", "`spawn_subagent`", "`post_media`", "`ask_user`"] {
            assert!(!prompt.contains(native), "{native}: {prompt}");
        }
        for listed in ["`nb_spawn_subagent`", "`nb_post_media`", "`nb_ask_user`", "`computer_observe`", "`nb_secret_run`."] {
            assert!(prompt.contains(listed), "{listed}: {prompt}");
        }
        assert!(chat_prompt(&native(), &root, |_| {}).await.contains("`anchor_edit`"));
    }

    #[tokio::test]
    async fn an_agent_hears_why_git_does_not_work() {
        let root = nb_core::files::Temporary::at(std::env::temp_dir().join(nb_core::new_id("nb-chat")));
        std::fs::create_dir_all(&*root).unwrap();
        assert!(!chat_prompt(&native(), &root, |_| {}).await.contains("which repository"));
        std::fs::create_dir_all(root.join(".git/hooks")).unwrap();
        assert!(chat_prompt(&native(), &root, |_| {}).await.contains("It isn't clear which repository Git would use"));
    }

    #[test]
    fn every_agent_that_has_helpers_hears_how_to_choose_them() {
        for (tools, spawn) in [(Tools::over_mcp(), "`nb_spawn_subagent`"), (native(), "`spawn_subagent`")] {
            let told = about_app(&tools);
            assert!(told.contains(&format!("give {spawn} a provider and model")), "{told}");
            assert!(told.contains("`nb_models_list`") && told.contains("`nb_usage`"), "{told}");
        }
        assert!(!about_app(&Tools::default()).contains("You choose who helps you"));
    }

    #[test]
    fn cursor_hears_of_the_tools_it_gets() {
        let (state, _, _) = make_test_state();
        let mut capabilities = state.profile_for(AgentRole::Builder).capabilities.clone();
        assert!(cursor_has_them(&capabilities, true, false), "without a server in its own settings");
        assert!(!cursor_has_them(&capabilities, false, false), "the program with the tools is not there");
        capabilities.can_write_files = false;
        assert!(!cursor_has_them(&capabilities, true, false), "it is started without them to plan or answer");
        assert!(cursor_has_them(&capabilities, true, true));
        let told = about_app(&Tools::over_mcp());
        assert!(["`nb_spawn_subagent`", "`nb_wait_subagents`", "`nb_models_list`"].iter().all(|tool| told.contains(tool)), "{told}");
    }

    #[tokio::test]
    async fn a_worktree_is_only_named_where_there_is_one() {
        let root = nb_core::files::Temporary::at(std::env::temp_dir().join(nb_core::new_id("nb-chat")));
        std::fs::create_dir_all(root.join("project/.git")).unwrap();
        std::fs::create_dir_all(root.join("copy")).unwrap();
        std::fs::write(root.join("copy/.git"), "gitdir: ../project/.git/worktrees/copy").unwrap();
        let on_branch = |thread: &mut Thread| {
            thread.branch = Some("nb/fix".into());
            thread.worktree_path = Some("copy".into());
        };
        assert!(chat_prompt(&native(), &root.join("copy"), on_branch).await.contains("worktree of this chat's own on branch `nb/fix`"));
        for change in [on_branch as fn(&mut Thread), |_| {}] {
            let prompt = chat_prompt(&native(), &root.join("project"), change).await;
            assert!(!prompt.contains("worktree") && !prompt.contains("not in a Git"), "{prompt}");
        }
    }

    #[test]
    fn a_text_for_the_built_in_tools_gets_the_names_an_agent_has() {
        let text = "Ask with `ask_user`, look with `computer_observe`, edit with `anchor_edit`.";
        assert_eq!(native().translate("Edit with `anchor_edit`."), "Edit with `anchor_edit`.");
        let told = Tools::over_mcp().translate(text);
        assert!(told.starts_with("Ask with `nb_ask_user`, look with `computer_observe`"), "{told}");
        assert!(told.ends_with("You don't have `anchor_edit` here. Do that part another way, or say what is left."), "{told}");
    }
}
