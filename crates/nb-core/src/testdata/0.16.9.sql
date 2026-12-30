-- An empty database of NB Code 0.16.9.
CREATE TABLE automations (
        id TEXT PRIMARY KEY,
        project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        body TEXT NOT NULL,
        created_at TEXT NOT NULL
    );
CREATE TABLE automation_events (
        automation_id TEXT NOT NULL REFERENCES automations(id) ON DELETE CASCADE,
        key TEXT NOT NULL,
        status TEXT NOT NULL,
        body TEXT,
        started_at TEXT,
        PRIMARY KEY (automation_id, key)
    );
CREATE TABLE automation_watches (
        automation_id TEXT PRIMARY KEY REFERENCES automations(id) ON DELETE CASCADE,
        body TEXT NOT NULL
    );
CREATE TABLE automation_addresses (
        automation_id TEXT PRIMARY KEY REFERENCES automations(id) ON DELETE CASCADE,
        token TEXT NOT NULL UNIQUE,
        secret TEXT NOT NULL
    );
CREATE TABLE running_turns (
        thread_id TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
        snapshot_json TEXT NOT NULL
    );
CREATE TABLE goals (
        thread_id TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
        body TEXT NOT NULL
    );
CREATE TABLE project_loops (
        id TEXT PRIMARY KEY,
        project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        revision INTEGER NOT NULL DEFAULT 0,
        active INTEGER NOT NULL,
        body TEXT NOT NULL
    );
CREATE INDEX project_loops_by_project ON project_loops(project_id);
CREATE INDEX project_loops_active ON project_loops(active) WHERE active = 1;
CREATE TABLE retries (
        id TEXT PRIMARY KEY,
        thread_id TEXT REFERENCES threads(id) ON DELETE CASCADE,
        lane_id TEXT REFERENCES subagent_lanes(id) ON DELETE CASCADE,
        at_ms INTEGER,
        body TEXT NOT NULL
    );
CREATE TABLE thread_plans (
        id TEXT PRIMARY KEY,
        thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
        project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        timeline_item_id TEXT,
        title TEXT NOT NULL,
        summary TEXT NOT NULL DEFAULT '',
        steps_json TEXT NOT NULL DEFAULT '[]',
        checks_json TEXT NOT NULL DEFAULT '[]',
        open_questions_json TEXT NOT NULL DEFAULT '[]',
        state TEXT NOT NULL DEFAULT 'draft',
        revision_feedback TEXT,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL
    );
CREATE INDEX idx_thread_plans_thread ON thread_plans(thread_id, updated_at DESC);
CREATE TABLE comparison_arenas (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    source_thread_id TEXT REFERENCES threads(id) ON DELETE SET NULL,
    prompt TEXT NOT NULL,
    base_branch TEXT NOT NULL DEFAULT '',
    base_sha TEXT NOT NULL DEFAULT '',
    base_tree TEXT NOT NULL DEFAULT '',
    verify_cmd TEXT,
    winner_thread_id TEXT,
    status TEXT NOT NULL DEFAULT 'running',
    merged_commit TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX idx_comparison_arenas_project ON comparison_arenas(project_id, created_at DESC);
CREATE TABLE arena_candidates (
    arena_id TEXT NOT NULL REFERENCES comparison_arenas(id) ON DELETE CASCADE,
    thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    provider_id TEXT NOT NULL,
    model TEXT NOT NULL,
    effort TEXT NOT NULL DEFAULT '',
    position INTEGER NOT NULL DEFAULT 0,
    check_status TEXT NOT NULL DEFAULT 'none',
    check_exit_code INTEGER,
    check_output TEXT NOT NULL DEFAULT '',
    check_duration_ms INTEGER,
    started_at TEXT NOT NULL,
    finished_at TEXT,
    outcome TEXT NOT NULL DEFAULT 'pending',
    PRIMARY KEY (arena_id, thread_id)
);
CREATE INDEX idx_arena_candidates_thread ON arena_candidates(thread_id);
CREATE TABLE sent_once (
        name TEXT PRIMARY KEY,
        at_ms INTEGER NOT NULL,
        status INTEGER
    );
CREATE TABLE stashed_drafts (
        id TEXT PRIMARY KEY,
        thread_id TEXT,
        draft TEXT NOT NULL,
        created_at TEXT NOT NULL
    );
CREATE TABLE thread_pull_requests (
        thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
        url TEXT NOT NULL,
        body TEXT NOT NULL,
        created_at TEXT NOT NULL,
        PRIMARY KEY (thread_id, url)
    );
CREATE TABLE code_host_accounts (
        repository TEXT PRIMARY KEY,
        login TEXT NOT NULL
    );
CREATE TABLE code_reviews (
        id TEXT PRIMARY KEY,
        project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        thread_id TEXT REFERENCES threads(id) ON DELETE CASCADE,
        target_kind TEXT NOT NULL,
        target_ref TEXT NOT NULL DEFAULT '',
        head_sha TEXT NOT NULL DEFAULT '',
        status TEXT NOT NULL DEFAULT 'completed',
        summary TEXT NOT NULL DEFAULT '',
        filtered_nits INTEGER NOT NULL DEFAULT 0,
        left_out INTEGER NOT NULL DEFAULT 0,
        model TEXT NOT NULL DEFAULT '',
        error TEXT,
        created_at TEXT NOT NULL
    );
CREATE INDEX idx_code_reviews_project ON code_reviews(project_id, created_at);
CREATE TABLE review_findings (
        id TEXT PRIMARY KEY,
        review_id TEXT NOT NULL,
        project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        head_sha TEXT NOT NULL DEFAULT '',
        fingerprint TEXT NOT NULL,
        file TEXT NOT NULL,
        start_line INTEGER NOT NULL,
        end_line INTEGER NOT NULL,
        severity TEXT NOT NULL,
        category TEXT NOT NULL,
        confidence REAL NOT NULL DEFAULT 0.85,
        title TEXT NOT NULL,
        explanation TEXT NOT NULL,
        suggested_patch TEXT,
        status TEXT NOT NULL DEFAULT 'open',
        pr_url TEXT,
        posted_at TEXT,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL
    );
CREATE INDEX idx_review_findings_project ON review_findings(project_id, status);
CREATE UNIQUE INDEX idx_review_findings_dedup ON review_findings(project_id, head_sha, file, start_line, fingerprint);
CREATE TABLE code_review_findings (
        review_id TEXT NOT NULL REFERENCES code_reviews(id) ON DELETE CASCADE,
        finding_id TEXT NOT NULL REFERENCES review_findings(id) ON DELETE CASCADE,
        PRIMARY KEY (review_id, finding_id)
    ) WITHOUT ROWID;
CREATE INDEX idx_code_review_findings_finding ON code_review_findings(finding_id);
CREATE TABLE project_review_settings (
        project_id TEXT PRIMARY KEY REFERENCES projects(id) ON DELETE CASCADE,
        auto_review_before_pr INTEGER NOT NULL DEFAULT 0,
        updated_at TEXT NOT NULL
    , reviewer TEXT);
CREATE TABLE agreed_commands (
        project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        digest TEXT NOT NULL,
        command TEXT NOT NULL,
        created_at TEXT NOT NULL,
        PRIMARY KEY (project_id, digest)
    );
CREATE TABLE action_runs (
        id TEXT PRIMARY KEY,
        project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        thread_id TEXT REFERENCES threads(id) ON DELETE CASCADE,
        body TEXT NOT NULL
    );
CREATE TABLE outside_copies (
        root TEXT PRIMARY KEY,
        project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE
    , changed_at TEXT NOT NULL DEFAULT '', whose TEXT NOT NULL DEFAULT '', branch TEXT NOT NULL DEFAULT '');
CREATE TABLE outside_commands_allowed (
        root TEXT PRIMARY KEY,
        until TEXT
    );
CREATE TABLE crew (
        id TEXT PRIMARY KEY,
        body TEXT NOT NULL,
        created_at TEXT NOT NULL
    );
CREATE TABLE crew_drafts (
        id TEXT PRIMARY KEY,
        body TEXT NOT NULL,
        created_at TEXT NOT NULL
    );
CREATE TABLE crew_sent_away (job TEXT PRIMARY KEY);
CREATE TABLE lessons (
        id TEXT PRIMARY KEY,
        project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        crew_id TEXT NOT NULL,
        body TEXT NOT NULL,
        helped INTEGER NOT NULL DEFAULT 0,
        hurt INTEGER NOT NULL DEFAULT 0,
        created_at TEXT NOT NULL
    );
CREATE INDEX idx_lessons ON lessons(crew_id, project_id);
CREATE TABLE memories (
        id TEXT PRIMARY KEY,
        scope TEXT NOT NULL,
        project_id TEXT REFERENCES projects(id) ON DELETE CASCADE,
        kind TEXT NOT NULL,
        title TEXT NOT NULL,
        content TEXT NOT NULL,
        globs TEXT,
        source_thread_id TEXT,
        pinned INTEGER NOT NULL DEFAULT 0,
        status TEXT NOT NULL DEFAULT 'active',
        helped_count INTEGER NOT NULL DEFAULT 0,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        by_agent INTEGER NOT NULL DEFAULT 0
    );
CREATE INDEX idx_memories_scope_project ON memories(scope, project_id, status);
CREATE TABLE swarm_announce (
        id TEXT PRIMARY KEY,
        project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        author TEXT NOT NULL,
        kind TEXT NOT NULL DEFAULT 'milestone',
        message TEXT NOT NULL,
        created_at TEXT NOT NULL
    );
CREATE INDEX idx_swarm_announce_proj ON swarm_announce(project_id, created_at DESC);
CREATE TABLE swarm_claims (
        id TEXT PRIMARY KEY,
        project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        scope TEXT NOT NULL,
        owner TEXT NOT NULL,
        lane_id TEXT,
        note TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        caller TEXT NOT NULL,
        expires_at TEXT NOT NULL
    );
CREATE INDEX idx_swarm_claims_proj ON swarm_claims(project_id, updated_at DESC);
CREATE TABLE swarm_notes (
        id TEXT PRIMARY KEY,
        project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        topic TEXT NOT NULL,
        author TEXT NOT NULL,
        content TEXT NOT NULL,
        created_at TEXT NOT NULL,
        caller TEXT NOT NULL DEFAULT '',
        verdict TEXT NOT NULL DEFAULT '',
        reviewer TEXT NOT NULL DEFAULT '',
        review TEXT NOT NULL DEFAULT ''
    );
CREATE INDEX idx_swarm_notes_proj ON swarm_notes(project_id, topic, created_at DESC);
CREATE TABLE swarm_subtasks (
        id TEXT PRIMARY KEY,
        project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        parent_scope TEXT NOT NULL DEFAULT '',
        title TEXT NOT NULL,
        assignee TEXT,
        lane_id TEXT,
        status TEXT NOT NULL DEFAULT 'open',
        priority INTEGER NOT NULL DEFAULT 2,
        depends_on TEXT NOT NULL DEFAULT '',
        verify_cmd TEXT NOT NULL DEFAULT '',
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        caller TEXT NOT NULL DEFAULT '',
        expires_at TEXT NOT NULL DEFAULT ''
    );
CREATE INDEX idx_swarm_subtasks_proj ON swarm_subtasks(project_id, status, priority, created_at);
CREATE TABLE swarm_landed (
        id TEXT PRIMARY KEY,
        project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        author TEXT NOT NULL,
        lane_id TEXT,
        commit_sha TEXT NOT NULL DEFAULT '',
        files_json TEXT NOT NULL DEFAULT '[]',
        summary TEXT NOT NULL,
        verified INTEGER NOT NULL DEFAULT 0,
        created_at TEXT NOT NULL,
        caller TEXT NOT NULL DEFAULT '',
        verdict TEXT NOT NULL DEFAULT '',
        reviewer TEXT NOT NULL DEFAULT '',
        review TEXT NOT NULL DEFAULT ''
    );
CREATE INDEX idx_swarm_landed_proj ON swarm_landed(project_id, created_at DESC);
CREATE TABLE undone_parts (
        id TEXT PRIMARY KEY,
        project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        thread_id TEXT REFERENCES threads(id) ON DELETE CASCADE,
        path TEXT NOT NULL,
        patch TEXT NOT NULL,
        staged INTEGER NOT NULL,
        left_as TEXT NOT NULL
    );
CREATE INDEX undone_parts_of ON undone_parts (project_id, thread_id);
CREATE TABLE projects (
                id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                workspace_root TEXT NOT NULL UNIQUE,
                default_provider TEXT NOT NULL,
                default_model TEXT NOT NULL,
                default_effort TEXT NOT NULL,
                autonomy_policy TEXT NOT NULL,
                master_enabled INTEGER NOT NULL DEFAULT 0,
                pinned INTEGER NOT NULL DEFAULT 0,
                group_name TEXT,
                obsidian_note TEXT,
                sweep_interval_secs INTEGER NOT NULL DEFAULT 1800,
                imported_from_t3 INTEGER NOT NULL DEFAULT 0,
                active_epoch_id TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            , archived INTEGER NOT NULL DEFAULT 0, profile_id TEXT, icon_path TEXT, sandbox_mode TEXT NOT NULL DEFAULT 'off', sandbox_ports TEXT NOT NULL DEFAULT '[]', default_execution_env TEXT);
CREATE TABLE threads (
                id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                kind TEXT NOT NULL DEFAULT 'task',
                title TEXT NOT NULL,
                status TEXT NOT NULL DEFAULT 'active',
                provider_id TEXT NOT NULL,
                model TEXT NOT NULL,
                effort TEXT NOT NULL,
                active_epoch_id TEXT,
                worktree_path TEXT,
                branch TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            , target_host TEXT NOT NULL DEFAULT 'mac', provider_session_id TEXT, provider_session_driver TEXT, worktree_base_branch TEXT, context_window_override INTEGER, pinned_rank INTEGER, snoozed_until TEXT, woke_at TEXT, named_by TEXT, unread TEXT, unread_detail TEXT, mode TEXT NOT NULL DEFAULT 'build', speed TEXT NOT NULL DEFAULT '', agent_mode TEXT NOT NULL DEFAULT '', runs_on TEXT NOT NULL DEFAULT '', execution_env TEXT, led_by TEXT, leader_knows TEXT NOT NULL DEFAULT '', sandbox_mode TEXT, from_outside INTEGER NOT NULL DEFAULT 0, stopped_by_person INTEGER NOT NULL DEFAULT 0, about_a_fork INTEGER NOT NULL DEFAULT 0);
CREATE INDEX idx_threads_project ON threads(project_id, kind, updated_at);
CREATE TABLE epochs (
                id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                epoch_number INTEGER NOT NULL,
                status TEXT NOT NULL,
                token_estimate INTEGER NOT NULL DEFAULT 0,
                prefix_hash TEXT NOT NULL DEFAULT '',
                summary_card TEXT,
                created_at TEXT NOT NULL,
                compacted_at TEXT
            );
CREATE INDEX idx_epochs_project ON epochs(project_id, epoch_number);
CREATE TABLE timeline_items (
                id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                epoch_id TEXT NOT NULL REFERENCES epochs(id) ON DELETE CASCADE,
                thread_id TEXT,
                lane_id TEXT,
                role TEXT NOT NULL,
                content TEXT NOT NULL,
                metadata_json TEXT NOT NULL DEFAULT '{}',
                tokens_in INTEGER NOT NULL DEFAULT 0,
                tokens_out INTEGER NOT NULL DEFAULT 0,
                cached_tokens INTEGER NOT NULL DEFAULT 0,
                provider_id TEXT,
                model TEXT,
                node TEXT,
                latency_ms INTEGER,
                created_at TEXT NOT NULL
            , place INTEGER);
CREATE INDEX idx_timeline_project ON timeline_items(project_id, created_at);
CREATE INDEX idx_timeline_epoch ON timeline_items(epoch_id, created_at);
CREATE INDEX idx_timeline_lane ON timeline_items(lane_id, created_at);
CREATE TABLE findings (
                id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                source TEXT NOT NULL,
                severity TEXT NOT NULL,
                title TEXT NOT NULL,
                detail TEXT NOT NULL,
                suggested_role TEXT NOT NULL,
                suggested_prompt TEXT NOT NULL,
                status TEXT NOT NULL,
                lane_id TEXT,
                created_at TEXT NOT NULL
            );
CREATE INDEX idx_findings_project ON findings(project_id, status, created_at);
CREATE TABLE subagent_lanes (
                id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                parent_epoch_id TEXT NOT NULL,
                parent_thread_id TEXT,
                parent_lane_id TEXT,
                depth INTEGER NOT NULL DEFAULT 0,
                agent_role TEXT NOT NULL,
                title TEXT NOT NULL,
                prompt TEXT NOT NULL,
                provider_id TEXT NOT NULL,
                model TEXT NOT NULL,
                effort TEXT NOT NULL,
                worktree_path TEXT,
                branch TEXT,
                status TEXT NOT NULL,
                activity_detail TEXT,
                gates_json TEXT NOT NULL DEFAULT '[]',
                receipt_json TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            , crew_id TEXT, session_id TEXT, session_driver TEXT, start_commit TEXT, start_tree TEXT, proven_tree TEXT, own_folder TEXT, own_branch TEXT, by_agent INTEGER NOT NULL DEFAULT 0, auto_route INTEGER);
CREATE INDEX idx_lanes_project ON subagent_lanes(project_id, created_at);
CREATE TABLE action_journal (
                action_id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL,
                lane_id TEXT,
                tool_name TEXT NOT NULL,
                canonical_args_json TEXT NOT NULL,
                observation_digest TEXT,
                call_digest TEXT NOT NULL,
                state TEXT NOT NULL,
                result_summary TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
CREATE TABLE master_boards (
                project_id TEXT PRIMARY KEY REFERENCES projects(id) ON DELETE CASCADE,
                focus TEXT NOT NULL DEFAULT '',
                thoughts_json TEXT NOT NULL DEFAULT '[]',
                next_up_json TEXT NOT NULL DEFAULT '[]',
                learned_json TEXT NOT NULL DEFAULT '[]',
                updated_at TEXT NOT NULL
            );
CREATE TABLE thought_queue (
                id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                thread_id TEXT NOT NULL,
                content TEXT NOT NULL,
                status TEXT NOT NULL DEFAULT 'queued',
                created_at TEXT NOT NULL
            );
CREATE INDEX idx_thought_queue ON thought_queue(project_id, thread_id, status, created_at);
CREATE INDEX idx_journal_digest ON action_journal(call_digest, state);
CREATE TABLE approvals (
                id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL,
                thread_id TEXT,
                lane_id TEXT,
                tool_name TEXT NOT NULL,
                canonical_args_json TEXT NOT NULL,
                observation_digest TEXT,
                call_digest TEXT NOT NULL,
                reason TEXT NOT NULL,
                status TEXT NOT NULL,
                created_at TEXT NOT NULL,
                decided_at TEXT
            );
CREATE INDEX idx_approvals_status ON approvals(status, created_at);
CREATE TABLE training_records (
                id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL,
                epoch_id TEXT NOT NULL,
                lane_id TEXT,
                provenance TEXT NOT NULL,
                provider_id TEXT NOT NULL,
                model TEXT NOT NULL,
                outcome TEXT,
                shard_path TEXT,
                synced_to_drive INTEGER NOT NULL DEFAULT 0,
                payload_json TEXT NOT NULL,
                created_at TEXT NOT NULL
            );
CREATE INDEX idx_training_sync ON training_records(synced_to_drive, created_at);
CREATE TABLE project_checkouts (
                id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                host TEXT NOT NULL,
                workspace_root TEXT NOT NULL,
                role TEXT NOT NULL DEFAULT 'mirror',
                git_remote TEXT,
                branch TEXT,
                dirty_files INTEGER NOT NULL DEFAULT 0,
                last_commit_ago TEXT,
                last_seen_at TEXT NOT NULL,
                UNIQUE(project_id, host, workspace_root)
            );
CREATE INDEX idx_checkouts_project ON project_checkouts(project_id, host);
CREATE TABLE team_presence (
                peer_id TEXT NOT NULL,
                repo_slug TEXT NOT NULL,
                member_name TEXT NOT NULL,
                member_color TEXT NOT NULL,
                branch TEXT NOT NULL,
                base_sha TEXT NOT NULL,
                behind_count INTEGER NOT NULL DEFAULT 0,
                status TEXT NOT NULL DEFAULT 'idle',
                active_intent TEXT NOT NULL DEFAULT '',
                engine_label TEXT NOT NULL DEFAULT 'Own Frontier Seat',
                is_local INTEGER NOT NULL DEFAULT 0,
                updated_at TEXT NOT NULL,
                PRIMARY KEY (peer_id, repo_slug)
            );
CREATE INDEX idx_team_presence_repo ON team_presence(repo_slug, updated_at);
CREATE TABLE team_leases (
                id TEXT PRIMARY KEY,
                peer_id TEXT NOT NULL,
                member_name TEXT NOT NULL,
                member_color TEXT NOT NULL,
                repo_slug TEXT NOT NULL,
                branch TEXT NOT NULL,
                file_paths_json TEXT NOT NULL DEFAULT '[]',
                symbols_json TEXT NOT NULL DEFAULT '[]',
                intent TEXT NOT NULL DEFAULT '',
                lane_id TEXT,
                is_local INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL,
                expires_at TEXT NOT NULL
            );
CREATE INDEX idx_team_leases_repo ON team_leases(repo_slug, expires_at);
CREATE INDEX idx_team_leases_lane ON team_leases(lane_id);
CREATE TABLE team_events (
                id TEXT PRIMARY KEY,
                kind TEXT NOT NULL,
                peer_id TEXT NOT NULL,
                member_name TEXT NOT NULL,
                member_color TEXT NOT NULL,
                repo_slug TEXT NOT NULL,
                branch TEXT NOT NULL,
                commit_sha TEXT,
                engine_label TEXT NOT NULL,
                summary TEXT NOT NULL,
                files_changed_json TEXT NOT NULL DEFAULT '[]',
                lines_added INTEGER NOT NULL DEFAULT 0,
                lines_deleted INTEGER NOT NULL DEFAULT 0,
                verify_passed INTEGER,
                target_member TEXT,
                acknowledged INTEGER NOT NULL DEFAULT 0,
                is_local INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL
            );
CREATE INDEX idx_team_events_repo ON team_events(repo_slug, created_at);
CREATE TABLE rule_runs (
                id TEXT PRIMARY KEY,
                rule TEXT NOT NULL,
                threads TEXT NOT NULL,
                at TEXT NOT NULL,
                told INTEGER NOT NULL DEFAULT 0
            );
CREATE TABLE turn_checkpoints (
                id TEXT PRIMARY KEY,
                thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
                project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                timeline_item_id TEXT,
                workspace_path TEXT NOT NULL,
                tree_sha TEXT NOT NULL,
                head_sha TEXT NOT NULL DEFAULT '',
                branch TEXT NOT NULL DEFAULT 'HEAD',
                dirty_files INTEGER NOT NULL DEFAULT 0,
                label TEXT NOT NULL DEFAULT 'Turn snapshot',
                created_at TEXT NOT NULL
            , after_tree_sha TEXT);
CREATE INDEX idx_turn_checkpoints_thread ON turn_checkpoints(thread_id, created_at DESC);
CREATE INDEX idx_lanes_parent_lane ON subagent_lanes(parent_lane_id, created_at);
CREATE INDEX idx_lanes_parent_thread ON subagent_lanes(parent_thread_id, created_at DESC);
CREATE INDEX idx_lanes_crew ON subagent_lanes(crew_id, created_at) WHERE crew_id IS NOT NULL;
CREATE INDEX idx_lanes_running ON subagent_lanes(status) WHERE status IN ('running', 'queued');
CREATE INDEX idx_lanes_active_thread ON subagent_lanes(status, parent_thread_id, project_id) WHERE status IN ('running', 'queued', 'awaiting_approval');
CREATE INDEX idx_threads_led_by ON threads(led_by) WHERE led_by IS NOT NULL;
CREATE INDEX idx_threads_updated ON threads(updated_at DESC);
CREATE INDEX idx_approvals_digest ON approvals(call_digest, status);
CREATE INDEX idx_approvals_thread ON approvals(thread_id, created_at DESC);
CREATE INDEX idx_checkpoints_msg ON turn_checkpoints(timeline_item_id);
CREATE INDEX idx_swarm_claims_caller ON swarm_claims(caller);
CREATE INDEX idx_swarm_subtasks_caller ON swarm_subtasks(status, caller);
CREATE INDEX idx_team_leases_expires ON team_leases(expires_at);
CREATE INDEX idx_timeline_thread ON timeline_items(thread_id, created_at);
CREATE INDEX idx_timeline_thread_order ON timeline_items(thread_id, lane_id, created_at DESC);
CREATE VIRTUAL TABLE message_search USING fts5(
             content, project_id, role,
             content='', contentless_delete=1, prefix='1 2 3', tokenize='unicode61 remove_diacritics 2 categories ''L* N* Co M*'''
         );
CREATE TRIGGER message_search_deleted AFTER DELETE ON timeline_items BEGIN
             DELETE FROM message_search WHERE rowid = old.rowid;
         END;
CREATE TRIGGER message_search_changed
         AFTER UPDATE OF project_id, role, content ON timeline_items BEGIN
             DELETE FROM message_search WHERE rowid = old.rowid;
         END;
CREATE TABLE search_rewrite (id INTEGER PRIMARY KEY, begun INTEGER NOT NULL);
CREATE TABLE usage_log (
        turn_id TEXT NOT NULL,
        -- By this computer's clock, such as '2026-12-22 14'. A long reply is spread over its hours.
        hour TEXT NOT NULL,
        project_id TEXT,
        thread_id TEXT,
        lane_id TEXT,
        provider_id TEXT NOT NULL,
        model TEXT NOT NULL,
        -- 'key', 'plan' or 'local'; empty for replies from before this was kept, until it is known.
        paid_by TEXT NOT NULL,
        tokens_in INTEGER NOT NULL DEFAULT 0,
        cached INTEGER NOT NULL DEFAULT 0,
        cache_writes INTEGER NOT NULL DEFAULT 0,
        tokens_out INTEGER NOT NULL DEFAULT 0,
        worked_ms INTEGER NOT NULL DEFAULT 0,
        price_usd REAL,
        -- 'provider' when it said the price itself, 'list' or 'own'.
        price_from TEXT,
        PRIMARY KEY (turn_id, hour, provider_id, model)
    ) WITHOUT ROWID;
CREATE INDEX idx_usage_hour ON usage_log(hour);
CREATE INDEX idx_usage_thread ON usage_log(thread_id, hour);
CREATE INDEX idx_usage_model ON usage_log(provider_id, model);
CREATE TABLE plan_readings (
        window TEXT NOT NULL,
        at INTEGER NOT NULL,
        used_percent REAL NOT NULL,
        PRIMARY KEY (window, at)
    ) WITHOUT ROWID;
CREATE INDEX idx_timeline_usage
                 ON timeline_items(thread_id, role, tokens_in, tokens_out, cached_tokens) WHERE lane_id IS NULL;
CREATE INDEX idx_journal_lane ON action_journal(lane_id) WHERE lane_id IS NOT NULL;
CREATE INDEX idx_training_lane ON training_records(lane_id) WHERE lane_id IS NOT NULL;
CREATE INDEX idx_timeline_created ON timeline_items(created_at);
PRAGMA user_version = 1;
