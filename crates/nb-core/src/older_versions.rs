//! The rule for changes to the database: after an update that failed, the version before is started again on a
//! file this one has used. So everything an older version knows stays as it was, and nothing new gets in the
//! way of what it writes. `testdata` holds the database of every release.
use crate::TimelineItem;
use crate::store::{PLACE, Store, tests::Folder};
use rusqlite::Connection;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn recorded(version: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("src/testdata/{version}.sql"))
}

/// The database of this version, as a new installation gets it.
fn of_this_version() -> String {
    let store = Store::open_in_memory().unwrap();
    store.finish_update().unwrap();
    let conn = store.connection();
    let statements: String = conn
        .query_row(
            "SELECT group_concat(sql || ';', char(10)) || char(10) || 'PRAGMA user_version = ' || user_version || ';' || char(10)
               FROM (SELECT sql FROM sqlite_schema WHERE sql IS NOT NULL
                      AND name NOT IN (SELECT name FROM pragma_table_list WHERE type = 'shadow') ORDER BY rowid), pragma_user_version",
            [],
            |r| r.get(0),
        )
        .unwrap();
    format!("-- An empty database of NB Code {}.\n{statements}", env!("CARGO_PKG_VERSION"))
}

#[derive(Debug, PartialEq)]
struct Part {
    table: String,
    /// Column, key, reference, index or trigger.
    name: String,
    definition: String,
    /// Every version makes these again when they are missing. Under the same name they must be the same.
    may_go: bool,
}

fn parts(conn: &Connection) -> Vec<Part> {
    conn.prepare(
        r#"WITH tables AS (SELECT name FROM pragma_table_list WHERE type = 'table' AND name NOT LIKE 'sqlite_%')
           SELECT t.name, c.name, c.type || iif(c."notnull", ' NOT NULL', '') || ' DEFAULT ' || ifnull(c.dflt_value, 'NULL') || ' KEY ' || c.pk, 0
             FROM tables t, pragma_table_info(t.name) c
           UNION ALL
           SELECT t.name, 'unique ' || (SELECT group_concat(name) FROM pragma_index_info(i.name)), iif(i.partial, 'partly', 'all'), 0
             FROM tables t, pragma_index_list(t.name) i WHERE i."unique"
           UNION ALL
           SELECT t.name, 'reference ' || f."from", f."table" || ' ON DELETE ' || f.on_delete, 0
             FROM tables t, pragma_foreign_key_list(t.name) f
           UNION ALL
           SELECT '', name, sql, 1 FROM sqlite_schema WHERE type IN ('index', 'trigger') AND sql IS NOT NULL OR sql LIKE 'CREATE VIRTUAL TABLE%'
           UNION ALL
           SELECT '', 'user_version', user_version || '', 0 FROM pragma_user_version WHERE user_version > 0"#,
    )
    .unwrap()
    .query_map([], |r| Ok(Part { table: r.get(0)?, name: r.get(1)?, definition: r.get(2)?, may_go: r.get(3)? }))
    .unwrap()
    .map(Result::unwrap)
    .collect()
}

/// What keeps a version that knows `old` from working on `conn`.
fn obstacles(old: &[Part], conn: &Connection) -> Vec<String> {
    let new = parts(conn);
    let known = |table: &str, name: &str| old.iter().any(|p| p.table == table && p.name == name);
    let mut found: Vec<String> = old
        .iter()
        .filter(|p| !new.contains(p) && !(p.may_go && !new.iter().any(|n| n.name == p.name)))
        .map(|p| format!("gone or changed: {} {} {}", p.table, p.name, p.definition))
        .collect();
    for part in new.iter().filter(|p| !old.contains(p)) {
        let (kind, columns) = part.name.split_once(' ').unwrap_or_default();
        let limits_old_columns = !columns.is_empty() && columns.split(',').all(|column| known(&part.table, column));
        let blocks_deleting = kind == "reference" && !part.definition.ends_with("CASCADE") && !part.definition.ends_with("SET NULL");
        if limits_old_columns || blocks_deleting {
            found.push(format!("in the way: {} {} {}", part.table, part.name, part.definition));
        }
    }
    // Then what an old version does. The same value everywhere makes every row refer to rows that exist.
    let tables: BTreeSet<&str> = old.iter().map(|p| p.table.as_str()).filter(|table| !table.is_empty()).collect();
    let mut steps = vec!["BEGIN".to_string(), "PRAGMA defer_foreign_keys = ON".into()];
    for table in &tables {
        let columns: Vec<&str> = old.iter().filter(|p| p.table == *table && !p.name.contains(' ')).map(|p| p.name.as_str()).collect();
        for row in ["901", "902"] {
            steps.push(format!("INSERT INTO {table} ({}) VALUES ({})", columns.join(", "), vec![row; columns.len()].join(", ")));
        }
    }
    steps.push("COMMIT".into());
    steps.extend(tables.iter().map(|table| format!("DELETE FROM {table}")));
    found.extend(steps.iter().filter_map(|step| Some(format!("{}: {step}", conn.execute_batch(step).err()?))));
    found
}

#[test]
fn older_versions_can_use_the_database_after_every_migration() {
    for file in std::fs::read_dir(recorded("x").parent().unwrap()).unwrap() {
        let file = file.unwrap().path();
        let folder = Folder::new();
        let path = folder.database(&std::fs::read_to_string(&file).unwrap());
        let old = parts(&Connection::open(&path).unwrap());
        for _ in 0..2 {
            Store::open(&path).unwrap().finish_update().unwrap();
            let conn = Connection::open(&path).unwrap();
            conn.pragma_update(None, "foreign_keys", "ON").unwrap();
            assert_eq!(obstacles(&old, &conn), [""; 0], "{} could not go on after an update to this version", file.display());
        }
    }
}

#[test]
fn a_change_that_stops_older_versions_is_noticed() {
    let database = of_this_version();
    let old = parts(&Connection::open_in_memory().and_then(|conn| conn.execute_batch(&database).map(|()| conn)).unwrap());
    let made_again = |columns: &str| {
        format!("DROP TABLE swarm_notes; CREATE TABLE swarm_notes (id TEXT PRIMARY KEY, topic TEXT NOT NULL, author TEXT NOT NULL, created_at TEXT NOT NULL,
                 project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE, caller TEXT NOT NULL DEFAULT '', verdict TEXT NOT NULL DEFAULT '',
                 reviewer TEXT NOT NULL DEFAULT '', review TEXT NOT NULL DEFAULT '', {columns})")
    };
    for (change, fits) in [
        ("", true),
        ("ALTER TABLE threads ADD COLUMN later TEXT", true),
        ("ALTER TABLE threads ADD COLUMN later INTEGER NOT NULL DEFAULT 0", true),
        ("ALTER TABLE threads ADD COLUMN later TEXT; CREATE UNIQUE INDEX later ON threads(later)", true),
        ("CREATE TABLE later (id TEXT PRIMARY KEY, thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE)", true),
        ("DROP INDEX idx_timeline_created", true),
        ("DROP INDEX idx_timeline_created; CREATE INDEX idx_timeline_created ON timeline_items(role)", false),
        ("CREATE TABLE later (id TEXT PRIMARY KEY, thread_id TEXT REFERENCES threads(id))", false),
        ("DROP TABLE swarm_notes", false),
        ("ALTER TABLE threads DROP COLUMN branch", false),
        ("ALTER TABLE threads RENAME COLUMN branch TO git_branch", false),
        ("CREATE UNIQUE INDEX later ON thought_queue(status)", false),
        ("CREATE TRIGGER later BEFORE INSERT ON threads BEGIN SELECT RAISE(ABORT, 'no'); END", false),
        ("PRAGMA user_version = 2", false),
        (&made_again("content TEXT NOT NULL"), true),
        (&made_again("content TEXT"), false),
        (&made_again("content TEXT NOT NULL DEFAULT ''"), false),
        (&made_again("content TEXT NOT NULL, later TEXT NOT NULL"), false),
        (&made_again("content TEXT NOT NULL, CHECK (topic <> author)"), false),
    ] {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(&format!("PRAGMA foreign_keys = ON; {database} {change}")).unwrap();
        let found = obstacles(&old, &conn);
        assert_eq!(found.is_empty(), fits, "{change}: {found:?}");
    }
}

/// `scripts/release.sh --prepare` sets NB_RECORD_DATABASE.
#[test]
fn the_database_of_this_version_is_recorded() {
    let file = recorded(env!("CARGO_PKG_VERSION"));
    if std::env::var_os("NB_RECORD_DATABASE").is_some() {
        std::fs::write(&file, of_this_version()).unwrap();
    }
    assert!(file.exists(), "later versions are tested against {}: scripts/release.sh --prepare writes it", file.display());
}

/// A database of 0.10.0 with two threads and no messages.
fn threads_of_0_10_0(folder: &Folder) -> PathBuf {
    let path = folder.database(&std::fs::read_to_string(recorded("0.10.0")).unwrap());
    Connection::open(&path)
        .unwrap()
        .execute_batch(
            "INSERT INTO projects (id, title, workspace_root, default_provider, default_model, default_effort, autonomy_policy, created_at, updated_at)
                 VALUES ('p', 'P', '/tmp/p', 'a', 'm', 'low', 'propose', '2026-12-01T00:00:00+00:00', '2026-12-01T00:00:00+00:00');
             INSERT INTO epochs (id, project_id, epoch_number, status, prefix_hash, created_at)
                 VALUES ('e', 'p', 1, 'active', '', '2026-12-01T00:00:00+00:00');
             INSERT INTO threads (id, project_id, title, provider_id, model, effort, created_at, updated_at)
                 VALUES ('t', 'p', 'T', 'a', 'm', 'low', '2026-12-01T00:00:00+00:00', '2026-12-01T00:00:00+00:00'),
                        ('other', 'p', 'O', 'a', 'm', 'low', '2026-12-01T00:00:00+00:00', '2026-12-01T00:00:00+00:00');",
        )
        .unwrap();
    path
}

fn time(second: u32) -> String {
    format!("2026-12-22T01:02:{second:02}.123456+00:00")
}

/// Saves messages the way 0.10.0 does.
fn save(path: &Path, thread: &str, messages: &[(&str, &str, u32)]) {
    let conn = Connection::open(path).unwrap();
    for (id, role, second) in messages {
        let sql = "INSERT INTO timeline_items (id, project_id, epoch_id, thread_id, role, content, tokens_in, cached_tokens, created_at)
                   VALUES (?1, 'p', 'e', ?2, ?3, ?1, 10, 90, ?4)";
        conn.execute(sql, [id, thread, role, &time(*second)]).unwrap();
    }
}

/// Saves a message the way this version does.
fn add(store: &Store, thread: &str, id: &str, role: &str, second: u32) {
    let any = store.list_thread_timeline(thread, 1).unwrap().remove(0);
    let created_at = crate::store::parse_dt(&time(second));
    store.append_timeline(&TimelineItem { id: id.into(), role: role.into(), tokens_in: 0, cached_tokens: 0, created_at, ..any }).unwrap();
}

fn order(store: &Store, thread: &str) -> Vec<String> {
    store.list_thread_timeline(thread, 20).unwrap().into_iter().map(|message| message.id).collect()
}

fn numbers(store: &Store, thread: &str) -> Vec<Option<i64>> {
    let sql = format!("SELECT place FROM timeline_items WHERE thread_id = ?1 ORDER BY {PLACE}");
    store.connection().prepare(&sql).unwrap().query_map([thread], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
}

/// All from one moment, and saved in the wrong order.
const ANSWERED: [(&str, &str, u32); 4] =
    [("answer", "assistant", 10), ("step", "tool", 10), ("thought", "reasoning", 10), ("question", "user", 10)];

#[test]
fn opening_leaves_earlier_messages_as_they_are_and_shows_them_in_order() {
    let folder = Folder::new();
    let path = threads_of_0_10_0(&folder);
    save(&path, "t", &ANSWERED);
    save(&path, "t", &[("earlier", "user", 5)]);
    let store = Store::open(&path).unwrap();
    assert_eq!(numbers(&store, "t"), [None; 5], "an update that goes through every message takes too long to start");
    let indexes = "SELECT COUNT(*) FROM sqlite_schema WHERE type = 'index' AND sql LIKE '%place%'";
    assert_eq!(store.connection().query_row(indexes, [], |r| r.get::<_, i64>(0)).unwrap(), 0, "and so does an index");

    let all = ["earlier", "question", "thought", "step", "answer"];
    assert_eq!(order(&store, "t"), all);
    let ids = |messages: Vec<TimelineItem>| messages.into_iter().map(|message| message.id).collect::<Vec<_>>();
    assert_eq!(ids(store.list_thread_timeline("t", 2).unwrap()), all[3..]);
    assert_eq!(ids(store.list_thread_timeline_before("t", "step", 2).unwrap()), all[1..3]);
    assert_eq!(ids(store.list_timeline("p", None, None, 9).unwrap()), all);
    assert_eq!(store.count_after_message("t", "thought").unwrap(), 1);
    let copy = store.fork_thread("t", Some("thought"), None).unwrap().0;
    assert_eq!(order(&store, &copy.id).len(), 3);
    assert_eq!(store.rewind_thread_timeline("t", Some("step"), chrono::Utc::now()).unwrap().0, 2);
    assert_eq!(order(&store, "t"), all[..3]);
}

#[test]
fn a_new_message_numbers_only_those_of_its_own_moment() {
    let folder = Folder::new();
    let path = threads_of_0_10_0(&folder);
    save(&path, "t", &[("earlier", "user", 5)]);
    save(&path, "t", &ANSWERED);
    save(&path, "other", &[("a", "user", 10)]);
    let store = Store::open(&path).unwrap();
    add(&store, "t", "later", "assistant", 11);
    assert_eq!(numbers(&store, "t"), [None, None, None, None, None, Some(1)], "a long conversation doesn't hold up a start");
    add(&store, "t", "same moment", "user", 10);
    assert_eq!(order(&store, "t"), ["earlier", "question", "thought", "step", "answer", "same moment", "later"]);
    assert_eq!(numbers(&store, "t"), [None, Some(1), Some(2), Some(3), Some(4), Some(5), Some(1)]);
    assert_eq!(numbers(&store, "other"), [None]);
}

/// The query of 0.10.0. There `seq` is the row, so a column with that name would be what it sorts by.
#[test]
fn after_going_back_0_10_0_shows_what_this_version_saved_in_order() {
    let folder = Folder::new();
    let path = threads_of_0_10_0(&folder);
    save(&path, "t", &[("question", "user", 1)]);
    let store = Store::open(&path).unwrap();
    let one = store.list_thread_timeline("t", 1).unwrap().remove(0);
    let at = |id: &str, role: &str| TimelineItem {
        id: id.into(),
        role: role.into(),
        created_at: crate::store::parse_dt(&time(2)),
        ..one.clone()
    };
    store
        .append_together(&[at("z thought", "reasoning"), at("y step", "tool"), at("x thought", "reasoning"), at("answer", "assistant")])
        .unwrap();
    store.finish_update().unwrap();
    let all = ["question", "z thought", "y step", "x thought", "answer"];
    assert_eq!(order(&store, "t"), all);
    let old = "SELECT id FROM (SELECT *, rowid AS seq FROM timeline_items WHERE thread_id = 't' AND lane_id IS NULL
                ORDER BY created_at DESC, seq DESC LIMIT 9) ORDER BY created_at ASC, seq ASC";
    let shown: Vec<String> = store.connection().prepare(old).unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
    assert_eq!(shown, all);
}

#[test]
fn earlier_messages_are_numbered_while_new_ones_are_written() {
    let folder = Folder::new();
    let path = threads_of_0_10_0(&folder);
    let threads: Vec<String> = (0..40).map(|n| format!("t{n}")).collect();
    for thread in &threads {
        let sql = "INSERT INTO threads (id, project_id, title, provider_id, model, effort, created_at, updated_at)
                   SELECT ?1, project_id, title, provider_id, model, effort, created_at, updated_at FROM threads WHERE id = 't'";
        Connection::open(&path).unwrap().execute(sql, [thread]).unwrap();
        let ids = ANSWERED.map(|(id, role, second)| (format!("{thread} {id}"), role, second));
        save(&path, thread, &ids.each_ref().map(|(id, role, second)| (id.as_str(), *role, *second)));
    }
    let store = Store::open(&path).unwrap();
    std::thread::scope(|scope| {
        let updating = scope.spawn(|| store.finish_update().unwrap());
        // From the other end, so some are written to before their turn and some after it.
        for second in [10, 11] {
            for thread in threads.iter().rev() {
                add(&store, thread, &format!("{thread} new {second}"), "user", second);
            }
        }
        updating.join().unwrap();
    });
    for thread in &threads {
        let expected = ["question", "thought", "step", "answer", "new 10", "new 11"].map(|id| format!("{thread} {id}"));
        assert_eq!(order(&store, thread), expected);
        assert_eq!(numbers(&store, thread), [1, 2, 3, 4, 5, 1].map(Some), "{thread}");
        assert_eq!(store.thread_usage(thread).unwrap().1, 400, "what was cached is counted once");
    }
    let changes = store.connection().total_changes();
    store.finish_update().unwrap();
    assert_eq!(store.connection().total_changes(), changes, "there is nothing left to do");
}

#[test]
fn messages_get_their_places_after_an_update_and_after_going_back() {
    let folder = Folder::new();
    let path = threads_of_0_10_0(&folder);
    let old = parts(&Connection::open(&path).unwrap());
    save(&path, "t", &ANSWERED);
    save(&path, "t", &[("earlier", "user", 5)]);
    Store::open(&path).unwrap().finish_update().unwrap();

    save(&path, "t", &[("next answer", "assistant", 20), ("between", "user", 7), ("same moment", "user", 10)]);
    let store = Store::open(&path).unwrap();
    let all = ["earlier", "between", "question", "thought", "step", "answer", "same moment", "next answer"];
    assert_eq!(order(&store, "t"), all);
    assert_eq!(numbers(&store, "t").iter().filter(|number| number.is_none()).count(), 3);
    store.finish_update().unwrap();
    assert_eq!(order(&store, "t"), all);
    assert_eq!(numbers(&store, "t"), [1, 1, 1, 2, 3, 4, 5, 1].map(Some));
    let conn = Connection::open(&path).unwrap();
    conn.pragma_update(None, "foreign_keys", "ON").unwrap();
    assert_eq!(obstacles(&old, &conn), [""; 0]);
}

/// A database of 0.15.0 (before `stopped_by_person` existed) with one project and one epoch.
fn db_of_0_15_0(folder: &Folder) -> PathBuf {
    let path = folder.database(&std::fs::read_to_string(recorded("0.15.0")).unwrap());
    Connection::open(&path)
        .unwrap()
        .execute_batch(
            "INSERT INTO projects (id, title, workspace_root, default_provider, default_model, default_effort, autonomy_policy, created_at, updated_at)
                 VALUES ('p', 'P', '/tmp/p', 'a', 'm', 'low', 'propose', '2026-12-01T00:00:00+00:00', '2026-12-01T00:00:00+00:00');
             INSERT INTO epochs (id, project_id, epoch_number, status, prefix_hash, created_at)
                 VALUES ('e', 'p', 1, 'active', '', '2026-12-01T00:00:00+00:00');",
        )
        .unwrap();
    path
}

fn add_0_15_0_thread(conn: &Connection, id: &str) {
    conn.execute(
        "INSERT INTO threads (id, project_id, title, provider_id, model, effort, created_at, updated_at)
         VALUES (?1, 'p', ?1, 'a', 'm', 'low', '2026-12-01T00:00:00+00:00', '2026-12-01T00:00:00+00:00')",
        [id],
    )
    .unwrap();
}

fn add_0_15_0_message(conn: &Connection, id: &str, thread: &str, lane: Option<&str>, role: &str, metadata: &str, second: u32) {
    conn.execute(
        "INSERT INTO timeline_items (id, project_id, epoch_id, thread_id, lane_id, role, content, metadata_json, created_at)
         VALUES (?1, 'p', 'e', ?2, ?3, ?4, ?1, ?5, ?6)",
        rusqlite::params![id, thread, lane, role, metadata, time(second)],
    )
    .unwrap();
}

#[test]
fn pre_update_stopped_chat_is_marked_stopped_by_person() {
    let folder = Folder::new();
    let path = db_of_0_15_0(&folder);
    let conn = Connection::open(&path).unwrap();
    for id in
        ["missing", "null_by", "unclear_by", "followed_by_receipt", "followed_by_lane", "bad_json", "empty", "string_true", "stopped_false"]
    {
        add_0_15_0_thread(&conn, id);
    }
    add_0_15_0_message(&conn, "m1", "missing", None, "user", "{}", 1);
    add_0_15_0_message(&conn, "m2", "missing", None, "assistant", r#"{"stopped_by_user":true}"#, 2);
    add_0_15_0_message(&conn, "m3", "null_by", None, "assistant", r#"{"stopped_by_user":true,"stopped_by":null}"#, 2);
    add_0_15_0_message(&conn, "m4", "unclear_by", None, "assistant", r#"{"stopped_by_user":true,"stopped_by":"other"}"#, 2);
    add_0_15_0_message(&conn, "m5", "followed_by_receipt", None, "assistant", r#"{"stopped_by_user":true}"#, 2);
    add_0_15_0_message(&conn, "m6", "followed_by_receipt", None, "receipt", "{}", 3);
    add_0_15_0_message(&conn, "m7", "followed_by_lane", None, "assistant", r#"{"stopped_by_user":true}"#, 2);
    add_0_15_0_message(&conn, "m8", "followed_by_lane", Some("lane_1"), "assistant", "{}", 3);
    add_0_15_0_message(&conn, "m9", "bad_json", None, "assistant", "{not json", 2);
    add_0_15_0_message(&conn, "m10", "string_true", None, "assistant", r#"{"stopped_by_user":"true"}"#, 2);
    add_0_15_0_message(&conn, "m11", "stopped_false", None, "assistant", r#"{"stopped_by_user":false}"#, 2);
    drop(conn);

    let store = Store::open(&path).unwrap();
    for id in ["missing", "null_by", "unclear_by", "followed_by_receipt", "followed_by_lane"] {
        assert!(store.is_stopped_by_person(id).unwrap(), "{id} should be marked stopped");
    }
    for id in ["bad_json", "empty", "string_true", "stopped_false"] {
        assert!(!store.is_stopped_by_person(id).unwrap(), "{id} should not be marked stopped");
    }
}

#[test]
fn chat_stopped_earlier_then_resumed_is_not_marked_stopped() {
    let folder = Folder::new();
    let path = db_of_0_15_0(&folder);
    let conn = Connection::open(&path).unwrap();
    add_0_15_0_thread(&conn, "resumed_user");
    add_0_15_0_message(&conn, "u1", "resumed_user", None, "assistant", r#"{"stopped_by_user":true}"#, 1);
    add_0_15_0_message(&conn, "u2", "resumed_user", None, "user", "{}", 2);
    add_0_15_0_thread(&conn, "resumed_assistant");
    add_0_15_0_message(&conn, "a1", "resumed_assistant", None, "assistant", r#"{"stopped_by_user":true}"#, 1);
    add_0_15_0_message(&conn, "a2", "resumed_assistant", None, "assistant", "{}", 2);
    drop(conn);

    let store = Store::open(&path).unwrap();
    assert!(!store.is_stopped_by_person("resumed_user").unwrap());
    assert!(!store.is_stopped_by_person("resumed_assistant").unwrap());
}

#[test]
fn chat_stopped_by_leader_is_not_marked_stopped_by_person() {
    let folder = Folder::new();
    let path = db_of_0_15_0(&folder);
    let conn = Connection::open(&path).unwrap();
    add_0_15_0_thread(&conn, "by_leader");
    add_0_15_0_message(&conn, "l1", "by_leader", None, "assistant", r#"{"stopped_by_user":true,"stopped_by":"leader"}"#, 1);
    add_0_15_0_thread(&conn, "by_leader_user");
    add_0_15_0_message(&conn, "l2", "by_leader_user", None, "user", r#"{"stopped_by_user":true,"stopped_by":"leader"}"#, 1);
    drop(conn);

    let store = Store::open(&path).unwrap();
    assert!(!store.is_stopped_by_person("by_leader").unwrap());
    assert!(!store.is_stopped_by_person("by_leader_user").unwrap());
}

#[test]
fn a_copy_from_before_its_branch_was_noted_gets_it_from_its_chat_or_helper() {
    let folder = Folder::new();
    let path = db_of_0_15_0(&folder);
    let conn = Connection::open(&path).unwrap();
    add_0_15_0_thread(&conn, "t");
    conn.execute_batch(
        "UPDATE threads SET worktree_path = '/tmp/chat', branch = 'nb/chat' WHERE id = 't';
         INSERT INTO subagent_lanes (id, project_id, parent_epoch_id, parent_thread_id, agent_role, title, prompt, provider_id, model, effort, status,
                                     worktree_path, branch, created_at, updated_at)
             VALUES ('l', 'p', 'e', 't', 'builder', 'L', 'x', 'a', 'm', 'low', 'completed', '/tmp/helper', 'nb/helper',
                     '2026-12-01T00:00:00+00:00', '2026-12-01T00:00:00+00:00');
         INSERT INTO outside_copies (root, project_id) VALUES ('/tmp/chat', 'p'), ('/tmp/helper', 'p'), ('/tmp/gone', 'p');",
    )
    .unwrap();
    drop(conn);

    let store = Store::open(&path).unwrap();
    for (branch, copies) in [("nb/chat", vec!["/tmp/chat"]), ("nb/helper", vec!["/tmp/helper"]), ("nb/other", vec![])] {
        assert_eq!(store.outside_copies_of_branch("p", branch).unwrap(), copies, "{branch}");
    }
}

#[test]
fn stopped_by_person_migration_runs_only_once() {
    let folder = Folder::new();
    let path = db_of_0_15_0(&folder);
    let conn = Connection::open(&path).unwrap();
    add_0_15_0_thread(&conn, "t");
    add_0_15_0_message(&conn, "m1", "t", None, "assistant", r#"{"stopped_by_user":true}"#, 1);
    drop(conn);

    let store = Store::open(&path).unwrap();
    assert!(store.is_stopped_by_person("t").unwrap());
    assert!(store.set_stopped_by_person("t", false).unwrap());
    drop(store);

    let reopened = Store::open(&path).unwrap();
    assert!(!reopened.is_stopped_by_person("t").unwrap(), "second open must not re-mark a resumed chat");
}

#[test]
fn stopped_by_person_migration_uses_index_and_stays_fast_on_1500_threads() {
    let folder = Folder::new();
    let path = db_of_0_15_0(&folder);
    let mut conn = Connection::open(&path).unwrap();
    let tx = conn.transaction().unwrap();
    {
        let mut ins_thread = tx
            .prepare(
                "INSERT INTO threads (id, project_id, title, provider_id, model, effort, created_at, updated_at)
                 VALUES (?1, 'p', ?1, 'a', 'm', 'low', '2026-12-01T00:00:00+00:00', '2026-12-01T00:00:00+00:00')",
            )
            .unwrap();
        let mut ins_msg = tx
            .prepare(
                "INSERT INTO timeline_items (id, project_id, epoch_id, thread_id, role, content, metadata_json, created_at)
                 VALUES (?1, 'p', 'e', ?2, ?3, ?1, ?4, ?5)",
            )
            .unwrap();
        for i in 0..1500 {
            let tid = format!("t_{i}");
            ins_thread.execute([&tid]).unwrap();
            for j in 0..20u32 {
                let role = if j % 2 == 0 { "user" } else { "assistant" };
                let meta = match (i % 10, j) {
                    (0, 19) => r#"{"stopped_by_user":true}"#,
                    (1, 19) => r#"{"stopped_by_user":true,"stopped_by":"leader"}"#,
                    (2, 10) => r#"{"stopped_by_user":true}"#,
                    _ => "{}",
                };
                ins_msg.execute(rusqlite::params![format!("m_{i}_{j}"), &tid, role, meta, time(j)]).unwrap();
            }
        }
    }
    tx.commit().unwrap();
    drop(conn);

    let start = std::time::Instant::now();
    let store = Store::open(&path).unwrap();
    let elapsed = start.elapsed();

    let marked: i64 = store.connection().query_row("SELECT COUNT(*) FROM threads WHERE stopped_by_person = 1", [], |r| r.get(0)).unwrap();
    assert_eq!(marked, 150);

    let sql = format!("EXPLAIN QUERY PLAN {}", crate::store::stopped_by_person_backfill_sql());
    let plan: Vec<String> = store.connection().prepare(&sql).unwrap().query_map([], |r| r.get(3)).unwrap().map(Result::unwrap).collect();
    eprintln!("1500-thread migration (30k msgs): {elapsed:?} | plan: {plan:?}");
    assert!(plan.iter().any(|line| line.contains("idx_timeline_thread")), "{plan:?}");
    assert!(!plan.iter().any(|line| line.contains("SCAN timeline_items")), "{plan:?}");
    let subqueries = plan.iter().filter(|line| line.contains("CORRELATED SCALAR SUBQUERY")).count();
    assert_eq!(subqueries, 1, "MATERIALIZED CTE should evaluate the last-message subquery once: {plan:?}");
}
