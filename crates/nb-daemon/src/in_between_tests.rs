//! What happens while NB Code is busy with something else for a moment: nothing of it is lost, counted twice or left behind.
use super::*;

impl App {
    /// Nothing can be written to the database until this is dropped.
    fn hold_the_database(&self) -> rusqlite::Connection {
        let db = rusqlite::Connection::open(self.workspace.join("nb.sqlite")).unwrap();
        db.execute_batch("BEGIN IMMEDIATE").unwrap();
        db
    }

    fn hears(&self, run_id: u64, event: StreamEvent) {
        self.state.record_active_event_for_run(&self.thread_id, run_id, &event);
    }

    fn helpers(&self) -> Vec<SubagentLane> {
        self.state.store.lanes_of_thread(&self.thread_id).unwrap()
    }
}

fn step(id: &str) -> StreamEvent {
    StreamEvent::ToolCall { id: id.into(), name: "read_file".into(), arguments: "{}".into() }
}

#[tokio::test]
async fn a_helper_whose_chat_is_stopped_while_it_starts_does_not_stay() {
    let app = app_on_disk().await;
    let held = app.hold_the_database();
    // Stop drops what the agent waits for. A busy computer needs seconds to get that far.
    assert!(tokio::time::timeout(Duration::from_secs(10), app.helper("Look")).await.is_err());
    drop(held);
    app.until("it is saved", |app| app.helpers().len() == 1).await;
    app.until("it is stopped", |app| app.helpers()[0].status == "cancelled").await;
    assert!(app.state.running_lanes.read().unwrap().is_empty());

    // An agent that asks over the network is not dropped, but its chat is stopped.
    app.state.store.set_stopped_by_person(&app.thread_id, true).unwrap();
    app.helper("Look again").await.unwrap_err();
    assert!(app.helpers().iter().all(|lane| lane.status == "cancelled"));

    app.state.store.set_stopped_by_person(&app.thread_id, false).unwrap();
    let lane = app.helper("Look once more").await.unwrap();
    app.model.say("Seen.");
    app.until_lane(&lane.id, "completed").await;
}

#[tokio::test]
async fn a_change_shows_at_once_also_when_much_goes_on() {
    let app = app().await;
    let get = async |path: &str| own_client().get(format!("{}{path}", app.base)).send().await.unwrap().text().await.unwrap();
    for i in 0..9 {
        app.state.begin_run(&format!("thr_busy_{i}"), "scripted", "m").unwrap();
    }
    assert!(app.state.under_heavy_load());
    let chat = format!("/api/threads/{}/state", app.thread_id);
    for i in 0..5 {
        let name = format!("Name {i}");
        app.state.store.update_thread(&app.thread_id, Some(&name), None, None, None, None, None).unwrap();
        for path in ["/api/workspace/tree", &chat] {
            assert!(get(path).await.contains(&name), "{path} doesn't have {name}");
        }
    }
}

#[tokio::test]
async fn a_reply_goes_on_while_its_first_part_is_saved() {
    let app = app_on_disk().await;
    let run_id = app.state.begin_run(&app.thread_id, "scripted", "m").unwrap();
    app.hears(run_id, StreamEvent::TextDelta { text: "First half.".into() });
    app.hears(run_id, step("t1"));
    let unread = || serde_json::from_value(json!({ "id": nb_core::new_id("msg"), "sent_at": chrono::Utc::now() })).unwrap();
    let run = || app.state.active_runs.read().unwrap()[&app.thread_id].clone();
    let reads = || {
        run().write().unwrap().unread = vec![unread()];
        let (state, thread, project) = (app.state.clone(), app.thread_id.clone(), app.project_id.clone());
        tokio::task::spawn_blocking(move || state.messages_read(&thread, &project, 1))
    };

    let held = app.hold_the_database();
    let saves = reads();
    app.until("it has read the message", |_| run().read().unwrap().unread.is_empty()).await;
    app.hears(run_id, step("t2"));
    let now = app.state.get_active_run(&app.thread_id).unwrap();
    assert_eq!((now.text.as_str(), now.saved_text.as_str()), ("", "First half."), "Stop would save it once more");
    drop(held);
    assert_eq!(saves.await.unwrap().len(), 1);
    let steps = |run: &crate::orchestrator::ActiveRunSnapshot| run.tools.iter().map(|step| step.id.clone()).collect::<Vec<_>>();
    let now = app.state.get_active_run(&app.thread_id).unwrap();
    assert_eq!((steps(&now), now.saved_tools), (vec!["t2".to_string()], vec!["t1".to_string()]));

    // When it can't be saved it comes before what was written since.
    let db = rusqlite::Connection::open(app.workspace.join("nb.sqlite")).unwrap();
    db.execute_batch("CREATE TRIGGER full BEFORE INSERT ON timeline_items BEGIN SELECT RAISE(ABORT, 'disk full'); END").unwrap();
    app.hears(run_id, StreamEvent::TextDelta { text: "Second".into() });
    let held = app.hold_the_database();
    let saves = reads();
    app.until("it has read the message", |_| run().read().unwrap().unread.is_empty()).await;
    app.hears(run_id, StreamEvent::TextDelta { text: " half.".into() });
    app.hears(run_id, step("t3"));
    drop(held);
    assert!(saves.await.unwrap().is_empty());
    let now = app.state.get_active_run(&app.thread_id).unwrap();
    assert_eq!((now.text.as_str(), now.saved_text.as_str()), ("Second half.", "First half."));
    assert_eq!((steps(&now), now.saved_tools), (vec!["t2".to_string(), "t3".into()], vec!["t1".to_string()]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_crash_at_any_moment_finds_each_word_once() {
    let app = app_on_disk().await;
    let run_id = app.state.begin_run(&app.thread_id, "scripted", "m").unwrap();
    let mut db = rusqlite::Connection::open(app.workspace.join("nb.sqlite")).unwrap();
    // What a crash right now would leave: how often it is in the conversation, and in the copy of the turn.
    let mut left = |word: &str| {
        let now = db.transaction().unwrap();
        let count = |sql: &str| now.query_row(sql, [format!("%\"text\":\"{word}%")], |row| row.get::<_, usize>(0)).unwrap();
        let copies = count("SELECT COUNT(*) FROM running_turns WHERE snapshot_json LIKE ?1");
        let saved = now.query_row("SELECT COUNT(*) FROM timeline_items WHERE content LIKE ?1", [format!("{word}%")], |row| row.get(0));
        (saved.unwrap(), copies)
    };
    for round in 0..40 {
        let word = format!("Part {round}.");
        app.hears(run_id, StreamEvent::TextDelta { text: word.clone() });
        app.state.save_running_turn(&app.thread_id, run_id);
        assert_eq!(left(&word), (0, 1));
        let unread = json!({ "id": nb_core::new_id("msg"), "sent_at": chrono::Utc::now() });
        app.state.active_runs.read().unwrap()[&app.thread_id].write().unwrap().unread = vec![serde_json::from_value(unread).unwrap()];
        let (state, thread, project) = (app.state.clone(), app.thread_id.clone(), app.project_id.clone());
        let reads = tokio::task::spawn_blocking(move || state.messages_read(&thread, &project, 1));
        let (state, thread) = (app.state.clone(), app.thread_id.clone());
        let copies = tokio::task::spawn_blocking(move || (0..10).for_each(|_| state.save_running_turn(&thread, run_id)));
        while !(reads.is_finished() && copies.is_finished()) {
            let (saved, copied): (usize, usize) = left(&word);
            assert_eq!(saved + copied, 1, "round {round}: {saved} in the conversation, {copied} in the copy");
        }
        assert_eq!((reads.await.unwrap().len(), left(&word)), (1, (1, 0)));
        copies.await.unwrap();
    }
}

#[tokio::test]
async fn a_turn_that_has_ended_leaves_no_copy_and_takes_none_of_the_next() {
    let app = app_on_disk().await;
    let copies = || app.state.store.list_running_turns().unwrap();
    for round in 0..60 {
        let run_id = app.state.begin_run(&app.thread_id, "scripted", "m").unwrap();
        app.hears(run_id, StreamEvent::TextDelta { text: "Half".into() });
        let (state, thread) = (app.state.clone(), app.thread_id.clone());
        let saves = tokio::task::spawn_blocking(move || (0..8).for_each(|_| state.save_running_turn(&thread, run_id)));
        app.until("it is saved", |_| !copies().is_empty()).await;
        app.state.stop_run(&app.thread_id).unwrap();
        saves.await.unwrap();
        assert!(copies().is_empty(), "round {round}");
    }

    // The end of a turn can take longer than the start of the next one.
    let earlier = app.state.begin_run(&app.thread_id, "scripted", "m").unwrap();
    app.state.end_run(&app.thread_id, earlier);
    let next = app.state.begin_run(&app.thread_id, "scripted", "m").unwrap();
    app.state.save_running_turn(&app.thread_id, next);
    app.state.forget_running_turn(&app.thread_id, earlier);
    assert_eq!(copies().len(), 1);
}

#[tokio::test]
async fn an_agent_that_waits_twice_gives_up_its_place_until_both_are_over() {
    let _alone = crate::governor::lock_for_test().await;
    let app = app().await;
    let lane = app.helper("Look").await.unwrap();
    let asker = "thr_waits_twice";
    let key = crate::governor::owner_key(None, Some(asker)).unwrap();
    let _place = crate::governor::acquire_new_process_for(true, Some(key.clone())).await;
    let wait = |secs: u64| {
        let ask = json!({ "lane_ids": [lane.id], "timeout_secs": secs, "caller_thread_id": asker });
        tokio::spawn(own_client().post(format!("{}/api/lanes/wait", app.base)).json(&ask).send())
    };
    let short = wait(1);
    app.until("it gives up its place", |_| crate::governor::is_owner_yielded(&key)).await;
    let long = wait(30);
    short.await.unwrap().unwrap();
    app.until("the other wait gives it up too", |_| crate::governor::is_owner_yielded(&key)).await;
    app.model.say("Seen.");
    long.await.unwrap().unwrap();
    assert!(!crate::governor::is_owner_yielded(&key));
}
