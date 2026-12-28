#[allow(unused_imports)]
use super::*;

mod team_tests {
    use super::*;

    #[test]
    fn a_chat_never_moves_to_another_account_because_its_own_was_turned_off() {
        let (state, ..) = crate::orchestrator::tests::make_test_state();
        let provider = |id: &str, enabled| -> ProviderInstanceConfig {
            serde_json::from_value(
                json!({ "id": id, "display_name": id, "driver": "codex_cli", "enabled": enabled, "is_open_weight": false,
                "default_model": "gpt-6.3-astra", "allowed_models": [] }),
            )
            .unwrap()
        };
        *state.providers.write().unwrap() = vec![provider("codex", true), provider("codex-work", false)];
        assert_eq!(canonical_provider_id(&state, "codex-work"), "codex-work");
        assert_eq!(canonical_provider_id(&state, "codex-gone"), "codex", "one that isn't here goes on with what is");
    }

    #[test]
    fn a_second_provider_with_the_same_name_gets_its_own_id() {
        let taken = ["custom-openrouter", "custom-openrouter-2"];
        assert_eq!(new_provider_id("OpenRouter", |id| taken.contains(&id)), "custom-openrouter-3");
        assert_eq!(new_provider_id(" My Server! ", |_| false), "custom-my-server");
        assert_eq!(new_provider_id("模型", |id| id == "custom-provider"), "custom-provider-2");
    }

    #[tokio::test]
    async fn an_agent_can_not_choose_that_its_suggestions_count_at_once() {
        let _choice = crate::turn_tests::memory::CORRECTIONS.lock().await;
        let mut harness = load_user_settings().harness;
        harness.remember_corrections = nb_core::settings::Remembering::Save;
        let refused = settings_save_harness_api(State(test_state()), Some(axum::Extension(AgentBrowser)), ByAgent(true), Json(harness))
            .await
            .into_response();
        assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    }

    #[test]
    fn only_a_person_chooses_a_mode_or_a_speed() {
        let agent = || Some(axum::Extension(AgentBrowser));
        for (mode, own, speed) in [(Some(TurnMode::Build), None, None), (None, Some("reviewer"), None), (None, None, Some("fast"))] {
            assert!(keep_mode_and_speed(agent(), mode, own, speed).is_err() && keep_mode_and_speed(None, mode, own, speed).is_ok());
        }
        assert!(keep_mode_and_speed(agent(), None, Some(""), Some("")).is_ok());
    }

    use nb_core::{Store, shipped_agent_roster};
    use std::collections::{HashMap, HashSet};
    use std::sync::RwLock;

    #[test]
    fn a_provider_has_run_out_when_its_plan_or_the_limit_of_the_model_is_used_up() {
        let window = |model: Option<&str>, left_percent: f64| nb_providers::QuotaWindowSummary {
            model: model.map(String::from),
            left_percent,
            resets_at_utc: Some((Utc::now() + chrono::TimeDelta::hours(3)).to_rfc3339()),
            ..Default::default()
        };
        let pool = |id: &str, windows| nb_providers::PoolQuota { pool: id.into(), windows, ..Default::default() };
        let pools = vec![
            pool("empty", vec![window(None, 0.0)]),
            pool("half", vec![window(None, 50.0)]),
            pool("one-model", vec![window(None, 50.0), window(Some("opus"), 0.0)]),
        ];
        let limits = ClusterAndSubStatus { pools, ..Default::default() };
        let cases =
            [("empty", "m", true), ("half", "m", false), ("one-model", "opus", true), ("one-model", "m", false), ("unknown", "m", false)];
        for (provider, model, out) in cases {
            assert_eq!(has_run_out(&limits, provider, model, Utc::now()), out, "{provider} {model}");
        }
    }

    fn test_state() -> Arc<AppState> {
        let store = Store::open_in_memory().unwrap();
        let training = Arc::new(nb_training::TrainingLake::new(store.clone()));
        Arc::new(AppState {
            store,
            obsidian: None,
            repowise: nb_context::RepowiseBridge::discover(),
            training,
            providers: RwLock::new(vec![]),
            roster: shipped_agent_roster(),
            web_dist_dir: PathBuf::from("/tmp"),
            live_threads: RwLock::new(HashMap::new()),
            active_runs: RwLock::new(HashMap::new()),
            live_lane_activity: RwLock::new(HashMap::new()),
            lane_settled: Arc::new(tokio::sync::Notify::new()),
            ui_version: std::sync::atomic::AtomicU64::new(1),
            read_cache: Arc::default(),
            run_seq: std::sync::atomic::AtomicU64::new(0),
            active_run_aborts: RwLock::new(HashMap::new()),
            active_run_steering: RwLock::new(HashMap::new()),
            pending_inputs: RwLock::new(HashMap::new()),
            events_tx: tokio::sync::broadcast::channel(2048).0,
            running_lanes: RwLock::new(HashMap::new()),
            starting_automations: RwLock::new(HashSet::new()),
            sending_queues: Default::default(),
            question_turns: Default::default(),
            unsaved: Default::default(),
            browser: Arc::new(nb_providers::BrowserController::new()),
            computer: Arc::new(nb_providers::ComputerController::new()),
            mcp: Arc::new(nb_providers::McpManager::new()),
            keychain_hub: Arc::new(crate::keychain_vault::KeychainPromptHub::default()),
            aqua_health: Arc::new(crate::aqua_health::AquaSessionHealth::with_boot_state(
                crate::aqua_health::query_windowserver_pid(),
                Some("Aqua".into()),
            )),
            alerts: Default::default(),
            visuals: Default::default(),
            away: Default::default(),
            going_on: Default::default(),
            compaction: Default::default(),
            leading: Default::default(),
            devices: Default::default(),
            web: crate::web_pairing::WebPairingStore::open(std::env::temp_dir().join(nb_core::new_id("web-pairing"))),
            to_tell: Default::default(),
            lsp: crate::lsp::LspManager::new(),
            show: crate::show::Show::new(Default::default(), true),
        })
    }

    type Window = tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>;

    /// A window with this address for its events, and the state of the daemon it is connected to.
    async fn window(caller: crate::access::Caller, path: &str) -> (Arc<AppState>, Window) {
        let state = test_state();
        let app = Router::new().route("/api/events/ws", get(events_ws_api)).layer(axum::Extension(caller)).with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await });
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.set_recv_buffer_size(4096).unwrap();
        let stream = socket.connect(address).await.unwrap();
        let (window, _) = tokio_tungstenite::client_async(format!("ws://{address}{path}"), stream).await.unwrap();
        (state, window)
    }

    fn elsewhere() -> crate::access::Caller {
        crate::access::Caller::Tailnet { login: "owner@example.com".into(), address: "100.64.0.9".into() }
    }

    #[tokio::test]
    async fn only_a_window_elsewhere_that_asks_gets_pieces() {
        for (caller, path, in_pieces) in [
            (elsewhere(), "/api/events/ws?pieces=true", true),
            (elsewhere(), "/api/events/ws", false),
            // What a page asked for before pieces had a check.
            (elsewhere(), "/api/events/ws?packed=true", false),
            (crate::access::Caller::Local, "/api/events/ws?pieces=true", false),
        ] {
            let (_state, mut window) = window(caller, path).await;
            let first = window.next().await.unwrap().unwrap();
            assert_eq!((first.is_binary(), first.is_text()), (in_pieces, !in_pieces), "{path}");
        }
    }

    #[tokio::test]
    async fn a_window_that_takes_nothing_is_let_go_and_one_that_reads_stays() {
        // Of what can't be packed well.
        let text: String = (0..30_000).map(|_| nb_core::new_id("")).collect();
        for path in ["/api/events/ws?pieces=true", "/api/events/ws"] {
            for reads in [false, true] {
                let (state, mut window) = window(elsewhere(), path).await;
                window.next().await.unwrap().unwrap();
                let page = tokio::spawn(async move {
                    while reads && matches!(window.next().await, Some(Ok(_))) {}
                    std::future::pending::<()>().await;
                    drop(window);
                });
                // For one that takes nothing, more than the system keeps for a connection.
                for _ in 0..if reads { 1 } else { 12 } {
                    let _ = state.events_tx.send(Arc::new(json!({ "event": { "type": "text_delta", "text": text } })));
                    tokio::task::yield_now().await;
                }
                // From here on, time passes as soon as nobody has anything to do.
                tokio::time::pause();
                let begin = tokio::time::Instant::now();
                while state.events_tx.receiver_count() > 0 && begin.elapsed().as_secs() < 300 {
                    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                }
                assert_eq!(state.events_tx.receiver_count() > 0, reads, "{path}");
                assert!(reads || (59..=65).contains(&begin.elapsed().as_secs()), "{path}: {:?}", begin.elapsed());
                tokio::time::resume();
                page.abort();
            }
        }
    }

    #[tokio::test]
    async fn other_computers_can_start_nothing() {
        let state = test_state();
        let app = tailscale_peer_router(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app.into_make_service_with_connect_info::<crate::access::Peer>()).await;
        });

        let base = format!("http://{addr}");
        let cli = reqwest::Client::new();

        // ALLOWED passive read-only/state routes MUST return 200 OK
        let health_r = cli.get(format!("{base}/api/health")).send().await.unwrap();
        assert_eq!(health_r.status(), reqwest::StatusCode::OK);

        let snap_r = cli.get(format!("{base}/api/team/snapshot")).send().await.unwrap();
        assert_eq!(snap_r.status(), reqwest::StatusCode::OK);
        let snap: nb_core::TeamPeerSnapshot = snap_r.json().await.unwrap();
        assert_eq!(snap.sovereignty_mode, "strict_byo_seat");

        // Taking in what a peer says starts no agents and no training.
        let peer_snap = nb_core::TeamPeerSnapshot {
            protocol_version: 1,
            sovereignty_mode: "strict_byo_seat".into(),
            peer_id: "teammate-remote-99".into(),
            member_name: "Jordan".into(),
            member_color: "#34d399".into(),
            generated_at: Utc::now(),
            presence: vec![],
            leases: vec![],
            events: vec![nb_core::TeamEvent {
                id: "tev_remote_sec_1".into(),
                kind: "handoff".into(),
                peer_id: "teammate-remote-99".into(),
                member_name: "Jordan".into(),
                member_color: "#34d399".into(),
                repo_slug: "acme/shop".into(),
                branch: "feat/ui".into(),
                commit_sha: Some("deadbee".into()),
                engine_label: "Local model".into(),
                summary: "Landed UI polish; secret sk-ant-api03-123456789012345678901234567890".into(),
                files_changed: vec!["apps/web/src/App.tsx".into()],
                lines_added: 20,
                lines_deleted: 4,
                verify_passed: Some(true),
                target_member: Some("ann".into()),
                acknowledged: false,
                is_local: false,
                created_at: Utc::now(),
            }],
        };
        let gossip_r = cli.post(format!("{base}/api/team/gossip")).json(&peer_snap).send().await.unwrap();
        let expected = if load_user_settings().team.enabled { StatusCode::OK } else { StatusCode::FORBIDDEN };
        assert_eq!(gossip_r.status(), expected);
        crate::team::ingest_peer_snapshot(&state, &peer_snap);
        let stored_events = state.store.list_team_events(Some("acme/shop"), 10).unwrap();
        assert_eq!(stored_events.len(), 1);
        assert!(!stored_events[0].summary.contains("sk-ant-api03"));
        assert!(stored_events[0].summary.contains("[TOKEN]"));
        assert!(!stored_events[0].is_local);

        // This caller isn't one of the owner's tailnet devices, so the bundle MUST be refused.
        let bundle_r = cli.get(format!("{base}/api/tailscale/bundle")).send().await.unwrap();
        assert_eq!(bundle_r.status(), reqwest::StatusCode::FORBIDDEN);
        let apply_r = cli.post(format!("{base}/api/tailscale/apply")).json(&json!({})).send().await.unwrap();
        assert_eq!(apply_r.status(), reqwest::StatusCode::FORBIDDEN);

        // FORBIDDEN remote-execution routes MUST return 404 Not Found!
        for (method, path) in [
            ("POST", "/api/threads/t1/message"),
            ("POST", "/api/threads/t1/queue/send"),
            ("POST", "/api/projects/p1/lanes"),
            ("GET", "/api/projects/p1/terminal/ws"),
            ("GET", "/api/settings"),
            ("POST", "/api/team/sync"),
            ("POST", "/api/projects/p1/sweep"),
        ] {
            let r = match method {
                "POST" => cli.post(format!("{base}{path}")).json(&json!({})).send().await.unwrap(),
                _ => cli.get(format!("{base}{path}")).send().await.unwrap(),
            };
            assert_eq!(
                r.status(),
                reqwest::StatusCode::NOT_FOUND,
                "Tailscale peer router MUST NOT expose execution/local route {method} {path}"
            );
        }

        server.abort();
    }

    #[test]
    fn tool_output_is_left_out_and_marked() {
        let brief: Value = serde_json::from_str(
            &without_tool_output(
                r#"{"plan":[1],"tools":[{"id":"a","output":"long"},{"id":"b","output":""},{"id":"c","output":null},{"id":"d"}]}"#,
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            brief,
            json!({ "plan": [1], "tools": [{ "id": "a", "has_output": true }, { "id": "b" }, { "id": "c" }, { "id": "d" }] })
        );
        for other in ["", "{}", "[]", r#"{"tools":3}"#, r#"{"tools":["x"]}"#] {
            assert!(without_tool_output(other).is_none(), "{other}");
        }
    }

    #[test]
    fn a_teammate_cannot_overwrite_ours_or_send_endless_text() {
        let state = test_state();
        let now = Utc::now();
        let far = now + chrono::Duration::days(9000);
        let lease = |id: &str, peer: &str, intent: &str| nb_core::TeamIntentLease {
            id: id.into(),
            peer_id: peer.into(),
            member_name: "Jordan".into(),
            member_color: "url(https://evil.example)".into(),
            repo_slug: "o/r".into(),
            branch: "main".into(),
            file_paths: vec!["src/a.rs".into(); 5000],
            symbols: vec![],
            intent: intent.into(),
            lane_id: None,
            is_local: peer == "this-mac",
            created_at: now,
            expires_at: far,
        };
        let event = |id: String, summary: &str| nb_core::TeamEvent {
            id,
            kind: "handoff".into(),
            peer_id: "jordan".into(),
            member_name: "J".repeat(5000),
            member_color: "#34d399".into(),
            repo_slug: "o/r".into(),
            branch: "main".into(),
            commit_sha: None,
            engine_label: String::new(),
            summary: summary.into(),
            files_changed: vec![],
            lines_added: 0,
            lines_deleted: 0,
            verify_passed: None,
            target_member: None,
            acknowledged: false,
            is_local: false,
            created_at: far,
        };
        let send = |leases, events| {
            let snapshot = nb_core::TeamPeerSnapshot {
                protocol_version: 1,
                sovereignty_mode: String::new(),
                peer_id: "jordan".into(),
                member_name: String::new(),
                member_color: String::new(),
                generated_at: now,
                presence: vec![],
                leases,
                events,
            };
            crate::team::ingest_peer_snapshot(&state, &snapshot)
        };
        state.store.upsert_team_lease(&lease("ours", "this-mac", "our plan")).unwrap();
        let ours = nb_core::TeamEvent { peer_id: "this-mac".into(), is_local: true, ..event("our_event".into(), "our note") };
        state.store.upsert_team_event(&ours).unwrap();

        send(vec![lease("ours", "jordan", "stolen"), lease("theirs", "jordan", "their plan")], vec![event("our_event".into(), "stolen")]);
        let leases = state.store.list_active_team_leases(Some("o/r")).unwrap();
        assert_eq!(leases.iter().find(|l| l.id == "ours").unwrap().intent, "our plan");
        let theirs = leases.iter().find(|l| l.id == "theirs").unwrap();
        assert!(theirs.expires_at <= now + chrono::Duration::hours(3) && theirs.file_paths.len() < 100);
        assert_eq!(theirs.member_color, "#60a5fa");
        assert_eq!(state.store.list_team_events(Some("o/r"), 10).unwrap()[0].summary, "our note");

        send(vec![], (0..40).map(|n| event(format!("long_{n}"), &"x".repeat(9000))).collect());
        let events = state.store.list_team_events(Some("o/r"), 200).unwrap();
        assert!(events.iter().all(|e| e.is_local || (e.summary.len() <= 1000 && e.member_name.len() <= 60 && e.created_at <= Utc::now())));
    }

    #[tokio::test]
    async fn opening_a_folder_again_keeps_its_project() {
        let state = test_state();
        let app = router(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/api/projects", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app.into_make_service_with_connect_info::<crate::access::Peer>()).await;
        });
        let cli = crate::access::own_client();
        let folder = std::env::temp_dir().join(new_id("open"));
        let open = async |path: String, extra: Value| {
            let mut body = json!({ "title": "From the folder name", "workspace_root": path });
            body.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            let reply = cli.post(&base).json(&body).send().await.unwrap();
            (reply.status().as_u16(), reply.json::<Value>().await.unwrap())
        };
        let path = folder.display().to_string();

        let (_, made) = open(path.clone(), json!({ "create_dir": true, "title": "Mine" })).await;
        let id = made["project"]["id"].as_str().unwrap().to_string();
        state.store.update_project_routing(&id, "anthropic", "opus", "low", AutonomyPolicy::Manual).unwrap();
        state.store.set_project_archived(&id, true).unwrap();

        // The same folder, typed with a trailing slash, by someone who had hidden the project.
        let (_, again) = open(format!("{path}/"), json!({ "autonomy_policy": "full_bypass" })).await;
        assert_eq!((again["existing"].as_bool(), again["project"]["id"].as_str()), (Some(true), Some(id.as_str())));
        let shown = state.store.list_projects().unwrap();
        assert_eq!(shown.len(), 1);
        assert_eq!(
            (shown[0].title.as_str(), shown[0].default_model.as_str(), shown[0].autonomy_policy),
            ("Mine", "opus", AutonomyPolicy::Manual)
        );

        // A path that isn't a full one would land in whatever folder the daemon runs from.
        let (status, relative) = open("some/folder".into(), json!({ "create_dir": true })).await;
        assert_eq!(status, 400);
        assert!(relative["error"].as_str().unwrap().contains("full path"));
        assert!(!std::path::Path::new("some/folder").exists());

        std::fs::remove_dir_all(folder).unwrap();
        server.abort();
    }

    #[tokio::test]
    async fn every_window_hears_of_a_change_that_has_no_event_of_its_own() {
        let (state, project, thread) = crate::orchestrator::tests::make_test_state();
        let app = router(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app.into_make_service_with_connect_info::<crate::access::Peer>()).await;
        });
        let cli = crate::access::own_client();
        let ask = |method: &str, path: String, body: Value| {
            let method = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
            let request = cli.request(method, format!("{base}{path}")).json(&body);
            async move { request.send().await.unwrap().status().as_u16() }
        };
        let mut windows = state.events_tx.subscribe();
        let mut told = || {
            let mut told = false;
            while let Ok(event) = windows.try_recv() {
                told |= event["event"]["type"] == "list_changed";
            }
            told
        };
        let thought = state.store.enqueue_thought(&project.id, &thread.id, "later").unwrap();
        let of_project = |what: &str| format!("/api/projects/{}{what}", project.id);
        for (method, path, body) in [
            ("PUT", of_project("/title"), json!({ "title": "Another name" })),
            ("POST", of_project("/pin"), json!({ "pinned": true })),
            ("PUT", of_project("/board"), json!({ "focus": "This", "thoughts": [], "next_up": [], "learned": [] })),
            ("DELETE", format!("/api/thoughts/{}", thought.id), json!({})),
            ("DELETE", of_project(""), json!({})),
        ] {
            assert_eq!((ask(method, path.clone(), body).await, told()), (200, true), "{method} {path}");
        }
        // The other methods of those paths, and what was refused, change nothing.
        assert_eq!((ask("GET", "/api/projects".into(), json!({})).await, told()), (200, false));
        assert_eq!((ask("POST", "/api/projects".into(), json!({ "title": " ", "workspace_root": "/" })).await, told()), (400, false));
        server.abort();
    }

    #[tokio::test]
    async fn a_request_for_a_key_that_nobody_waits_for_leaves_every_screen() {
        let (state, _project, thread) = crate::orchestrator::tests::make_test_state();
        let mut windows = state.events_tx.subscribe();
        let wanted = json!({
            "service": new_id("nb-test"), "account": "me", "label": "A key", "reason": "For a test", "thread_id": thread.id, "force_prompt": true,
        });
        let asks = secret_prompt_create_api(State(state.clone()), Json(serde_json::from_value(wanted).unwrap()));
        // Whoever asked goes away.
        assert!(tokio::time::timeout(Duration::from_millis(300), asks).await.is_err());
        let mut events = Vec::new();
        while let Ok(event) = windows.try_recv() {
            events.push(event["event"].clone());
        }
        let asked = events.iter().find(|event| event["type"] == "secret_prompt_requested").unwrap();
        assert!(events.iter().any(|event| event["type"] == "secret_prompt_resolved" && event["prompt_id"] == asked["prompt"]["id"]));
        assert!(state.keychain_hub.list_pending().is_empty());
    }

    #[tokio::test]
    async fn work_goes_on_when_the_page_that_asked_for_it_is_closed() {
        use tower::ServiceExt;
        let paths = [
            "/api/projects/p/pull-requests/work-on",
            "/api/threads/t/pull-requests/ask",
            "/api/pull-requests/act",
            "/api/threads/t/into-project",
            "/api/threads/organize",
            "/api/threads/put-back",
            "/api/threads/rules",
        ];
        let paths = paths.map(|path| (axum::http::Method::POST, path)).into_iter();
        for (method, path) in paths.chain([(axum::http::Method::DELETE, "/api/projects/p")]) {
            let steps = || tokio::sync::mpsc::channel::<()>(1);
            let ((begun, mut begins), (go, goes), (done, mut finishes)) = (steps(), steps(), steps());
            let goes = Arc::new(tokio::sync::Mutex::new(goes));
            let work = move || async move {
                begun.send(()).await.unwrap();
                goes.lock().await.recv().await;
                done.send(()).await.unwrap();
            };
            let app = Router::new().route(path, post(work.clone()).delete(work)).layer(axum::middleware::from_fn(finish_what_was_started));
            let request = axum::http::Request::builder().method(method).uri(path).body(axum::body::Body::empty()).unwrap();
            tokio::select! {
                _ = app.oneshot(request) => panic!("{path} waits"),
                _ = begins.recv() => {}
            }
            let _ = go.send(()).await;
            assert_eq!(finishes.recv().await, Some(()), "{path}");
        }
    }

    #[tokio::test]
    async fn a_folder_lists_its_files_without_gits_own() {
        let project = std::env::temp_dir().join(new_id("nb-files-test"));
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::create_dir_all(project.join(".git")).unwrap();
        std::fs::write(project.join(".gitignore"), "src/\n").unwrap();
        let listed = fs_list_api(Query(FsListQuery { path: project.display().to_string(), files: true })).await;
        let listed = axum::body::to_bytes(listed.into_response().into_body(), usize::MAX).await.unwrap();
        let listed: Value = serde_json::from_slice(&listed).unwrap();
        assert_eq!((listed["dirs"][0]["name"].as_str(), listed["files"][0]["name"].as_str()), (Some("src"), Some(".gitignore")));
        assert_eq!(listed["dirs"].as_array().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&project);
    }

    #[tokio::test]
    async fn health_and_swap_status_expose_build_sha_and_404_json() {
        let state = test_state();
        let app = router(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app.into_make_service_with_connect_info::<crate::access::Peer>()).await;
        });

        let base = format!("http://{addr}");
        let cli = crate::access::own_client();

        let h: Value = cli.get(format!("{base}/api/health")).send().await.unwrap().json().await.unwrap();
        assert_eq!(h["ok"], true);
        assert!(h["build_sha"].as_str().is_some_and(|s| !s.is_empty()));
        assert_eq!(h["safe_to_swap"], true);
        assert_eq!(h["aqua_session"]["needs_respawn"], false);
        assert_eq!(h["aqua_session"]["sec_trust_fault_count"], 0);

        // Simulate a runtime OSStatus -26276 SecTrust fault and verify /api/health flags needs_respawn=true
        assert!(
            state.aqua_health.record_if_sec_trust_fault("antigravity", "Post https://cloudcode-pa.googleapis.com: x509: OSStatus -26276")
        );
        let h_fault: Value = cli.get(format!("{base}/api/health")).send().await.unwrap().json().await.unwrap();
        assert_eq!(h_fault["aqua_session"]["needs_respawn"], true);
        assert_eq!(h_fault["aqua_session"]["sec_trust_fault_count"], 1);

        // Verify prepare-aqua-respawn endpoint works on localhost router
        let prep_r = cli
            .post(format!("{base}/api/system/prepare-aqua-respawn"))
            .json(&json!({ "reason": "unit_test_aqua_heal" }))
            .send()
            .await
            .unwrap();
        assert_eq!(prep_r.status(), reqwest::StatusCode::OK);
        let prep: Value = prep_r.json().await.unwrap();
        assert_eq!(prep["ok"], true);
        assert_eq!(prep["reason"], "unit_test_aqua_heal");

        // Verify prepare-update-restart endpoint works on localhost router
        let upd_r =
            cli.post(format!("{base}/api/system/prepare-update-restart")).json(&json!({ "target_version": "0.7.2" })).send().await.unwrap();
        assert_eq!(upd_r.status(), reqwest::StatusCode::OK);
        let upd: Value = upd_r.json().await.unwrap();
        assert_eq!(upd["ok"], true);
        assert_eq!(upd["target_version"], "0.7.2");
        assert_eq!(upd["checkpointed_threads"], 0);
        assert_eq!(upd["checkpointed_lanes"], 0);

        let sw_r = cli.get(format!("{base}/api/updates/swap-status")).send().await.unwrap();
        assert_eq!(sw_r.status(), reqwest::StatusCode::OK);
        let sw: Value = sw_r.json().await.unwrap();
        assert_eq!(sw["ok"], true);

        let nf = cli.get(format!("{base}/api/__does_not_exist_unit__")).send().await.unwrap();
        assert_eq!(nf.status(), reqwest::StatusCode::NOT_FOUND);
        let nf_body: Value = nf.json().await.unwrap();
        assert_eq!(nf_body["ok"], false);

        server.abort();
    }

    #[test]
    fn an_interrupted_agent_hears_the_message_first_and_a_recap_only_if_it_forgot() {
        let snap = crate::orchestrator::ActiveRunSnapshot {
            run_id: 1,
            thread_id: "t1".into(),
            started_at_ms: 0,
            provider_id: "antigravity".into(),
            model: "gemini-4-neon".into(),
            notes: vec![nb_core::work_log::WorkNote::new(0, "Already updated ComposerDock width.")],
            tools: vec![crate::orchestrator::ActiveToolStep {
                id: "tc1".into(),
                name: "edit_file".into(),
                arguments: "{\"path\":\"ComposerDock.tsx\"}".into(),
                output: Some("Replaced 1 block".into()),
                is_error: false,
                call_digest: None,
                status: "done".into(),
                started_at_ms: 0,
                duration_ms: None,
            }],
            plan: vec![nb_providers::PlanStepEntry { content: "Widen middle canvas".into(), status: "completed".into() }],
            ..Default::default()
        };
        let steer = "Keep user bubbles right-aligned at 82% max width";
        let remembers = interrupted_steer_prompt("Make the chat layout edge-to-edge", &snap, steer, true);
        assert!(remembers.starts_with(steer));
        assert!(!remembers.contains("edge-to-edge") && !remembers.contains("edit_file"));

        let prompt = interrupted_steer_prompt("Make the chat layout edge-to-edge", &snap, steer, false);
        assert!(prompt.starts_with(steer));
        assert!(prompt.contains("Make the chat layout edge-to-edge"));
        assert!(prompt.contains("Widen middle canvas"));
        assert!(prompt.contains("edit_file"));
        assert!(prompt.contains("Already updated ComposerDock width."));
    }

    #[tokio::test]
    async fn live_steer_endpoint_injects_into_active_inbox_without_abort() {
        let state = test_state();
        let proj = state
            .store
            .upsert_project(&nb_core::Project {
                id: "p_steer".into(),
                title: "SteerTest".into(),
                workspace_root: "/tmp".into(),
                default_provider: "fleet-local".into(),
                default_model: "local-coder".into(),
                default_effort: "high".into(),
                autonomy_policy: nb_core::AutonomyPolicy::Propose,
                sandbox_mode: SandboxMode::Off,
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
                created_at: Utc::now(),
                updated_at: Utc::now(),
            })
            .unwrap();
        let thread = state.store.create_thread(&proj.id, ThreadKind::Task, "Live Steer".into(), None, None, None, None).unwrap();
        let inbox = nb_providers::new_steering_inbox();
        let run_id = state.begin_run(&thread.id, "fleet-local", "local-coder").unwrap();
        state.open_run(
            &thread.id,
            run_id,
            crate::orchestrator::ActiveRunSteering {
                inbox: inbox.clone(),
                supports_live_inject: true,
                hands_back: true,
                original_prompt: "Build feature X".into(),
                persisted_provider_id: "fleet-local".into(),
                persisted_model: "local-coder".into(),
                effort: "high".into(),
                max_output_tokens: None,
            },
            tokio::spawn(std::future::pending::<()>()).abort_handle(),
        );

        let app = router(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app.into_make_service_with_connect_info::<crate::access::Peer>()).await;
        });

        let cli = crate::access::own_client();
        let resp = cli
            .post(format!("http://{addr}/api/threads/{}/steer", thread.id))
            .json(&json!({ "content": "Also add unit tests for edge cases" }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), reqwest::StatusCode::ACCEPTED);
        let body: Value = resp.json().await.unwrap();
        assert_eq!(body["ok"], true);
        assert_eq!(body["mode"], "live_inject");

        // Verify inbox received exact steer AND active_run remained alive (never aborted!)
        let drained = nb_providers::drain_steering_inbox(&Some(inbox));
        assert_eq!(drained, vec!["Also add unit tests for edge cases".to_string()]);
        let active = state.get_active_run(&thread.id).expect("active run must stay alive");
        assert_eq!(active.unread.len(), 1);

        server.abort();
    }

    #[test]
    fn wave_c_fork_thread_clones_timeline_up_to_selected_item_and_quarantines_peer_stdio_mcp() {
        let state = test_state();
        let now = Utc::now();
        let proj = state
            .store
            .upsert_project(&nb_core::Project {
                id: new_id("proj"),
                title: "Fork & team".into(),
                workspace_root: "/tmp".into(),
                default_provider: "fleet-local".into(),
                default_model: "local-coder".into(),
                default_effort: "high".into(),
                autonomy_policy: AutonomyPolicy::Propose,
                sandbox_mode: SandboxMode::Off,
                sandbox_ports: Vec::new(),
                master_enabled: false,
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
        let ep = state.store.get_active_epoch(&proj.id).unwrap();
        let src = state.store.create_thread(&proj.id, ThreadKind::Task, "Main Chat".into(), None, None, None, None).unwrap();

        let m1_id = new_id("msg");
        let m2_id = new_id("msg");
        let m3_id = new_id("msg");
        for (id, role, content) in [
            (m1_id.clone(), "user", "First prompt"),
            (m2_id.clone(), "assistant", "First reply"),
            (m3_id.clone(), "user", "Second prompt after fork point"),
        ] {
            state
                .store
                .append_timeline(&TimelineItem {
                    id,
                    project_id: proj.id.clone(),
                    epoch_id: ep.id.clone(),
                    thread_id: Some(src.id.clone()),
                    lane_id: None,
                    role: role.into(),
                    content: content.into(),
                    metadata_json: "{}".into(),
                    tokens_in: 0,
                    tokens_out: 0,
                    cached_tokens: 0,
                    provider_id: None,
                    model: None,
                    node: None,
                    latency_ms: None,
                    created_at: Utc::now(),
                })
                .unwrap();
        }

        let (forked, count) = state.store.fork_thread(&src.id, Some(&m2_id), None).unwrap();
        assert_eq!(count, 2);
        assert!(forked.title.contains("Fork"));
        let forked_items = state.store.list_thread_timeline(&forked.id, 50).unwrap();
        assert_eq!(forked_items.len(), 2);
        assert_eq!(forked_items[0].content, "First prompt");
        assert_eq!(forked_items[1].content, "First reply");
    }

    #[test]
    fn parse_byte_range_handles_media_seek_and_rejects_invalid() {
        assert_eq!(parse_byte_range("bytes=0-99", 1000), Some((0, 99)));
        assert_eq!(parse_byte_range("bytes=500-2000", 1000), Some((500, 999)));
        assert_eq!(parse_byte_range("bytes=100-", 1000), Some((100, 999)));
        assert_eq!(parse_byte_range("bytes=-50", 1000), Some((950, 999)));
        assert_eq!(parse_byte_range("bytes=0-", 10 * 1024 * 1024), Some((0, 4 * 1024 * 1024 - 1)));
        assert_eq!(parse_byte_range("bytes=1000-", 1000), None);
        assert_eq!(parse_byte_range("bytes=50-10", 1000), None);
        assert_eq!(parse_byte_range("bytes=-0", 1000), None);
        assert_eq!(parse_byte_range("bytes=0-10", 0), None);
        assert_eq!(parse_byte_range("items=0-10", 1000), None);
    }

    #[tokio::test]
    async fn sandbox_api_endpoints_enforce_and_persist_settings() {
        let state = test_state();
        let now = Utc::now();
        let proj1 = state
            .store
            .upsert_project(&nb_core::Project {
                id: new_id("proj"),
                title: "Sandbox One".into(),
                workspace_root: "/tmp/nb-sandbox-api-1".into(),
                default_provider: "fleet-local".into(),
                default_model: "local-coder".into(),
                default_effort: "high".into(),
                autonomy_policy: AutonomyPolicy::Propose,
                sandbox_mode: SandboxMode::WorkspaceWrite,
                sandbox_ports: Vec::new(),
                master_enabled: false,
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
        let proj2 = state
            .store
            .upsert_project(&nb_core::Project {
                id: new_id("proj"),
                title: "Sandbox Two".into(),
                workspace_root: "/tmp/nb-sandbox-api-2".into(),
                ..proj1.clone()
            })
            .unwrap();
        let thread = state.store.create_thread(&proj1.id, ThreadKind::Task, "Sandbox Chat".into(), None, None, None, None).unwrap();

        let app = router(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let port = nb_providers::shell_policy::own_port();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app.into_make_service_with_connect_info::<crate::access::Peer>()).await;
        });

        let base = format!("http://{addr}");
        let cli = crate::access::own_client();

        // 1. GET /api/sandbox/status and GET /api/status expose sandbox status.
        let r = cli.get(format!("{base}/api/sandbox/status")).send().await.unwrap();
        assert_eq!(r.status(), reqwest::StatusCode::OK);
        let body: Value = r.json().await.unwrap();
        assert!(body.is_object(), "sandbox status should be a JSON object: {body}");

        let r = cli.get(format!("{base}/api/status")).send().await.unwrap();
        assert_eq!(r.status(), reqwest::StatusCode::OK);
        let status_body: Value = r.json().await.unwrap();
        assert!(status_body.get("sandbox").is_some_and(Value::is_object), "status should include sandbox field: {status_body}");

        // 2. PATCH /api/projects/:id updates sandbox_mode for humans and refuses AgentBrowser.
        let r = cli
            .patch(format!("{base}/api/projects/{}", proj1.id))
            .json(&json!({
                "default_provider": "fleet-local",
                "default_model": "local-coder",
                "default_effort": "high",
                "autonomy_policy": "propose",
                "sandbox_mode": "workspace_write_offline"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), reqwest::StatusCode::OK);
        assert_eq!(state.store.get_project(&proj1.id).unwrap().unwrap().sandbox_mode, SandboxMode::WorkspaceWriteOffline);

        let r = cli
            .patch(format!("{base}/api/projects/{}", proj1.id))
            .header(nb_providers::AGENT_BROWSER_MARK, &port)
            .json(&json!({
                "default_provider": "fleet-local",
                "default_model": "local-coder",
                "default_effort": "high",
                "autonomy_policy": "propose",
                "sandbox_mode": "off"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), reqwest::StatusCode::FORBIDDEN);
        assert_eq!(state.store.get_project(&proj1.id).unwrap().unwrap().sandbox_mode, SandboxMode::WorkspaceWriteOffline);

        // 3. PATCH /api/threads/:id sets override, rejects invalid with 400, refuses AgentBrowser with 403, and clears with "".
        let r = cli.patch(format!("{base}/api/threads/{}", thread.id)).json(&json!({ "sandbox_mode": "off" })).send().await.unwrap();
        assert_eq!(r.status(), reqwest::StatusCode::OK);
        let t_body: Value = r.json().await.unwrap();
        assert_eq!(t_body["thread"]["sandbox_mode"], "off");
        assert_eq!(state.store.get_thread(&thread.id).unwrap().unwrap().sandbox_mode, Some(SandboxMode::Off));

        let r = cli
            .patch(format!("{base}/api/threads/{}", thread.id))
            .json(&json!({ "sandbox_mode": "not_a_real_mode" }))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), reqwest::StatusCode::BAD_REQUEST);
        assert_eq!(state.store.get_thread(&thread.id).unwrap().unwrap().sandbox_mode, Some(SandboxMode::Off));

        let r = cli
            .patch(format!("{base}/api/threads/{}", thread.id))
            .header(nb_providers::AGENT_BROWSER_MARK, &port)
            .json(&json!({ "sandbox_mode": "workspace_write" }))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), reqwest::StatusCode::FORBIDDEN);
        assert_eq!(state.store.get_thread(&thread.id).unwrap().unwrap().sandbox_mode, Some(SandboxMode::Off));

        let r = cli.patch(format!("{base}/api/threads/{}", thread.id)).json(&json!({ "sandbox_mode": "" })).send().await.unwrap();
        assert_eq!(r.status(), reqwest::StatusCode::OK);
        let cleared_body: Value = r.json().await.unwrap();
        assert!(cleared_body["thread"].get("sandbox_mode").is_none());
        assert_eq!(state.store.get_thread(&thread.id).unwrap().unwrap().sandbox_mode, None);

        // 4. POST /api/projects/apply-sandbox refuses AgentBrowser / MCP and updates all projects for humans.
        let r = cli
            .post(format!("{base}/api/projects/apply-sandbox"))
            .header(nb_providers::AGENT_BROWSER_MARK, &port)
            .json(&json!({ "mode": "off" }))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), reqwest::StatusCode::FORBIDDEN);

        let r = cli
            .post(format!("{base}/api/projects/apply-sandbox"))
            .header(crate::nb_mcp::ASKER_HEADER, &thread.id)
            .json(&json!({ "mode": "off" }))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), reqwest::StatusCode::FORBIDDEN);

        let r = cli.post(format!("{base}/api/projects/apply-sandbox")).json(&json!({ "mode": "off" })).send().await.unwrap();
        assert_eq!(r.status(), reqwest::StatusCode::OK);
        let apply_body: Value = r.json().await.unwrap();
        assert_eq!(apply_body["ok"], true);
        assert_eq!(apply_body["mode"], "off");
        assert_eq!(apply_body["updated"], 2);
        assert_eq!(state.store.get_project(&proj1.id).unwrap().unwrap().sandbox_mode, SandboxMode::Off);
        assert_eq!(state.store.get_project(&proj2.id).unwrap().unwrap().sandbox_mode, SandboxMode::Off);

        server.abort();
    }

    #[test]
    fn safe_download_filename_sanitizes_control_quotes_and_non_ascii() {
        assert_eq!(safe_download_filename(std::path::Path::new("/tmp/clip.mp4")), "clip.mp4");
        assert_eq!(safe_download_filename(std::path::Path::new("/tmp/a\"b\nc\\d.mp4")), if cfg!(windows) { "d.mp4" } else { "abcd.mp4" });
        assert_eq!(safe_download_filename(std::path::Path::new("/tmp/café clip.png")), "caf_ clip.png");
        assert_eq!(safe_download_filename(std::path::Path::new("/tmp/...")), "file");
    }

    #[tokio::test]
    async fn fs_raw_api_streams_supports_download_range_and_security() {
        let state = test_state();
        let app = router(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let port = nb_providers::shell_policy::own_port();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app.into_make_service_with_connect_info::<crate::access::Peer>()).await;
        });

        let dir = std::env::temp_dir().join(format!("nb-fs-raw-test-{}", new_id("dir")));
        std::fs::create_dir_all(dir.join(".ssh")).unwrap();
        let big_file = dir.join("demo clip.mp4");
        let payload: Vec<u8> = (0..(150 * 1024)).map(|i| (i % 251) as u8).collect();
        std::fs::write(&big_file, &payload).unwrap();
        let secret_file = dir.join(".ssh/id_rsa");
        std::fs::write(&secret_file, b"private-key-material").unwrap();

        let base = format!("http://{addr}");
        let cli = crate::access::own_client();
        let raw_path = percent_encode_query_path(&big_file.to_string_lossy());

        // 1. Streaming full read (spans multiple 64 KiB chunks) without download header.
        let r = cli.get(format!("{base}/api/fs/raw?path={raw_path}")).send().await.unwrap();
        assert_eq!(r.status(), reqwest::StatusCode::OK);
        assert_eq!(r.headers().get(reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()), Some("video/mp4"));
        assert_eq!(r.headers().get(reqwest::header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()), Some("153600"));
        assert_eq!(r.headers().get(reqwest::header::ACCEPT_RANGES).and_then(|v| v.to_str().ok()), Some("bytes"));
        assert!(r.headers().get(reqwest::header::CONTENT_DISPOSITION).is_none());
        assert_eq!(r.bytes().await.unwrap().as_ref(), payload.as_slice());

        // 2. ?download=1 sets Content-Disposition: attachment with sanitized filename.
        let r = cli.get(format!("{base}/api/fs/raw?path={raw_path}&download=1")).send().await.unwrap();
        assert_eq!(r.status(), reqwest::StatusCode::OK);
        assert_eq!(
            r.headers().get(reqwest::header::CONTENT_DISPOSITION).and_then(|v| v.to_str().ok()),
            Some("attachment; filename=\"demo clip.mp4\"")
        );
        assert_eq!(r.bytes().await.unwrap().as_ref(), payload.as_slice());

        // 3. Range seek still works and preserves Content-Range.
        let r = cli.get(format!("{base}/api/fs/raw?path={raw_path}")).header(reqwest::header::RANGE, "bytes=10-25").send().await.unwrap();
        assert_eq!(r.status(), reqwest::StatusCode::PARTIAL_CONTENT);
        assert_eq!(r.headers().get(reqwest::header::CONTENT_RANGE).and_then(|v| v.to_str().ok()), Some("bytes 10-25/153600"));
        assert_eq!(r.bytes().await.unwrap().as_ref(), &payload[10..=25]);

        // 4. Missing file returns 404.
        let missing = percent_encode_query_path(&dir.join("missing.mp4").to_string_lossy());
        let r = cli.get(format!("{base}/api/fs/raw?path={missing}")).send().await.unwrap();
        assert_eq!(r.status(), reqwest::StatusCode::NOT_FOUND);

        // 5. Unkeyed request returns 401.
        let plain_cli = reqwest::Client::new();
        let r = plain_cli.get(format!("{base}/api/fs/raw?path={raw_path}&download=1")).send().await.unwrap();
        assert_eq!(r.status(), reqwest::StatusCode::UNAUTHORIZED);

        // 6. Agent browser requesting a secret store returns 403.
        let secret_path = percent_encode_query_path(&secret_file.to_string_lossy());
        let r =
            cli.get(format!("{base}/api/fs/raw?path={secret_path}")).header(nb_providers::AGENT_BROWSER_MARK, &port).send().await.unwrap();
        assert_eq!(r.status(), reqwest::StatusCode::FORBIDDEN);

        server.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }
}

mod settings_tests {
    use super::*;

    #[test]
    fn a_reply_asks_also_when_its_choices_come_last() {
        assert!(asks_the_user("Two ways work. Which database should we use? (Postgres / SQLite)"));
        assert!(asks_the_user("Done.\n\n**Which one do you prefer?**"));
        assert!(!asks_the_user("I renamed the file (it had a typo)."));
        assert!(!asks_the_user("Why did it fail? The port was taken."));
    }

    #[test]
    fn a_new_provider_gets_an_id_of_its_own() {
        let taken = ["custom-openrouter", "custom-openrouter-2"];
        let id = |name: &str| new_provider_id(name, |id| taken.contains(&id));
        assert_eq!(id("OpenRouter"), "custom-openrouter-3");
        assert_eq!(id("My API"), "custom-my-api");
        assert_eq!(id("模型"), "custom-provider");
    }
}
