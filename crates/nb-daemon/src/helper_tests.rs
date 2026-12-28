//! Helpers on subscriptions that have room or not, with a stand-in for Claude Code that is a shell script.
use super::tests::{make_mock_provider, make_test_state};
use super::*;

/// Speaks like Claude Code. The `m` of a provider named `out-…` has nothing left. Each run leaves a file.
const CLAUDE: &str = r#"#!/bin/bash
case "$*" in --version) echo 2.1.0; exit;; "auth status") exit;; esac
cd "$(dirname "$0")"; mktemp run.XXXXXX > /dev/null
echo '{"type":"system","subtype":"init","session_id":"s1"}'
read -r line; echo "$line" >> prompts; echo '{"type":"user","isReplay":true}'
if [ -e out ]; then echo '{"type":"assistant","message":{"content":[{"type":"text","text":"I looked at half."}]},"parent_tool_use_id":null}'; echo '{"type":"result","is_error":true,"result":"Claude usage limit reached. Your limit will reset '"$(cat out)"'"}'; exit 1; fi
echo '{"type":"assistant","message":{"content":[{"type":"text","text":"All done here."}]},"parent_tool_use_id":null}'
echo '{"type":"result","is_error":false}'"#;

/// Folders of agents, and the project they work in.
struct Hubs(PathBuf);

impl Drop for Hubs {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Hubs {
    fn new(state: &AppState, project: Project, ids: &[&str]) -> (Self, Project, nb_core::Thread) {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(new_id("nb-hubs"));
        let hubs = ids.iter().map(|id| {
            let folder = root.join(id);
            std::fs::create_dir_all(&folder).unwrap();
            if id.starts_with("out-") {
                std::fs::write(folder.join("out"), "in 3 hours").unwrap();
            }
            let program = folder.join("claude");
            std::fs::write(&program, CLAUDE).unwrap();
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
            ProviderInstanceConfig {
                driver: nb_core::ProviderDriverKind::ClaudeCli,
                binary_path: Some(program.display().to_string()),
                ..make_mock_provider(id, "m", Some("http://127.0.0.1:9"), true)
            }
        });
        let mut all: Vec<_> = hubs.collect();
        all.push(make_mock_provider("fleet-local", "local-coder", None, true));
        *state.providers.write().unwrap() = all;
        let work = root.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let project = Project { id: new_id("proj"), title: "Hubs".into(), workspace_root: work.display().to_string(), ..project };
        let project = state.store.upsert_project(&project).unwrap();
        let threads = state.store.list_threads(&project.id, false).unwrap();
        let master = threads.into_iter().find(|t| t.kind == nb_core::ThreadKind::Master).unwrap();
        (Self(root), project, master)
    }

    fn runs(&self, id: &str) -> usize {
        let all = std::fs::read_dir(self.0.join(id)).unwrap().flatten();
        all.filter(|file| file.file_name().to_string_lossy().starts_with("run.")).count()
    }
}

async fn helper_on(state: &Arc<AppState>, project: &Project, thread: &str, provider: &str) -> anyhow::Result<SubagentLane> {
    let (title, prompt) = (format!("Look {}", new_id("t")), "Look".to_string());
    let thread = Some(thread.to_string());
    spawn_subagent_lane(
        state.clone(),
        &project.id,
        thread,
        None,
        AgentRole::Scout,
        title,
        prompt,
        Some(provider.into()),
        None,
        None,
        vec![],
    )
    .await
}

async fn until(what: &str, done: impl Fn() -> bool) {
    for _ in 0..1000 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("never happened: {what}");
}

async fn ended(state: &Arc<AppState>, lane: &SubagentLane) -> SubagentLane {
    let now = || state.store.get_lane(&lane.id).unwrap().unwrap();
    until("the helper ends", || now().status != "running" && !state.running_lanes.read().unwrap().contains_key(&lane.id)).await;
    now()
}

fn wakes(state: &AppState, thread_id: &str) -> Vec<TimelineItem> {
    let all = state.store.list_thread_timeline(thread_id, 100).unwrap();
    all.into_iter().filter(|item| item.role == "user" && item.metadata_json.contains(HELPERS_ENDED)).collect()
}

#[tokio::test]
async fn a_provider_that_is_not_there_is_refused_and_auto_takes_a_subscription() {
    let (state, project, _) = make_test_state();
    let (_hubs, project, master) = Hubs::new(&state, project, &["one-hub"]);
    state.providers.write().unwrap().push(make_mock_provider("off-hub", "m", None, false));
    for (asked, why) in [("nonexistent-provider", "no provider `nonexistent-provider`"), ("off-hub", "is switched off")] {
        let error = helper_on(&state, &project, &master.id, asked).await.unwrap_err().to_string();
        assert!(error.contains(why) && error.contains("(`one-hub`)"), "{error}");
    }
    assert!(state.store.list_lanes(&project.id).unwrap().is_empty(), "nothing ran on the cluster instead");
    let lane = helper_on(&state, &project, &master.id, "auto").await.unwrap();
    assert_eq!((lane.provider_id.as_str(), lane.model.as_str()), ("one-hub", "m"));
    let error = send_lane_message(state.clone(), &project.id, &lane.id, "Go on".into(), Some("gone".into()), None, None).await;
    assert!(error.unwrap_err().to_string().contains("no provider `gone`"));
    cancel_subagent_lane_cascade(&state, &lane.id).unwrap();
}

#[tokio::test]
async fn auto_needs_no_model_for_a_new_thread_a_helper_or_a_named_agent() {
    let (state, project, _) = make_test_state();
    let (_hubs, project, master) = Hubs::new(&state, project, &["one-hub"]);
    let taken = (Some("one-hub".to_string()), Some("m".to_string()));
    for model in [None, Some(String::new()), Some(AUTO.into())] {
        let asked = (Some(AUTO.to_string()), model, None);
        let (provider, model, effort) = crate::api::route_of_new_thread(&state, &project.id, Some(&master.id), asked).await.unwrap();
        assert_eq!(((provider, model), effort), (taken.clone(), Some(master.effort.clone())));
    }
    let refused = crate::api::route_of_new_thread(&state, &project.id, None, (Some(AUTO.into()), Some("gone".into()), None)).await;
    assert!(refused.unwrap_err().contains("for the model `gone`"));

    // It is set up for the cluster, and this once it goes to a subscription.
    let member = serde_json::json!({ "id": "crew_auto", "name": "looker", "provider_id": "fleet-local", "model": "local-coder" });
    state.store.save_crew_member(&serde_json::from_value(member).unwrap()).unwrap();
    for (title, model) in [("No model", None), ("An empty one", Some(String::new()))] {
        let route = crate::crew::Route { provider_id: Some(AUTO.into()), model: model.clone(), effort: None };
        let by = crate::access::ByAgent(true);
        let named = crate::crew::hand_over(&state, Some(&master.id), None, "looker", title.into(), "Look".into(), vec![], route, by);
        let named = named.await.unwrap();
        let (thread, prompt) = (Some(master.id.clone()), "Look".to_string());
        let plain = spawn_subagent_lane(
            state.clone(),
            &project.id,
            thread,
            None,
            AgentRole::Scout,
            format!("{title}, plain"),
            prompt,
            Some(AUTO.into()),
            model,
            None,
            vec![],
        );
        for lane in [named, plain.await.unwrap()] {
            assert_eq!((Some(lane.provider_id), Some(lane.model)), taken, "{}", lane.title);
            cancel_subagent_lane_cascade(&state, &lane.id).unwrap();
        }
    }
}

/// As when enough time has passed.
async fn later(state: &Arc<AppState>) {
    crate::retries::tick(state, Utc::now() + chrono::TimeDelta::days(40)).await;
}

/// What the person chose for when a subscription is used up. The tests share their settings, so one at a time does this.
struct WhenUsedUp(#[allow(dead_code)] tokio::sync::MutexGuard<'static, ()>);

impl WhenUsedUp {
    async fn goes_on(goes_on: bool) -> Self {
        static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let turn = TURN.lock().await;
        Self::save(goes_on);
        Self(turn)
    }

    fn save(goes_on: bool) {
        let mut settings = nb_core::edit_user_settings();
        settings.harness.failover_on_quota_limit = goes_on;
        nb_core::save_user_settings(&settings).unwrap();
    }
}

impl Drop for WhenUsedUp {
    fn drop(&mut self) {
        Self::save(false);
    }
}

#[tokio::test]
async fn auto_waits_for_its_subscription_unless_the_person_wants_another_one() {
    assert!(!nb_core::HarnessConfig::default().failover_on_quota_limit, "nobody is moved without having asked for it");
    let _choice = WhenUsedUp::goes_on(false).await;
    let (state, project, _) = make_test_state();
    let (hubs, project, master) = Hubs::new(&state, project, &["out-hub", "ready-hub"]);
    let lane = helper_on(&state, &project, &master.id, AUTO).await.unwrap();
    for refusals in 1..=2 {
        until("it was refused", || state.store.retry(&lane.id).unwrap().is_some_and(|it| it.why.refused == refusals && it.at.is_some()))
            .await;
        let waits = ended(&state, &lane).await;
        assert_eq!((waits.status.as_str(), waits.provider_id.as_str(), waits.model.as_str()), ("queued", "out-hub", "m"));
        assert_eq!((hubs.runs("out-hub"), hubs.runs("ready-hub")), (refusals as usize, 0));
        if refusals == 1 {
            later(&state).await;
        }
    }
    let own = state.store.list_timeline(&project.id, None, Some(&lane.id), 20).unwrap();
    assert!(!own.iter().any(|item| item.metadata_json.contains("rerouted")), "{own:?}");

    std::fs::remove_file(hubs.0.join("out-hub/out")).unwrap();
    later(&state).await;
    until("it is done", || state.store.get_lane(&lane.id).unwrap().unwrap().status == "completed").await;
    assert_eq!((hubs.runs("out-hub"), hubs.runs("ready-hub")), (3, 0));
}

#[tokio::test]
async fn a_new_thread_leaves_the_used_up_subscription_of_its_leader_only_when_the_person_wants_that() {
    let (state, project, _) = make_test_state();
    let (_hubs, project, master) = Hubs::new(&state, project, &["a-ready-hub", "used-up-hub"]);
    state.store.update_thread(&master.id, None, None, Some("used-up-hub"), Some("m"), None, None).unwrap();
    let limits = |left_percent: f64| {
        let resets_at_utc = Some((Utc::now() + chrono::TimeDelta::hours(3)).to_rfc3339());
        let window = nb_providers::QuotaWindowSummary { left_percent, resets_at_utc, ..Default::default() };
        let pool = nb_providers::PoolQuota { pool: "used-up-hub".into(), windows: vec![window], ..Default::default() };
        nb_providers::ClusterAndSubStatus { pools: vec![pool], ..Default::default() }
    };
    let taken = async |provider: Option<&str>, left: f64| {
        let asked = (provider.map(String::from), None, None);
        let route = crate::api::route_by_limits(&state, &project.id, Some(&master.id), asked, std::future::ready(limits(left))).await;
        let (provider, model, _) = route.unwrap();
        (provider.unwrap(), model.unwrap())
    };
    let on = |provider: &str| (provider.to_string(), "m".to_string());
    {
        let _choice = WhenUsedUp::goes_on(false).await;
        assert_eq!(taken(None, 0.0).await, on("used-up-hub"), "it waits there like its leader");
        assert_eq!(taken(Some(AUTO), 0.0).await, on("a-ready-hub"), "asked for by name");
    }
    let _choice = WhenUsedUp::goes_on(true).await;
    assert_eq!(taken(None, 0.0).await, on("a-ready-hub"));
    assert_eq!(taken(None, 50.0).await, on("used-up-hub"), "there is something left");
}

#[tokio::test]
async fn auto_never_takes_a_model_that_the_person_switched_off() {
    let _choice = WhenUsedUp::goes_on(true).await;
    let (state, project, _) = make_test_state();
    let (hubs, project, master) = Hubs::new(&state, project, &["a-shut-hub", "out-hub"]);
    let all = nb_providers::candidate_models_for(&state.find_provider("a-shut-hub").unwrap());
    let switch_off = |models: &[String]| {
        let mut settings = nb_core::edit_user_settings();
        let off = &mut settings.model_governance.disabled_models;
        off.retain(|model| !model.starts_with("a-shut-hub::"));
        off.extend(models.iter().map(|model| format!("a-shut-hub::{model}")));
        nb_core::save_user_settings(&settings).unwrap();
    };
    // It comes first while a model of it is on.
    for (off, takes) in [(&all[..0], &all[0]), (&all[..1], &all[1])] {
        switch_off(off);
        let lane = helper_on(&state, &project, &master.id, AUTO).await.unwrap();
        assert_eq!((lane.provider_id.as_str(), &lane.model), ("a-shut-hub", takes));
        ended(&state, &lane).await;
    }
    // With none, it is taken neither at the start nor when another one refuses.
    switch_off(&all);
    let lane = helper_on(&state, &project, &master.id, AUTO).await.unwrap();
    let waits = ended(&state, &lane).await;
    switch_off(&[]);
    assert_eq!((lane.provider_id.as_str(), waits.provider_id.as_str(), waits.status.as_str()), ("out-hub", "out-hub", "queued"));
    assert_eq!((hubs.runs("a-shut-hub"), hubs.runs("out-hub")), (2, 1));
}

#[tokio::test]
async fn another_subscription_goes_on_when_auto_took_one_that_is_used_up() {
    let _choice = WhenUsedUp::goes_on(true).await;
    let (state, project, _) = make_test_state();
    let (hubs, project, master) = Hubs::new(&state, project, &["out-hub", "ready-hub"]);
    let lane = helper_on(&state, &project, &master.id, AUTO).await.unwrap();
    assert_eq!(lane.provider_id, "out-hub");
    let done = ended(&state, &lane).await;
    assert_eq!(done.status, "completed", "{:?}", done.receipt);
    assert_eq!((hubs.runs("out-hub"), hubs.runs("ready-hub")), (1, 1));
    assert!(state.store.retry(&lane.id).unwrap().is_none(), "nothing had to wait");
    let receipt = done.receipt.unwrap();
    assert!(receipt.checks.iter().any(|check| check.contains("out-hub -> ready-hub/m")), "{:?}", receipt.checks);
    assert_eq!(done.provider_id, "ready-hub", "its next message goes there too");
    let own = state.store.list_timeline(&project.id, None, Some(&lane.id), 20).unwrap();
    let moved = own.iter().find(|item| item.metadata_json.contains("rerouted")).expect("the conversation shows it");
    assert!(moved.content.contains("I looked at half.") && moved.content.contains("has no room"), "{}", moved.content);
    let told = std::fs::read_to_string(hubs.0.join("ready-hub/prompts")).unwrap();
    assert!(told.contains("Another agent began this task") && told.contains("I looked at half."), "{told}");
}

#[tokio::test]
async fn auto_never_gives_the_files_of_a_stranger_to_another_agent() {
    let _choice = WhenUsedUp::goes_on(true).await;
    let (state, project, _) = make_test_state();
    let (hubs, project, master) = Hubs::new(&state, project, &["a-hub", "out-hub"]);
    let theirs = hubs.0.join("theirs");
    std::fs::create_dir_all(&theirs).unwrap();
    state.store.set_thread_worktree(&master.id, theirs.to_str(), None, None).unwrap();
    let chat_on = |id: &str| state.store.update_thread(&master.id, None, None, Some(id), Some("m"), None, None).unwrap();
    let new_thread = async || {
        let asked = (Some(AUTO.to_string()), None, None);
        crate::api::route_of_new_thread(&state, &project.id, Some(&master.id), asked).await.unwrap().0.unwrap()
    };
    chat_on("out-hub");
    let lane = helper_on(&state, &project, &master.id, AUTO).await.unwrap();
    assert_eq!((lane.provider_id.as_str(), new_thread().await.as_str()), ("a-hub", "a-hub"), "the person's own files");
    ended(&state, &lane).await;

    state.store.mark_outside_copy(&project.id, theirs.to_str().unwrap()).unwrap();
    assert_eq!(new_thread().await, "out-hub");
    for provider in [AUTO, "frontier-orchestrator"] {
        let lane = helper_on(&state, &project, &master.id, provider).await.unwrap();
        // Another subscription may go on elsewhere, and "Try harder" takes another one there.
        for escalates in [false, true] {
            if escalates {
                retry_subagent_lane(state.clone(), &project.id, &lane.id, true).await.unwrap();
            }
            let waits = ended(&state, &lane).await;
            assert_eq!((waits.status.as_str(), waits.provider_id.as_str()), ("queued", "out-hub"), "{provider} {escalates}");
        }
        send_lane_message(state.clone(), &project.id, &lane.id, "Go on".into(), Some(AUTO.into()), None, None).await.unwrap();
        assert_eq!(ended(&state, &lane).await.provider_id, "out-hub");
    }
    assert_eq!(hubs.runs("a-hub"), 1, "only for the person's own files");

    // Where NB Code chooses for the chat too, there is nobody that the person chose.
    chat_on("frontier-orchestrator");
    for provider in [AUTO, "frontier-orchestrator"] {
        let refused = helper_on(&state, &project, &master.id, provider).await.unwrap_err().to_string();
        assert!(refused.contains("Name a provider"), "{refused}");
    }
    let named = helper_on(&state, &project, &master.id, "a-hub").await.unwrap();
    assert_eq!(ended(&state, &named).await.provider_id, "a-hub", "a yes for this one");
}

#[tokio::test]
async fn auto_never_gives_what_a_stranger_asked_for_to_another_agent() {
    let _choice = WhenUsedUp::goes_on(true).await;
    let (state, project, _) = make_test_state();
    let (hubs, project, master) = Hubs::new(&state, project, &["a-hub", "out-hub"]);
    state.store.update_thread(&master.id, None, None, Some("out-hub"), Some("m"), None, None).unwrap();
    // The copy is of the person's own files, so only who asked counts.
    let copy = hubs.0.join("copy");
    std::fs::create_dir_all(&copy).unwrap();
    state.store.set_thread_worktree(&master.id, copy.to_str(), None, None).unwrap();
    state.store.mark_from_outside(&master.id).unwrap();
    let asked = (Some(AUTO.to_string()), None, None);
    let route = crate::api::route_of_new_thread(&state, &project.id, Some(&master.id), asked).await.unwrap();
    assert_eq!(route.0.as_deref(), Some("out-hub"));
    let lane = helper_on(&state, &project, &master.id, AUTO).await.unwrap();
    assert_eq!(ended(&state, &lane).await.provider_id, "out-hub");
    retry_subagent_lane(state.clone(), &project.id, &lane.id, true).await.unwrap();
    assert_eq!(ended(&state, &lane).await.provider_id, "out-hub", "\"Try harder\" stays there too");
    assert_eq!(hubs.runs("a-hub"), 0);
}

#[tokio::test]
async fn with_auto_it_waits_only_when_all_are_used_up_and_for_the_first_with_room() {
    let _choice = WhenUsedUp::goes_on(true).await;
    let (state, project, _) = make_test_state();
    let all = ["out-1-hub", "out-2-hub", "out-3-hub", "out-4-hub", "out-5-hub"];
    let (hubs, project, master) = Hubs::new(&state, project, &all);
    for (id, resets) in all.iter().zip(["in 9 hours", "in 8 hours", "in 2 hours", "in 7 hours", "in 3 days"]) {
        std::fs::write(hubs.0.join(id).join("out"), resets).unwrap();
    }
    let lane = helper_on(&state, &project, &master.id, AUTO).await.unwrap();
    let waits = ended(&state, &lane).await;
    assert_eq!((waits.status.as_str(), waits.provider_id.as_str(), waits.model.as_str()), ("queued", "out-3-hub", "m"));
    assert_eq!(all.map(|id| hubs.runs(id)), [1; 5], "each was asked once");
    let wait = state.store.retry(&lane.id).unwrap().unwrap().at.unwrap() - Utc::now();
    assert!((115..130).contains(&wait.num_minutes()), "{wait}");
    let own = state.store.list_timeline(&project.id, None, Some(&lane.id), 20).unwrap();
    let last = &own.last().unwrap().content;
    assert!(last.contains("Tried before: out-1-hub: ") && last.contains("out-5-hub: "), "{last}");

    // Another one can have room by then, and it still may go there.
    std::fs::remove_file(hubs.0.join("out-5-hub/out")).unwrap();
    later(&state).await;
    until("it is done", || state.store.get_lane(&lane.id).unwrap().unwrap().status == "completed").await;
    assert_eq!((hubs.runs("out-3-hub"), hubs.runs("out-5-hub")), (2, 2));
}

#[tokio::test]
async fn whoever_sees_that_a_helper_waits_finds_what_it_said() {
    let (mut state, project, _) = make_test_state();
    let folder = std::env::temp_dir().join(new_id("nb-waits"));
    std::fs::create_dir(&folder).unwrap();
    Arc::get_mut(&mut state).unwrap().store = nb_core::Store::open(&folder.join("nb.sqlite")).unwrap();
    let (_hubs, project, master) = Hubs::new(&state, project, &["out-hub"]);
    // Notes how many replies are there in the moment the helper begins to wait.
    let db = rusqlite::Connection::open(folder.join("nb.sqlite")).unwrap();
    db.execute_batch(
        "CREATE TABLE seen (replies INTEGER);
         CREATE TRIGGER waits AFTER UPDATE OF status ON subagent_lanes WHEN NEW.status = 'queued' AND OLD.status = 'running'
         BEGIN INSERT INTO seen SELECT COUNT(*) FROM timeline_items WHERE lane_id = NEW.id AND content LIKE '%I looked at half.%'; END",
    )
    .unwrap();
    let lane = helper_on(&state, &project, &master.id, "out-hub").await.unwrap();
    assert_eq!(ended(&state, &lane).await.status, "queued");
    let seen: Vec<i64> = db.prepare("SELECT replies FROM seen").unwrap().query_map([], |row| row.get(0)).unwrap().flatten().collect();
    assert_eq!(seen, [1]);
    let _ = std::fs::remove_dir_all(&folder);
}

#[tokio::test]
async fn what_was_named_is_waited_for_and_never_changed() {
    let _choice = WhenUsedUp::goes_on(true).await;
    let (state, project, _) = make_test_state();
    let (hubs, project, master) = Hubs::new(&state, project, &["out-hub", "ready-hub", "own-hub"]);
    state.store.update_thread(&master.id, None, None, Some("own-hub"), Some("m"), None, None).unwrap();
    let route = |id: &str| {
        let lane = state.store.get_lane(id).unwrap().unwrap();
        (lane.status, lane.provider_id, lane.model)
    };
    let on_it = |status: &str| (status.to_string(), "out-hub".to_string(), "m".to_string());

    let lane = helper_on(&state, &project, &master.id, "out-hub").await.unwrap();
    ended(&state, &lane).await;
    assert_eq!(route(&lane.id), on_it("queued"));
    let at = state.store.retry(&lane.id).unwrap().unwrap().at.unwrap();
    assert!(at > Utc::now(), "{at}");
    // Refused again, it waits again.
    later(&state).await;
    until("it was refused again", || state.store.retry(&lane.id).unwrap().is_some_and(|it| it.why.refused == 2 && it.at.is_some())).await;
    ended(&state, &lane).await;
    assert_eq!(route(&lane.id), on_it("queued"));
    tokio::time::sleep(ENDED_TOGETHER * 6).await;
    assert!(wakes(&state, &master.id).is_empty(), "nobody hears that it failed");
    let said = state.store.list_thread_timeline(&master.id, 20).unwrap();
    assert!(!said.iter().any(|item| item.role == "receipt"), "{said:?}");
    assert!(crate::leading::others_work_for(&state, &master.id), "its chat isn't done either");

    std::fs::remove_file(hubs.0.join("out-hub/out")).unwrap();
    later(&state).await;
    until("it is done", || route(&lane.id) == on_it("completed")).await;
    assert_eq!((hubs.runs("out-hub"), hubs.runs("ready-hub")), (3, 0));
    until("now its chat hears of it", || wakes(&state, &master.id).len() == 1).await;
}

#[tokio::test]
async fn a_named_agent_changes_its_provider_only_where_it_was_left_open() {
    let _choice = WhenUsedUp::goes_on(true).await;
    let (state, project, _) = make_test_state();
    let (hubs, _, master) = Hubs::new(&state, project, &["out-hub", "ready-hub"]);
    state.store.update_thread(&master.id, None, None, Some("out-hub"), Some("m"), None, None).unwrap();
    let auto = || Some(AUTO.to_string());
    // Without a model of its own it has the one the person chose for the chat.
    for (name, own_model, asked, status) in
        [("chosen", Some("m"), None, "queued"), ("usual", None, None, "queued"), ("open", Some("m"), auto(), "completed")]
    {
        let member = serde_json::json!({
            "id": format!("crew_{name}"), "name": name, "provider_id": own_model.map(|_| "out-hub"), "model": own_model,
        });
        state.store.save_crew_member(&serde_json::from_value(member).unwrap()).unwrap();
        let route = crate::crew::Route { provider_id: asked, ..Default::default() };
        let by = crate::access::ByAgent(false);
        let lane = crate::crew::hand_over(&state, Some(&master.id), None, name, name.into(), "Look".into(), vec![], route, by).await;
        assert_eq!(ended(&state, &lane.unwrap()).await.status, status, "{name}");
    }
    assert_eq!((hubs.runs("out-hub"), hubs.runs("ready-hub")), (3, 1));
}

#[tokio::test]
async fn a_message_that_names_a_provider_settles_it_and_auto_opens_it_again() {
    let (state, project, _) = make_test_state();
    let (hubs, project, master) = Hubs::new(&state, project, &["one-hub", "out-hub"]);
    let lane = helper_on(&state, &project, &master.id, AUTO).await.unwrap();
    ended(&state, &lane).await;
    let is_auto = || state.store.lane_is_auto_routed(&lane.id).unwrap();
    let send = |provider: Option<&str>| {
        send_lane_message(state.clone(), &project.id, &lane.id, "Go on".into(), provider.map(String::from), None, None)
    };
    send(None).await.unwrap();
    assert!(is_auto(), "nothing was named");
    ended(&state, &lane).await;
    send(Some("out-hub")).await.unwrap();
    assert!(!is_auto());
    assert_eq!(ended(&state, &lane).await.status, "queued");
    assert_eq!((hubs.runs("one-hub"), hubs.runs("out-hub")), (2, 1));
    send(Some(AUTO)).await.unwrap();
    assert!(is_auto() && state.store.retry(&lane.id).unwrap().is_none(), "it no longer waits");
    assert_eq!(ended(&state, &lane).await.status, "completed");
}

#[tokio::test]
async fn an_agent_at_work_reads_it_at_its_next_step_or_after_its_reply() {
    let (state, project, _) = make_test_state();
    let (hubs, project, master) = Hubs::new(&state, project, &["one-hub"]);
    state.store.update_thread(&master.id, None, None, Some("one-hub"), Some("m"), None, None).unwrap();
    let lane = helper_on(&state, &project, &master.id, "one-hub").await.unwrap();
    // The run has begun before the helper ends, and this agent can't hear anything meanwhile.
    let run = state.begin_run(&master.id, "one-hub", "m").unwrap();
    ended(&state, &lane).await;
    tokio::time::sleep(ENDED_TOGETHER * 6).await;
    assert!(wakes(&state, &master.id).is_empty(), "nothing cuts into its reply");

    let inbox = nb_providers::new_steering_inbox();
    let steering = ActiveRunSteering {
        inbox: inbox.clone(),
        supports_live_inject: true,
        hands_back: false,
        original_prompt: String::new(),
        persisted_provider_id: "one-hub".into(),
        persisted_model: "m".into(),
        effort: "high".into(),
        max_output_tokens: None,
    };
    let work = tokio::spawn(std::future::pending::<()>());
    assert!(state.open_run(&master.id, run, steering, work.abort_handle()));
    until("it is handed over", || wakes(&state, &master.id).len() == 1).await;
    assert!(inbox.lock().unwrap().added().any(|added| added.text.contains(&lane.id)));

    // Without that, it goes on when its reply is done.
    send_lane_message(state.clone(), &project.id, &lane.id, "Once more".into(), None, None, None).await.unwrap();
    state.active_run_steering.write().unwrap().clear();
    ended(&state, &lane).await;
    tokio::time::sleep(ENDED_TOGETHER * 6).await;
    assert_eq!((wakes(&state, &master.id).len(), hubs.runs("one-hub")), (1, 2));
    state.active_runs.write().unwrap().remove(&master.id);
    until("the agent goes on", || wakes(&state, &master.id).len() == 2 && hubs.runs("one-hub") == 3).await;
}

#[tokio::test]
async fn the_agent_of_a_chat_goes_on_once_when_its_helper_ends() {
    let (state, project, _) = make_test_state();
    let (hubs, project, master) = Hubs::new(&state, project, &["one-hub"]);
    state.store.update_thread(&master.id, None, None, Some("one-hub"), Some("m"), None, None).unwrap();
    let lane = helper_on(&state, &project, &master.id, "one-hub").await.unwrap();
    let done = ended(&state, &lane).await;
    until("the agent replies", || hubs.runs("one-hub") == 2 && !state.is_busy(&master.id)).await;
    helper_ended(&state, &done, "completed");
    helper_ended(&state, &done, "completed");
    tokio::time::sleep(ENDED_TOGETHER * 6).await;
    assert_eq!(wakes(&state, &master.id).len(), 1);
    assert!(!ON_THEIR_WAY.lock().unwrap().contains_key(&master.id));
    let told = std::fs::read_to_string(hubs.0.join("one-hub/prompts")).unwrap();
    assert!(told.contains("Helpers that you started have ended") && told.contains(&lane.id) && told.contains("All done here."), "{told}");

    // What comes of a new task is told again.
    send_lane_message(state.clone(), &project.id, &lane.id, "Once more".into(), None, None, None).await.unwrap();
    until("it hears of that too", || wakes(&state, &master.id).len() == 2 && !state.is_busy(&master.id)).await;
}

/// A helper that has ended, as the store has it.
fn ended_helper(state: &AppState, master: &nb_core::Thread, epoch_id: &str, by_agent: bool) -> SubagentLane {
    let lane = SubagentLane {
        id: new_id("lane"),
        project_id: master.project_id.clone(),
        parent_epoch_id: epoch_id.into(),
        parent_thread_id: Some(master.id.clone()),
        parent_lane_id: None,
        depth: 0,
        crew_id: None,
        by_agent,
        start_commit: None,
        start_tree: None,
        agent_role: AgentRole::Scout,
        title: "Look".into(),
        prompt: "Look".into(),
        provider_id: "one-hub".into(),
        model: "m".into(),
        effort: "high".into(),
        worktree_path: None,
        branch: None,
        status: "completed".into(),
        activity_detail: None,
        gates: vec![],
        receipt: None,
        created_at: Utc::now(),
        updated_at: Utc::now(),
    };
    state.store.create_lane(&lane).unwrap();
    lane
}

/// Each end counts, also one that comes while NB Code looks at those before it.
#[tokio::test]
async fn no_end_of_many_helpers_is_lost() {
    let (state, project, _) = make_test_state();
    let (_hubs, project, master) = Hubs::new(&state, project, &["one-hub"]);
    let epoch = state.store.get_active_epoch(&project.id).unwrap();
    // It is at work and can't hear anything before its reply is done, so all of them wait.
    state.begin_run(&master.id, "one-hub", "m").unwrap();
    let lanes: Vec<_> = (0..300).map(|_| ended_helper(&state, &master, &epoch.id, true)).collect();
    let (app, all) = (state.clone(), lanes.len());
    tokio::task::spawn_blocking(move || {
        for lane in &lanes {
            helper_ended(&app, lane, "completed");
            std::thread::sleep(Duration::from_millis(1));
        }
    })
    .await
    .unwrap();
    let waiting = ON_THEIR_WAY.lock().unwrap().get(&master.id).map_or(0, Vec::len);
    assert_eq!(waiting, all);
}

#[tokio::test]
async fn nobody_is_woken_who_waits_was_stopped_or_did_not_ask() {
    let (state, project, _) = make_test_state();
    let (_hubs, project, master) = Hubs::new(&state, project, &["one-hub"]);
    state.store.update_thread(&master.id, None, None, Some("one-hub"), Some("m"), None, None).unwrap();
    let epoch = state.store.get_active_epoch(&project.id).unwrap();
    let lane = |by_agent: bool| ended_helper(&state, &master, &epoch.id, by_agent);
    // The person's own helper.
    helper_ended(&state, &lane(false), "completed");
    // One that asks for permission isn't done.
    helper_ended(&state, &lane(true), "awaiting_approval");
    // One the agent waits for, with the tool that will tell it.
    let run = state.begin_run(&master.id, "one-hub", "m").unwrap();
    let call = StreamEvent::ToolCall { id: "c1".into(), name: "mcp__nb-code__nb_wait_subagents".into(), arguments: "{}".into() };
    state.record_active_event_for_run(&master.id, run, &call);
    helper_ended(&state, &lane(true), "completed");
    state.active_runs.write().unwrap().remove(&master.id);
    tokio::time::sleep(ENDED_TOGETHER * 6).await;
    assert!(wakes(&state, &master.id).is_empty());

    // Where the person stopped the agent, it hears of it with their next message.
    let stopped = TimelineItem {
        role: "assistant".into(),
        thread_id: Some(master.id.clone()),
        lane_id: None,
        metadata_json: r#"{"stopped_by_user":true}"#.into(),
        ..lane_prompt(&lane(false), epoch.id.clone(), "Half".into())
    };
    state.store.append_timeline(&stopped).unwrap();
    helper_ended(&state, &lane(true), "completed");
    until("it is kept for later", || state.to_tell.lock().unwrap().contains_key(&master.id)).await;
    assert!(wakes(&state, &master.id).is_empty());
}

#[tokio::test]
async fn a_helper_keeps_the_model_a_message_gave_it_and_leaves_one_that_is_off() {
    let (state, project, _) = make_test_state();
    let (_hubs, project, master) = Hubs::new(&state, project, &["one-hub", "two-hub"]);
    let lane = helper_on(&state, &project, &master.id, "one-hub").await.unwrap();
    let (provider, model, effort) = (Some("two-hub".into()), Some("m2".into()), Some("low".into()));
    send_lane_message(state.clone(), &project.id, &lane.id, "Go on".into(), provider, model, effort).await.unwrap();
    let saved = state.store.get_lane(&lane.id).unwrap().unwrap();
    assert_eq!((saved.provider_id.as_str(), saved.model.as_str(), saved.effort.as_str()), ("two-hub", "m2", "low"));
    cancel_subagent_lane_cascade(&state, &lane.id).unwrap();

    let provider = state.find_provider("two-hub").unwrap();
    let gov = nb_core::ModelGovernanceConfig { disabled_models: vec!["two-hub::m2".into()], ..Default::default() };
    assert_eq!(switched_on_model(&gov, &provider, "m2".into(), false).unwrap(), "m");
    assert!(switched_on_model(&gov, &provider, "m2".into(), true).unwrap_err().to_string().contains("switched off"));
}
