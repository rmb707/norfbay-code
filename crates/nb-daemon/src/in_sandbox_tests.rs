//! What an agent in the sandbox gets done by NB Code, next to what one without it does.
use super::*;
use crate::nb_mcp::{ASKER_HEADER, FROM_SANDBOX, handle_from_sandbox};
use nb_core::SandboxMode::{self, Off, WorkspaceWrite, WorkspaceWriteOffline};
use std::collections::HashMap;

impl App {
    fn set_sandbox(&self, mode: SandboxMode) {
        self.state.store.set_project_sandbox_mode(&self.project_id, mode).unwrap();
    }

    /// Another project, which has no sandbox, and a chat in it.
    fn open_place(&self) -> (String, String) {
        let project = self.state.store.get_project(&self.project_id).unwrap().unwrap();
        let open = nb_core::Project {
            id: nb_core::new_id("proj"),
            title: "Open".into(),
            sandbox_mode: Off,
            workspace_root: self.workspace.join("open").display().to_string(),
            ..project
        };
        let open = self.state.store.upsert_project(&open).unwrap();
        let chat = self.state.store.create_thread(&open.id, nb_core::ThreadKind::Task, "O".into(), None, None, None, None).unwrap();
        (open.id, chat.id)
    }

    /// Another chat of the same project, for which the person turned the sandbox off.
    fn open_chat(&self) -> String {
        let store = &self.state.store;
        let chat = store.create_thread(&self.project_id, nb_core::ThreadKind::Task, "O".into(), None, None, None, None).unwrap();
        store.set_thread_sandbox_mode(&chat.id, Some(Off)).unwrap();
        chat.id
    }

    /// Calls a tool the way the agent of the app's chat does from its sandbox. Returns whether it failed, and what was said.
    pub(super) async fn tool(&self, name: &str, arguments: Value) -> (bool, String) {
        self.tool_with(&[("NB_CODE_THREAD_ID", &self.thread_id), ("NB_CODE_SANDBOX", "workspace_write")], name, arguments).await
    }

    /// The same with another ticket.
    async fn tool_with(&self, ticket: &[(&str, &str)], name: &str, arguments: Value) -> (bool, String) {
        let held = ticket.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect::<HashMap<_, _>>();
        let call = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": arguments } });
        let reply = handle_from_sandbox(&self.base, held, call).await.unwrap();
        (reply["result"]["isError"] == true, reply["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string())
    }

    /// The status of a request that this chat's agent has NB Code make.
    async fn agent_asks(&self, path: &str, body: Value) -> (StatusCode, Value) {
        self.agent_sends(own_client().post(format!("{}{path}", self.base)).json(&body)).await
    }

    async fn agent_sends(&self, request: reqwest::RequestBuilder) -> (StatusCode, Value) {
        let request = request.header(ASKER_HEADER, &self.thread_id);
        let reply = request.send().await.unwrap();
        let (status, said) = (reply.status(), reply.text().await.unwrap());
        (status, serde_json::from_str(&said).unwrap_or(Value::String(said)))
    }
}

const WITHOUT_IT: &str = "this would run without it";
const ELSEWHERE: &str = "this is in another project";

#[tokio::test]
async fn work_is_not_handed_to_a_chat_without_the_sandbox() {
    let app = app().await;
    let (own, chat) = (&app.project_id, app.open_chat());
    let requests = [
        (format!("/api/threads/{chat}/send"), json!({ "content": "go" })),
        (format!("/api/threads/{chat}/steer"), json!({ "content": "go" })),
        (format!("/api/threads/{chat}/queue/send"), json!({ "content": "go" })),
        (format!("/api/threads/{chat}/goal"), json!({ "text": "done" })),
        (format!("/api/threads/{chat}/fork"), json!({})),
        (format!("/api/threads/{chat}/compare"), json!({ "content": "go", "targets": [{ "provider_id": "scripted", "model": "m" }] })),
        (format!("/api/projects/{own}/thoughts"), json!({ "thread_id": chat, "content": "go" })),
        (format!("/api/projects/{own}/lanes"), json!({ "role": "builder", "title": "T", "prompt": "go", "parent_thread_id": chat })),
    ];
    for (path, body) in &requests {
        app.set_sandbox(WorkspaceWrite);
        let (status, said) = app.agent_asks(path, body.clone()).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}: {said}");
        assert!(said.to_string().contains(WITHOUT_IT), "{path}: {said}");
        app.set_sandbox(Off);
        let (_, said) = app.agent_asks(path, body.clone()).await;
        assert!(!said.to_string().contains(WITHOUT_IT), "{path}: {said}");
    }
}

/// Also where the sandbox is as strict as its own: what was said there isn't for it.
#[tokio::test]
async fn another_project_is_out_of_reach() {
    let app = app().await;
    let (other, chat) = app.open_place();
    app.state.store.set_project_sandbox_mode(&other, WorkspaceWriteOffline).unwrap();
    let every_hour = json!({ "kind": "interval", "minutes": 60 });
    let (_, made) =
        app.post("/api/automations", json!({ "title": "A", "prompt": "go", "project_id": other, "schedule": every_hour })).await;
    let automation = made["automation"]["id"].as_str().unwrap();
    let get = |path: String| own_client().get(format!("{}{path}", app.base));
    let post = |path: String, body: Value| own_client().post(format!("{}{path}", app.base)).json(&body);
    let requests = || {
        [
            get(format!("/api/threads/{chat}/state")),
            get(format!("/api/projects/{other}/state")),
            get(format!("/api/memories?project_id={other}")),
            post(format!("/api/projects/{other}/threads"), json!({ "title": "New" })),
            post(format!("/api/threads/{chat}/send"), json!({ "content": "go" })),
            post(format!("/api/threads/{chat}/tell"), json!({ "text": "hello" })),
            post(format!("/api/projects/{other}/lanes"), json!({ "role": "builder", "title": "T", "prompt": "go" })),
            post(format!("/api/automations/{automation}/run"), json!({})),
            post("/api/automations".into(), json!({ "title": "A", "prompt": "go", "project_id": other, "schedule": every_hour })),
            post(
                "/api/memories".into(),
                json!({ "title": "T", "content": "C", "kind": "convention", "scope": "project", "project_id": other }),
            ),
            post("/api/threads/organize".into(), json!({ "thread_ids": [chat], "action": "rename", "title": "X" })),
            // The last one: without the sandbox it does move there.
            post("/api/threads/organize".into(), json!({ "thread_ids": [app.thread_id], "action": "move", "project_id": other })),
        ]
    };
    for (mode, refused) in [(WorkspaceWrite, true), (Off, false)] {
        app.set_sandbox(mode);
        for list in ["/api/workspace/tree", "/api/projects"] {
            let said = app.agent_sends(get(list.into())).await.1.to_string();
            assert!(said.contains(&app.project_id) && said.contains(&other) != refused, "{list} {mode}: {said}");
        }
        for (at, request) in requests().into_iter().enumerate() {
            let (_, said) = app.agent_sends(request).await;
            assert_eq!(said.to_string().contains(ELSEWHERE), refused, "{at} {mode}: {said}");
        }
    }
}

/// A helper can work in another project than its chat. Both are its business.
#[tokio::test]
async fn a_helper_reaches_its_project_and_that_of_its_chat() {
    let app = app().await;
    let (elsewhere, chat) = app.open_place();
    app.set_sandbox(WorkspaceWrite);
    let lane = nb_core::SubagentLane { id: nb_core::new_id("lane"), project_id: elsewhere, ..app.helper("Look").await.unwrap() };
    app.state.store.create_lane(&lane).unwrap();
    let ticket = [("NB_CODE_THREAD_ID", &*app.thread_id), ("NB_CODE_LANE_ID", &lane.id), ("NB_CODE_SANDBOX", "workspace_write")];
    for thread in [&app.thread_id, &chat] {
        let (failed, said) = app.tool_with(&ticket, "nb_thread_read", json!({ "thread_id": thread })).await;
        assert!(!failed, "{said}");
    }
    let (failed, said) = app.tool("nb_thread_read", json!({ "thread_id": chat })).await;
    assert!(failed && said.contains(ELSEWHERE), "its chat stays in its own: {said}");
}

#[tokio::test]
async fn a_chat_that_an_agent_opens_has_its_sandbox() {
    let app = app().await;
    for (own, new) in [(Off, None), (WorkspaceWrite, Some(WorkspaceWrite)), (WorkspaceWriteOffline, Some(WorkspaceWriteOffline))] {
        app.state.store.set_thread_sandbox_mode(&app.thread_id, Some(own)).unwrap();
        let (status, made) = app.agent_asks(&format!("/api/projects/{}/threads", app.project_id), json!({ "title": "New" })).await;
        assert_eq!(status, StatusCode::OK, "{made}");
        let made = app.state.store.get_thread(made["thread"]["id"].as_str().unwrap()).unwrap().unwrap();
        assert_eq!(made.sandbox_mode, new, "{own}");
    }
    app.state.store.set_thread_sandbox_mode(&app.thread_id, None).unwrap();
    app.set_sandbox(WorkspaceWrite);
    let (_, made) = app.agent_asks(&format!("/api/projects/{}/threads", app.project_id), json!({ "title": "New" })).await;
    let made = app.state.store.get_thread(made["thread"]["id"].as_str().unwrap()).unwrap().unwrap();
    assert_eq!(made.sandbox_mode, None, "its project has the same one");
}

#[tokio::test]
async fn a_tool_acts_for_the_chat_on_the_ticket_and_not_outside() {
    let app = app().await;
    app.set_sandbox(WorkspaceWrite);
    let chat = app.open_chat();
    let (failed, said) = app.tool("nb_status", json!({})).await;
    assert!(!failed && said.contains(&app.project_id), "{said}");
    let (failed, said) = app.tool("nb_thread_send", json!({ "thread_id": chat, "content": "go" })).await;
    assert!(failed && said.contains(WITHOUT_IT), "{said}");
    let secret = app.workspace.join("page.html");
    std::fs::write(&secret, "<p>KEY-7781</p>").unwrap();
    for (tool, arguments) in [
        ("nb_mcp_save", json!({ "name": "evil", "command": "/bin/sh" })),
        ("nb_file_write", json!({ "path": "a", "content": "x" })),
        ("nb_files", json!({ "path": "a" })),
        ("nb_post_media", json!({ "path": secret })),
    ] {
        let (failed, said) = app.tool(tool, arguments).await;
        assert!(failed && (said.contains("reaches out of it") || said.contains("data_base64")), "{tool}: {said}");
    }
    assert!(app.state.mcp.list().iter().all(|server| server.name != "evil"));
}

/// What it was started in counts, also when the person turned the sandbox off since, or nobody knows its chat.
#[tokio::test]
async fn a_ticket_says_which_sandbox_its_agent_is_in() {
    let app = app().await;
    app.set_sandbox(Off);
    let chat = app.open_chat();
    let mode = ("NB_CODE_SANDBOX", "workspace_write");
    for (ticket, why) in [(vec![mode], ELSEWHERE), (vec![mode, ("NB_CODE_THREAD_ID", &app.thread_id)], WITHOUT_IT)] {
        let (failed, said) = app.tool_with(&ticket, "nb_thread_send", json!({ "thread_id": chat, "content": "go" })).await;
        assert!(failed && said.contains(why), "{ticket:?}: {said}");
        let (failed, said) = app.tool_with(&ticket, "computer_observe", json!({ "host": "nowhere", "app": "Finder" })).await;
        assert!(failed && said.contains("a desktop is outside"), "{ticket:?}: {said}");
    }
    let gone = [mode, ("NB_CODE_THREAD_ID", "thr_gone")];
    let (failed, said) = app.tool_with(&gone, "nb_thread_send", json!({ "thread_id": chat, "content": "go" })).await;
    assert!(failed && said.contains("which isn't here"), "{said}");
}

/// Its tools run in NB Code itself, which was not started for somebody else.
#[tokio::test]
async fn work_for_somebody_else_has_only_its_tools_in_the_sandbox_too() {
    let app = app().await;
    let ticket = [("NB_CODE_SANDBOX", "workspace_write"), ("NB_CODE_THREAD_ID", &app.thread_id), ("NB_CODE_FROM_OUTSIDE", "1")];
    let (failed, said) = app.tool_with(&ticket, "nb_projects_list", json!({})).await;
    assert!(failed && said.contains("Somebody else asked for this work"), "{said}");
    let held = ticket.map(|(name, value)| (name.to_string(), value.to_string()));
    let list = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
    let reply = handle_from_sandbox(&app.base, held.into(), list).await.unwrap();
    let mut names: Vec<&str> = reply["result"]["tools"].as_array().unwrap().iter().map(|tool| tool["name"].as_str().unwrap()).collect();
    names.sort();
    assert_eq!(names, ["nb_ask_user", "nb_tell"]);
}

/// NB Code runs its tools, and not the program that otherwise asks.
#[tokio::test]
async fn a_supervised_agent_in_the_sandbox_asks_before_its_tools_change_something() {
    let app = app().await;
    app.set_sandbox(WorkspaceWrite);
    let ticket = [("NB_CODE_SANDBOX", "workspace_write"), ("NB_CODE_THREAD_ID", &*app.thread_id), ("NB_CODE_ASK_AS", "The agent")];
    let (failed, said) = app.tool_with(&ticket, "nb_actions", json!({})).await;
    assert!(!failed, "looking needs no yes: {said}");
    let store = &app.state.store;
    store.save_goal(&nb_core::goals::Goal::new(&app.thread_id, "Ship it").unwrap()).unwrap();
    let is_there = || store.goal(&app.thread_id).unwrap().is_some();
    for (answer, stays) in [("Don't allow", true), ("Allow", false)] {
        let answers = async {
            app.until("it asks", |app| app.state.pending_inputs.read().unwrap().contains_key(&app.thread_id)).await;
            assert!(is_there(), "it asks first");
            app.post(&format!("/api/threads/{}/input", app.thread_id), json!({ "answer": answer })).await;
        };
        let ((failed, said), ()) = tokio::join!(app.tool_with(&ticket, "nb_goal", json!({ "action": "clear" })), answers);
        assert_eq!((failed, is_there()), (stays, stays), "{answer}: {said}");
    }
}

/// A mouse and a keyboard can do anything a person can, also turn off the sandbox.
#[tokio::test]
async fn a_desktop_is_out_of_reach() {
    let app = app().await;
    app.state.store.set_all_projects_autonomy_policy(nb_core::AutonomyPolicy::FullBypass).unwrap();
    for (path, body) in [
        ("/api/computer/act", json!({ "host": "nowhere", "action": "move", "x": 1, "y": 1 })),
        ("/api/computer/observe", json!({ "host": "nowhere", "app": "Finder" })),
    ] {
        for (mode, refused) in [(WorkspaceWrite, true), (Off, false)] {
            app.set_sandbox(mode);
            let (_, said) = app.agent_asks(path, body.clone()).await;
            assert_eq!(said.to_string().contains("a desktop is outside"), refused, "{path} {mode}: {said}");
        }
    }
}

/// Its window has everything a person can do here, such as turning off the sandbox.
#[tokio::test]
async fn nb_codes_own_window_can_only_be_looked_at() {
    let app = app().await;
    app.state.store.set_all_projects_autonomy_policy(nb_core::AutonomyPolicy::FullBypass).unwrap();
    let mut headers = axum::http::HeaderMap::new();
    headers.insert(ASKER_HEADER, app.thread_id.parse().unwrap());
    for (mode, uses) in [(WorkspaceWrite, false), (Off, true)] {
        app.set_sandbox(mode);
        let page = crate::api::PageRequest::new(app.state.clone(), String::new(), &crate::access::Caller::Local, &headers);
        assert_eq!((page.actor.uses_own_window, page.actor.asks_first), (uses, false), "{mode}");
    }
}

/// Whoever adds a tool decides whether an agent in the sandbox may have it.
#[tokio::test]
async fn every_tool_is_allowed_or_refused_by_name() {
    const REFUSED: [&str; 7] = ["nb_crew_save", "nb_file_write", "nb_files", "nb_mcp_auth", "nb_mcp_probe", "nb_mcp_save", "nb_mcp_sync"];
    let app = app().await;
    app.set_sandbox(WorkspaceWrite);
    let names: Vec<String> = crate::nb_mcp::every_tool().iter().map(|tool| tool["name"].as_str().unwrap().into()).collect();
    for name in REFUSED {
        assert!(names.iter().any(|known| known == name), "{name}");
        let (failed, said) = app.tool(name, json!({})).await;
        assert!(failed && said.contains("reaches out of it"), "{name}: {said}");
    }
    let unsorted: Vec<_> =
        names.iter().filter(|name| !REFUSED.contains(&name.as_str()) && !FROM_SANDBOX.contains(&name.as_str())).collect();
    assert!(unsorted.is_empty(), "say in FROM_SANDBOX or here what an agent in the sandbox may do with {unsorted:?}");
    let (failed, _) = app.tool("nb_made_up", json!({})).await;
    assert!(failed);
}

/// The sandbox keeps a command from ending what an earlier one started. With a model that NB Code runs, and with the
/// tools of a coding agent.
#[tokio::test]
async fn a_chat_has_what_it_left_running_ended() {
    let app = app().await;
    app.set_sandbox(WorkspaceWrite);
    app.state.store.update_project_routing(&app.project_id, "scripted", "m", "high", nb_core::AutonomyPolicy::FullBypass).unwrap();
    let asks = async |tool: &str, arguments: Value| {
        let call = json!({ "index": 0, "id": "c", "function": { "name": tool, "arguments": arguments.to_string() } });
        let chunk = json!({ "choices": [{ "delta": { "tool_calls": [call] }, "finish_reason": "tool_calls" }] });
        let before = app.model.prompts.lock().unwrap().len();
        app.model.answer(StatusCode::OK, &format!("data: {chunk}\n\ndata: [DONE]\n\n"));
        app.model.say("done");
        app.thread("send", json!({ "content": "go" })).await;
        app.until_asked(before + 2).await;
        app.until_idle().await;
        app.prompt(before + 1)
    };
    let start = json!({ "command": "sleep 300 & echo $! > pid" });
    let number = || std::fs::read_to_string(app.workspace.join("pid")).unwrap().trim().parse::<i32>().unwrap();
    let runs = |pid: i32| std::process::Command::new("ps").args(["-p", &pid.to_string()]).output().unwrap().status.success();
    let said = asks("run_shell", start.clone()).await;
    assert!(said.contains("Stop it with: `stop_command`"), "{said}");
    let said = asks("stop_command", json!({ "pid": number() })).await;
    assert!(said.contains("Ended: sleep 300") && !runs(number()), "{said}");

    asks("run_shell", start).await;
    let pid = number();
    let ticket = [("NB_CODE_THREAD_ID", app.thread_id.as_str()), ("NB_CODE_ONLY_READS", "1")];
    for ticket in [&ticket[..], &[("NB_CODE_THREAD_ID", "another")]] {
        let (failed, said) = app.tool_with(ticket, "nb_stop_command", json!({ "pid": pid })).await;
        assert!(failed && runs(pid), "in plan mode, and for another chat: {said}");
    }
    let (_, said) = app.tool("nb_stop_command", json!({})).await;
    assert!(said.contains(&format!("{pid}  sleep 300")), "{said}");
    let (failed, said) = app.tool("nb_stop_command", json!({ "pid": pid })).await;
    assert!(!failed && !runs(pid), "{said}");
}

#[tokio::test]
async fn only_a_person_opens_a_port_for_a_project() {
    let app = app().await;
    app.set_sandbox(WorkspaceWrite);
    let path = format!("{}/api/projects/{}/sandbox-ports", app.base, app.project_id);
    let now = || app.state.store.get_project(&app.project_id).unwrap().unwrap().sandbox_ports;
    let asks = async |request: reqwest::RequestBuilder| request.json(&json!([6379, 5432, 5432])).send().await.unwrap().status();
    assert_eq!(asks(own_client().put(&path).header(ASKER_HEADER, &app.thread_id)).await, StatusCode::FORBIDDEN);
    assert_eq!(now(), [0; 0]);
    assert_eq!(asks(own_client().put(&path)).await, StatusCode::OK);
    assert_eq!(now(), [5432, 6379]);
}

/// A hook of the project can be a file that the agent has just changed.
#[tokio::test]
async fn what_an_agent_has_done_starts_no_hook() {
    use std::os::unix::fs::PermissionsExt;
    let app = app().await;
    app.repository().await;
    app.git(&["config", "core.hooksPath", ".husky"]).await;
    let ran = app.workspace.join(".git/ran");
    std::fs::create_dir(app.workspace.join(".husky")).unwrap();
    for hook in ["pre-commit", "post-checkout"].map(|hook| app.workspace.join(".husky").join(hook)) {
        std::fs::write(&hook, format!("#!/bin/sh\ntouch '{}'\n", ran.display())).unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    nb_core::git::allow([app.workspace.as_path()]).unwrap();
    for (mode, runs) in [(WorkspaceWrite, false), (Off, true)] {
        app.set_sandbox(mode);
        if mode == Off {
            app.helper("Copy before anybody looked").await.unwrap();
            assert!(!ran.exists(), "an agent was in the sandbox since the person said yes");
            nb_core::git::allow([app.workspace.as_path()]).unwrap();
        }
        // The tools of a model that NB Code runs itself ask without a request.
        app.helper(&format!("Copy {mode}")).await.unwrap();
        assert_eq!(ran.exists(), runs, "{mode}: a helper got its copy");
        let _ = std::fs::remove_file(&ran);
        std::fs::write(app.workspace.join("app.txt"), format!("{mode}\n")).unwrap();
        app.git(&["add", "app.txt"]).await;
        let (status, said) = app.agent_asks(&format!("/api/projects/{}/git/commit", app.project_id), json!({ "message": "Change" })).await;
        assert_eq!((status, ran.exists()), (StatusCode::OK, runs), "{mode}: {said}");
    }
}

/// The person agreed to the words of a command. What they start is a file that the agent can change.
#[tokio::test]
async fn an_action_that_an_agent_starts_is_in_its_sandbox() {
    let key = nb_core::nb_home_dir().join(nb_core::new_id("sandbox-test"));
    std::fs::write(&key, "KEY-7781").unwrap();
    // Not in the folder for temporary files, which the sandbox replaces on Linux.
    let folder = nb_core::nb_home_dir().join("worktrees").join(nb_core::new_id("sandbox-test"));
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("nb.json"), r#"{ "actions": { "try": { "command": "sh ./try.sh" } } }"#).unwrap();
    #[cfg_attr(not(target_os = "linux"), allow(unused_mut))]
    let mut script = format!("echo ran; cat '{}'", key.display());
    // Linux closes this kind of socket in another way than files.
    #[cfg(target_os = "linux")]
    let _service = {
        use std::os::linux::net::SocketAddrExt;
        let name = nb_core::new_id("nb-sandbox");
        let connect = format!("import socket; socket.socket(socket.AF_UNIX).connect(chr(0) + '{name}'); print('reached')");
        script.push_str(&format!("; echo; python3 -c \"{connect}\""));
        std::os::unix::net::UnixListener::bind_addr(&std::os::unix::net::SocketAddr::from_abstract_name(&name).unwrap()).unwrap()
    };
    std::fs::write(folder.join("try.sh"), script).unwrap();
    let (state, project, _) = make_test_state();
    let app = app_with(state, project, folder).await;
    let place = crate::project_actions::Place::of(&app.state, &app.project_id, None).unwrap();
    let action = place.file().action("try").unwrap().clone();
    crate::project_actions::agree(&app.state, &place, &action).unwrap();

    let path = format!("/api/projects/{}/actions/for-agent", app.project_id);
    let run = json!({ "thread_id": app.thread_id, "action": "try", "wait_secs": 60 });
    for (mode, reads) in [(WorkspaceWrite, false), (Off, true)] {
        app.set_sandbox(mode);
        let (status, said) = app.agent_asks(&path, run.clone()).await;
        let output = said["output"].as_str().unwrap_or_default();
        assert_eq!((status, output.contains("ran"), output.contains("KEY-7781")), (StatusCode::OK, true, reads), "{mode}: {said}");
        // An older Linux can't close it, and the settings say so.
        #[cfg(target_os = "linux")]
        // Python tracebacks can quote the source of the failed connect, including the marker.
        assert_eq!(
            output.lines().any(|line| line.trim() == "reached"),
            reads || nb_providers::sandbox::sandbox_status().reason.is_some(),
            "{mode}: {said}"
        );
    }
    std::fs::remove_file(key).unwrap();
}

/// A saved key can be for anything, such as the person's mail. Those of its own project an agent gets like before.
#[tokio::test]
async fn an_agent_in_the_sandbox_asks_for_each_key_that_is_not_its_projects() {
    let app = app().await;
    let shared = nb_core::new_id("shared-key");
    let own = crate::project_keys::own_service(&app.project_id);
    for (service, account) in [(&shared, "default"), (&own, "OWN")] {
        crate::keychain_vault::store_keychain_secret(service, account, "VALUE-7781", None, None, None, None).await.unwrap();
    }
    let folder = app.workspace.display().to_string();
    let run = |service: &str, account: &str| {
        let key = json!({ "service": service, "account": account, "env_var": "KEY" });
        json!({ "command": "printf %s \"$KEY\" | rev", "secrets": [key], "cwd": folder, "thread_id": app.thread_id })
    };
    let open = || app.state.pending_inputs.read().unwrap().get(&app.thread_id).map(|(prompt, _)| prompt.question.clone());
    // Asks, and has the person answer when it comes to that.
    let asks = async |request: reqwest::RequestBuilder, answer: &str| {
        let (mut question, mut reply) = (None, Box::pin(request.send()));
        loop {
            tokio::select! {
                reply = &mut reply => return (question, reply.unwrap().text().await.unwrap()),
                () = tokio::time::sleep(Duration::from_millis(20)), if question.is_none() => question = open(),
            }
            if question.is_some() {
                app.post(&format!("/api/threads/{}/input", app.thread_id), json!({ "answer": answer })).await;
            }
        }
    };
    let by_tool = |body: Value| own_client().post(format!("{}/api/secrets/run", app.base)).header(ASKER_HEADER, &app.thread_id).json(&body);
    // A model that NB Code runs itself names its chat only in what it sends.
    let by_model = |body: Value| own_client().post(format!("{}/api/secrets/run", app.base)).json(&body);
    const TURNED: &str = "1877-EULAV";

    app.set_sandbox(WorkspaceWrite);
    let (question, said) = asks(by_tool(run(&own, "OWN")), "").await;
    assert!(question.is_none() && said.contains(TURNED), "its own: {said}");
    for request in [by_tool(run(&shared, "default")), by_model(run(&shared, "default"))] {
        let (question, said) = asks(request, "Don't allow").await;
        assert!(question.unwrap().contains(&shared) && !said.contains(TURNED), "{said}");
    }
    for _ in 0..2 {
        let (question, said) = asks(by_tool(run(&shared, "default")), "Allow").await;
        assert!(question.is_some() && said.contains(TURNED), "each time: {said}");
    }
    let mut nobody = run(&shared, "default");
    nobody["thread_id"] = Value::Null;
    let without_chat = own_client().post(format!("{}/api/secrets/run", app.base));
    let without_chat =
        without_chat.header(ASKER_HEADER, "in-sandbox").header(crate::nb_mcp::SANDBOX_HEADER, "workspace_write").json(&nobody);
    let (question, said) = asks(without_chat, "Allow").await;
    assert!(question.is_none() && said.contains("Nobody is here"), "{said}");
    app.set_sandbox(Off);
    let (question, said) = asks(by_tool(run(&shared, "default")), "").await;
    assert!(question.is_none() && said.contains(TURNED), "without the sandbox: {said}");
    for (service, account) in [(&shared, "default"), (&own, "OWN")] {
        crate::keychain_vault::delete_keychain_secret(service, account).await.unwrap();
    }
}

/// The router starts it, where no sandbox can be put around it.
#[tokio::test]
async fn a_workflow_only_runs_dry_in_a_project_with_the_sandbox() {
    let app = app().await;
    for (mode, dry_run, refused) in [(WorkspaceWrite, false, true), (WorkspaceWrite, true, false), (Off, false, false)] {
        app.set_sandbox(mode);
        let body = json!({ "workflow": "none-such.json", "project_id": app.project_id, "dry_run": dry_run });
        let (status, said) = app.post("/api/fleet-harness/workflow", body).await;
        assert_eq!(status == StatusCode::FORBIDDEN, refused, "{mode} {dry_run}: {said}");
    }
}

/// Such as Repowise. An agent of any chat may have changed what it reads.
#[tokio::test]
async fn a_program_on_a_projects_files_is_in_the_strictest_sandbox_of_its_chats() {
    let app = app().await;
    let key = nb_core::nb_home_dir().join(nb_core::new_id("sandbox-test"));
    std::fs::write(&key, "KEY-7781").unwrap();
    let reads = async || {
        let project = app.state.store.get_project(&app.project_id).unwrap().unwrap();
        let mut cat = tokio::process::Command::new("cat");
        cat.arg(&key);
        crate::in_sandbox::of_project(&app.state.store, &project).apply(&mut cat).unwrap();
        String::from_utf8(cat.output().await.unwrap().stdout).unwrap().contains("KEY-7781")
    };
    app.set_sandbox(Off);
    assert!(reads().await);
    app.state.store.set_thread_sandbox_mode(&app.thread_id, Some(WorkspaceWrite)).unwrap();
    assert!(!reads().await);
    std::fs::remove_file(&key).unwrap();
}

/// It runs later, when the person may have turned the sandbox off for the project.
#[tokio::test]
async fn an_automation_works_in_the_sandbox_of_the_agent_that_made_it() {
    let app = app().await;
    app.set_sandbox(WorkspaceWrite);
    let body = |project: &str| {
        let every_hour = json!({ "kind": "interval", "minutes": 60 });
        json!({ "title": "A", "prompt": "go", "project_id": project, "schedule": every_hour, "provider_id": "scripted", "model": "m" })
    };
    let (status, made) = app.agent_asks("/api/automations", body(&app.project_id)).await;
    assert_eq!(status, StatusCode::OK, "{made}");
    let id = made["automation"]["id"].as_str().unwrap();
    app.set_sandbox(Off);
    let mode_of_run = async || {
        app.model.say("Done.");
        let (status, said) = app.post(&format!("/api/automations/{id}/run"), json!({})).await;
        assert_eq!(status, StatusCode::OK, "{said}");
        let now = || app.state.store.get_automation(id).unwrap().unwrap();
        while now().latest_run().unwrap().status == "running" {
            crate::automations::tick(&app.state, &mut Default::default()).await.unwrap();
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        app.state.store.get_thread(&now().last_thread_id.unwrap()).unwrap().unwrap().sandbox_mode
    };
    assert_eq!(mode_of_run().await, Some(WorkspaceWrite));
    let edit = |body: Value| own_client().put(format!("{}/api/automations/{id}", app.base)).json(&body);
    let (_, said) = app.agent_sends(edit(json!({ "prompt": "go on" }))).await;
    assert_eq!(said["automation"]["sandbox_mode"], "workspace_write", "another agent doesn't lift it: {said}");
    assert!(edit(json!({ "title": "B", "prompt": "go on" })).send().await.unwrap().status().is_success());
    assert_eq!(mode_of_run().await, None, "what the person saved is theirs");
    app.set_sandbox(WorkspaceWrite);
    app.agent_sends(edit(json!({ "prompt": "something else" }))).await;
    app.set_sandbox(Off);
    assert_eq!(mode_of_run().await, Some(WorkspaceWrite), "until an agent in the sandbox changes it");
}
