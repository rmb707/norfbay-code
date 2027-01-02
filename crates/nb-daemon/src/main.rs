nb_core::these_are_tests!();

mod access;
mod account;
mod activity;
mod agent_history;
mod agent_sessions;
mod alerts;
mod api;
mod app_bundle;
mod app_view;
mod aqua_health;
mod archives;
mod arena;
mod automation_preview;
mod automation_triggers;
mod automations;
mod away;
mod background;
mod bot_brain;
mod branching;
mod browser_api;
mod browser_pairs;
mod changes;
mod check_in;
mod checkpoints;
mod claim;
mod cli_cmd;
mod code_api;
mod code_host;
mod code_review;
mod coding_agents;
mod commits;
mod compaction;
mod company;
mod company_sign_in;
mod computers;
mod copy_setup;
mod crashes;
mod crew;
mod delivery;
mod dev_servers;
mod devices;
mod directions;
mod editor_links;
mod environments;
mod evidence;
mod failed_first;
mod favorite_models;
mod file_editor;
mod file_index;
mod fleet_harness;
mod git_diff;
#[cfg(test)]
#[path = "../../test-tools/git_settings.rs"]
mod git_settings;
mod github;
mod goals;
mod going_on;
mod governor;
mod health;
mod helper_copy;
mod helper_work;
mod hooks;
mod hunk_actions;
mod in_sandbox;
mod inline_edit;
mod issues;
mod jira;
mod keep_awake;
mod keychain_vault;
mod leading;
mod link;
mod link_crypto;
mod link_streams;
#[cfg(test)]
mod link_tests;
mod local_models;
mod local_servers;
mod loops;
mod lsp;
mod making_agents;
mod master_tree;
mod mcp_catalog_api;
mod memory_api;
mod memory_guard;
mod metering;
mod nb_mcp;
mod nb_mcp_actions;
mod nb_mcp_app;
mod nb_mcp_computer;
mod nb_mcp_control;
mod nb_mcp_files;
mod nb_mcp_jira;
mod nb_mcp_linear;
mod nb_mcp_pulls;
mod nb_mcp_slack;
mod nb_mcp_toolsets;
mod nbrouter_api;
mod nearby;
mod new_threads;
mod no_project;
mod ollama_download;
mod opener;
mod orchestrator;
mod organize;
mod outside_agents;
mod peer_listener;
mod phone;
mod plan_mode;
#[cfg(windows)]
mod private_folder;
mod private_preview;
mod processes;
mod project_actions;
mod project_brief;
mod project_file;
mod project_folder;
mod project_keys;
mod project_manager;
mod project_setup;
mod project_work;
mod provider_models;
mod pty;
mod pull_request_watch;
mod pull_requests;
mod quota_router;
mod references;
mod retries;
mod riku;
mod riku_itn;
mod saved_prompts;
mod sent_messages;
mod sent_once;
mod setup;
mod shared_mcp_api;
#[cfg(unix)]
mod shared_work;
mod shortcuts_api;
mod show;
mod sign_in_api;
mod skills;
mod socket_user;
#[cfg(test)]
#[path = "../../test-tools/stand_in.rs"]
mod stand_in;
mod stash;
mod step_words;
mod suggestions;
mod team;
mod thread_prompt;
mod thread_rules;
mod thread_worktrees;
mod titles;
mod trash;
mod turn_failure;
#[cfg(test)]
mod turn_tests;
mod uncommitted;
mod unsaved;
#[cfg(unix)]
mod untracked;
mod updater;
mod usage_api;
mod user_shell;
mod virtual_desktop;
mod voice;
mod web_pairing;
mod web_push;
mod webhooks;
mod window_events;

use anyhow::Context;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::net::TcpSocket;
use tracing_subscriber::EnvFilter;

/// Hydrates a rich login-shell PATH at daemon startup so launching NB Code.app from Finder/Spotlight
/// (where macOS LaunchServices provides only `/usr/bin:/bin:/usr/sbin:/sbin`) NEVER starves
/// coding agents, CLI bridges (claude/codex/antigravity/fleet-harness), terminals, or in-app updates.
fn hydrate_full_shell_path() {
    #[cfg(unix)]
    {
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
        let mut parts: Vec<String> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut push = |entry: &str| {
            let trimmed = entry.trim();
            if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
                parts.push(trimmed.to_string());
            }
        };

        // High-priority standard user/Homebrew/Cargo/Node/Python tool bins
        for p in [
            format!("{home}/.local/bin"),
            format!("{home}/.cargo/bin"),
            "/opt/homebrew/bin".to_string(),
            "/opt/homebrew/sbin".to_string(),
            "/usr/local/bin".to_string(),
            format!("{home}/.bun/bin"),
            format!("{home}/.volta/bin"),
            format!("{home}/.fnm/current/bin"),
            format!("{home}/.pyenv/shims"),
            format!("{home}/.rbenv/shims"),
        ] {
            if std::path::Path::new(&p).is_dir() {
                push(&p);
            }
        }

        // Probe interactive login zsh PATH with a hard 2.5s timeout so a stalled ~/.zshrc never blocks startup
        if let Ok(mut child) = std::process::Command::new("/bin/zsh")
            .args(["-lc", "printf '%s' \"$PATH\""])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
        {
            let deadline = std::time::Instant::now() + Duration::from_millis(2500);
            let exited = loop {
                match child.try_wait() {
                    Ok(Some(st)) => break Some(st),
                    Ok(None) if std::time::Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(25));
                    }
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        break None;
                    }
                }
            };
            if let Some(st) = exited
                && st.success()
                && let Some(mut stdout) = child.stdout.take()
            {
                let mut raw = String::new();
                let _ = std::io::Read::read_to_string(&mut stdout, &mut raw);
                for seg in raw.split(':') {
                    push(seg);
                }
            }
        }

        if let Ok(existing) = std::env::var("PATH") {
            for seg in existing.split(':') {
                push(seg);
            }
        }
        for sys in ["/usr/bin", "/bin", "/usr/sbin", "/sbin"] {
            push(sys);
        }

        let joined = parts.join(":");
        // SAFETY: called once at process entry before worker threads are spawned.
        unsafe {
            std::env::set_var("PATH", &joined);
        }
    }
    #[cfg(windows)]
    {
        let Some(home) = std::env::home_dir() else { return };
        let mut dirs: Vec<PathBuf> = [home.join(".local").join("bin"), home.join(".cargo").join("bin"), home.join(".bun").join("bin")]
            .into_iter()
            .filter(|p| p.is_dir())
            .collect();
        if let Some(existing) = std::env::var_os("PATH") {
            for p in std::env::split_paths(&existing) {
                if !dirs.contains(&p) {
                    dirs.push(p);
                }
            }
        }
        if let Ok(joined) = std::env::join_paths(&dirs) {
            // SAFETY: called once at process entry before worker threads are spawned.
            unsafe {
                std::env::set_var("PATH", joined);
            }
        }
    }
}

fn resolve_default_web_dist() -> PathBuf {
    if let Ok(explicit) = std::env::var("NB_CODE_WEB_DIST") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    // 1. Prefer sibling `dist/` co-located next to the running `nbd` binary
    //    (e.g. `~/.nb-code/releases/current/nbd` + `~/.nb-code/releases/current/dist`)
    //    so frontend and backend are ALWAYS an immutable, matched pair.
    if let Ok(exe) = std::env::current_exe()
        && let Some(parent) = exe.parent()
    {
        let sibling = parent.join("dist");
        if sibling.join("index.html").is_file() {
            return sibling;
        }
    }
    // 2. Immutable live release slot (`~/.nb-code/releases/current/dist`)
    let release_dist = nb_core::nb_home_dir().join("releases/current/dist");
    if release_dist.join("index.html").is_file() {
        return release_dist;
    }
    // 3. A development build in this checkout: `target/debug/nbd` next to `apps/web/dist`
    std::env::current_exe().ok().and_then(|exe| Some(exe.ancestors().nth(3)?.join("apps/web/dist"))).unwrap_or(release_dist)
}

/// macOS defaults an app to 256 open files, and 200 chats + 2,000 subagents need tens of thousands.
/// Probe up to 65,536 first, falling back gracefully to 10,240 if the kernel rejects higher soft limits.
fn allow_many_open_files() {
    #[cfg(unix)]
    {
        let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        // SAFETY: both calls only read or write `limit`.
        unsafe {
            if libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) == 0 {
                for target in [65_536u64, 32_768, 10_240] {
                    let desired = limit.rlim_cur.max(limit.rlim_max.min(target as libc::rlim_t));
                    if desired <= limit.rlim_cur {
                        break;
                    }
                    let attempt = libc::rlimit { rlim_cur: desired, rlim_max: limit.rlim_max };
                    if libc::setrlimit(libc::RLIMIT_NOFILE, &attempt) == 0 {
                        break;
                    }
                }
            }
        }
    }
}

/// Conversations, settings and command output are kept here, on a computer others may use too.
fn keep_home_private(home: &std::path::Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(home).with_context(|| format!("could not create {}", home.display()))?;
    #[cfg(unix)]
    if let Err(e) = std::fs::set_permissions(home, std::os::unix::fs::PermissionsExt::from_mode(0o700)) {
        tracing::warn!("other users of this computer may be able to read {}: {e}", home.display());
    }
    #[cfg(windows)]
    private_folder::keep(home)?;
    Ok(())
}

/// Whether this was started with `nohup`, to go on after its terminal closes.
#[cfg(unix)]
fn ignores_hangup() -> bool {
    // SAFETY: all zeroes is a valid `sigaction`, and the call only writes the current one into it.
    unsafe {
        let mut current: libc::sigaction = std::mem::zeroed();
        libc::sigaction(libc::SIGHUP, std::ptr::null(), &mut current) == 0 && current.sa_sigaction == libc::SIG_IGN
    }
}

/// Resolves when the system or the terminal asks the daemon to end, or the terminal closes.
async fn quit_requested() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut requests = vec![SignalKind::terminate(), SignalKind::interrupt()];
        if !ignores_hangup() {
            requests.push(SignalKind::hangup());
        }
        let mut requests: Vec<_> = requests.into_iter().filter_map(|kind| signal(kind).ok()).collect();
        futures::future::select_all(requests.iter_mut().map(|request| Box::pin(request.recv()))).await;
    }
    #[cfg(windows)]
    {
        use tokio::signal::windows;
        let (Ok(mut stop), Ok(mut closed), Ok(mut shutdown)) = (windows::ctrl_break(), windows::ctrl_close(), windows::ctrl_shutdown())
        else {
            let _ = tokio::signal::ctrl_c().await;
            return;
        };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = stop.recv() => {}
            _ = closed.recv() => {}
            _ = shutdown.recv() => {}
        }
    }
}

fn main() -> anyhow::Result<()> {
    // SAFETY: no worker threads have been spawned yet, so nothing reads the environment concurrently.
    unsafe { nb_core::apply_fleet_env() };
    // Fast-path CLI & built-in MCP stdio modes BEFORE constructing the multi-threaded daemon runtime!
    // Using a 1-thread current_thread runtime cuts `nbd mcp-stdio` from 18 OS threads to 1 OS thread
    // and avoids multi-MB thread stack / arena overhead per agent.
    let raw_args: Vec<String> = std::env::args().collect();
    let invoked_as_nb = raw_args
        .first()
        .and_then(|s| std::path::Path::new(s).file_name())
        .and_then(|s| s.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("nb") || name.eq_ignore_ascii_case("nb.exe"));
    let daemon_url = std::env::var("NB_CODE_URL")
        .or_else(|_| std::env::var("NB_CODE_INTERNAL_URL"))
        .unwrap_or_else(|_| "http://127.0.0.1:7337".to_string());

    if raw_args.get(1).map(String::as_str) == Some(riku::RUN) {
        std::process::exit(riku::run_child(&raw_args[2..]));
    }
    if raw_args.get(1).map(String::as_str) == Some("mcp-stdio") {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        return rt.block_on(nb_mcp::run_mcp_stdio(daemon_url));
    }
    if invoked_as_nb {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        return rt.block_on(async move {
            if let Some(code) = cli_cmd::try_run(&raw_args[1..], &daemon_url).await {
                std::process::exit(code);
            }
            nb_mcp::run_nb_cli(&raw_args[1..], daemon_url).await
        });
    }
    if raw_args.get(1).map(String::as_str) == Some("cli") {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        return rt.block_on(async move {
            if let Some(code) = cli_cmd::try_run(&raw_args[2..], &daemon_url).await {
                std::process::exit(code);
            }
            nb_mcp::run_nb_cli(&raw_args[2..], daemon_url).await.map_err(|error| anyhow::anyhow!(nb_mcp::as_nb_code(&format!("{error:#}"))))
        });
    }
    // Or `nbd --help` would start a server on the user's own data.
    if let Some(argument) = raw_args.get(1) {
        anyhow::bail!("nbd is NB Code's server and does not know \"{argument}\". For commands, run: nb help");
    }

    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    nb_core::aside::keep_listening(rt.handle().clone())?;
    rt.block_on(run_daemon())
}

async fn run_daemon() -> anyhow::Result<()> {
    hydrate_full_shell_path();
    std::sync::LazyLock::force(&health::STARTED);
    tracing_subscriber::fmt()
        .with_writer(|| health::LogWriter)
        // Colours are for a terminal; in the log file they are noise.
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stdout()))
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info,nb_daemon=debug")))
        .init();

    let bind_addr = std::env::var("NB_CODE_BIND").unwrap_or_else(|_| "127.0.0.1:7337".to_string());
    // Always this daemon's own address. One started by an agent inherits the variable from the
    // daemon that runs the agent, and its tools would act on that one instead.
    // The same goes for the chat and the helper that agent works for: everything started here would
    // act in their name.
    // SAFETY: called once at daemon entry before spawning ACP/CLI workers.
    unsafe {
        std::env::set_var("NB_CODE_INTERNAL_URL", format!("http://{bind_addr}"));
        std::env::remove_var("NB_CODE_THREAD_ID");
        std::env::remove_var("NB_CODE_LANE_ID");
        std::env::remove_var(nb_core::started::CHAT);
        std::env::remove_var(nb_core::started::AGENT);
        std::env::remove_var(nb_core::started::FOLDER);
        std::env::remove_var("NB_CODE_ASK_AS");
        std::env::remove_var("NB_CODE_ONLY_READS");
        std::env::remove_var("NB_CODE_ONLY_LOOKS");
        std::env::remove_var(nb_providers::tools_ticket::VARIABLE);
        std::env::remove_var("NB_CODE_FROM_OUTSIDE");
        std::env::remove_var("NB_CODE_ONLY_ANSWERS");
        // T3 Code gives its Antigravity agents this made-up value, and an NB Code started by one would pass
        // it on to every agent. Cursor takes it for a remote login and tests the keychain, which shows a
        // macOS prompt wherever the home folder has no keychain.
        if std::env::var("SSH_CONNECTION").is_ok_and(|value| value == "127.0.0.1 0 127.0.0.1 0") {
            std::env::remove_var("SSH_CONNECTION");
        }
    }
    let web_dist = resolve_default_web_dist();
    let role = std::env::var("NB_CODE_ROLE").unwrap_or_else(|_| "live".to_string());
    tracing::info!(
        "Booting NB Code nbd (sha={} built={} role={} web_dist={})",
        env!("NB_BUILD_SHA"),
        env!("NB_BUILD_TIME"),
        role,
        web_dist.display()
    );

    allow_many_open_files();

    // Claimed before anything below touches the shared home, so a second daemon exits without
    // changing it. Connections are refused until `listen`, when this one is ready to answer.
    let addr: SocketAddr =
        bind_addr.parse().with_context(|| format!("NB_CODE_BIND is `{bind_addr}`; use an address like 127.0.0.1:7337"))?;
    if !addr.ip().is_loopback() {
        anyhow::bail!(
            "NB Code can run commands on this computer, so it doesn't open itself to the network. Set NB_CODE_BIND to \
             127.0.0.1:{port}. For your other devices, open Settings, Phone and tablet, in NB Code.",
            port = addr.port()
        );
    }
    let socket = if addr.is_ipv4() { TcpSocket::new_v4()? } else { TcpSocket::new_v6()? };
    socket.set_reuseaddr(true)?;
    socket.bind(addr).with_context(|| format!("could not use {addr}; is NB Code already running?"))?;

    keep_home_private(&nb_core::nb_home_dir())?;
    let _claim = claim::home(&nb_core::nb_home_dir())?;
    let is_ready = Arc::new(AtomicBool::new(false));
    let asked_to_end = tokio::spawn({
        let is_ready = is_ready.clone();
        async move {
            quit_requested().await;
            crashes::asked_to_end();
            // Before that there is no work to end, and starting can take a while.
            if !is_ready.load(Ordering::SeqCst) {
                std::process::exit(0);
            }
        }
    });
    let _watch = crashes::watch();
    // Questions to agents that were still open when it was ended the hard way.
    for left_over in [nb_providers::OPEN_QUESTIONS, nb_core::git::TEMPORARY] {
        let _ = std::fs::remove_dir_all(nb_core::nb_home_dir().join(left_over));
    }
    nb_core::outside::tidy();
    let _ = nb_providers::sandbox::sandbox_status();
    nb_core::access_key::read_or_make().context("NB Code's own programs need a key, and it could not be saved")?;

    let state = orchestrator::default_app_state(web_dist)?;
    nb_providers::acp_install::adopt_antigravity();
    api::recover_interrupted_turns(&state);
    git_diff::set_diff_event_tx(state.events_tx.clone());
    tracing::info!(
        "Aqua session captured at boot (windowserver_pid={:?} session_manager={:?})",
        state.aqua_health.boot_windowserver_pid(),
        state.aqua_health.boot_session_manager(),
    );
    // Warm status, Tailscale, MCP Keychain, and Organizer caches asynchronously so UI clicks are <3ms
    api::warm_caches(state.clone());
    sign_in_api::spawn(state.clone());
    hooks::spawn_dispatcher(state.clone());
    alerts::spawn(state.clone());
    skills::tidy();
    keep_awake::spawn(state.clone());
    memory_guard::spawn(state.clone());
    if let Err(e) = state.store.restore_loop_threads() {
        tracing::warn!("Could not restore project loop threads: {e:#}");
    }
    project_actions::recover(&state).await;

    // Resume any active chat threads or subagent lanes checkpointed right before an in-app update restart!
    let copies_state = state.clone();
    tokio::spawn(async move { pull_requests::learn_whose_copies(&copies_state).await });
    let resume_state = state.clone();
    let (went_on, wait) = tokio::sync::oneshot::channel::<()>();
    let resumed = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(1200)).await;
        api::go_on_with_those_that_wait(&resume_state).await;
        api::resume_interrupted_update_runs(resume_state.clone()).await;
        crate::loops::spawn_ticker(resume_state);
        let _ = went_on.send(());
    });
    automations::spawn_ticker(state.clone(), resumed);
    organize::spawn_ticker(state.clone());
    background::watch(state.clone());
    retries::spawn(state.clone());
    leading::watch(state.clone());
    titles::spawn_background_naming(state.clone());
    thread_rules::spawn(state.clone());
    away::watch(state.clone());
    environments::watch(state.clone());
    pull_request_watch::spawn(state.clone(), wait);

    // Copies new training data every 30 minutes to the user's chosen folder or cloud remote.
    let sync_state = state.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(1800));
        interval.tick().await;
        loop {
            interval.tick().await;
            let st = sync_state.training.status();
            let ready = st.destination != "rclone" || st.rclone_available;
            if st.upload_enabled && st.pending_records > 0 && ready {
                match sync_state.training.sync_now().await {
                    Ok(done) => tracing::info!("training data: {}", done.last_message.unwrap_or_default()),
                    Err(e) => tracing::warn!("training data: {e}"),
                }
            }
        }
    });

    // What's new is for people who had an earlier version. Someone new starts with this one as seen.
    if nb_core::load_user_settings().updates.last_seen_version.is_none()
        && let Err(e) = updater::acknowledge_whats_new(None)
    {
        tracing::warn!("settings: {e}");
    }

    usage_api::start(state.clone());

    // Background periodic CLI, Frontier model & NB Code app release monitor
    let update_state = state.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(3600));
        interval.tick().await;
        let mut hours_elapsed: u64 = 0;
        loop {
            interval.tick().await;
            hours_elapsed = hours_elapsed.saturating_add(1);
            let prefs = nb_core::load_user_settings().updates;
            if !prefs.auto_check_enabled {
                continue;
            }
            let cadence = prefs.check_interval_hours.clamp(1, 72);
            if hours_elapsed >= cadence {
                hours_elapsed = 0;
                let summary = updater::get_updates_status(update_state.clone(), true).await;
                tracing::info!(
                    "Scheduled update check: app_update={} cli_updates={} model_offers={}",
                    summary.app.update_available,
                    summary.clis.iter().filter(|c| c.update_available).count(),
                    summary.model_offers.len()
                );
            }
        }
    });

    // Autonomous scheduled check-in loop for Project Bots with cadence_minutes > 0 (Grok Bot / Muse / Terry cadence).
    project_manager::spawn_bot_scheduler(state.clone());

    // Background proactive Project Master sweep ticker — strictly OPT-IN via Settings -> Custom Harness
    // so NB Code NEVER runs mysterious background scans without the owner's explicit toggle!
    let sweep_state = state.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(600));
        interval.tick().await;
        loop {
            interval.tick().await;
            if !nb_core::load_user_settings().harness.background_sweeps_enabled {
                continue;
            }
            if let Ok(projects) = sweep_state.store.list_projects() {
                for p in projects.into_iter().filter(|p| p.master_enabled && p.autonomy_policy.allows_mutating_shell()).take(5) {
                    let _ = orchestrator::run_project_sweep(sweep_state.clone(), &p.id).await;
                }
            }
        }
    });

    // Background Tailscale Team Mesh passive gossip loop (read-only awareness; zero remote triggers)
    let team_state = state.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(10));
        interval.tick().await;
        loop {
            let secs = nb_core::load_user_settings().team.auto_sync_interval_secs.clamp(5, 300);
            tokio::time::sleep(Duration::from_secs(secs)).await;
            if !nb_core::load_user_settings().team.enabled {
                continue;
            }
            let res = team::sync_team_with_peers(team_state.clone(), None).await;
            if res.peers_synced > 0 {
                tracing::debug!(
                    "Tailscale Team Mesh synced {} peer(s): +{} presence, +{} leases, +{} events",
                    res.peers_synced,
                    res.presence_ingested,
                    res.leases_ingested,
                    res.events_ingested
                );
            }
        }
    });

    company::open().await;
    account::open(state.events_tx.clone()).await;
    activity::keep_up();
    let app = api::router(state.clone());
    nb_mcp::set_in_process_router(app_view::internal_url(), app.clone(), addr, state.clone());
    let user_cfg = nb_core::load_user_settings();

    // Only if turned on: other computers in the tailnet can exchange who works on what.
    // They get `tailscale_peer_router`, which has no route that runs anything.
    if user_cfg.tailscale_bind_enabled {
        let ts = nb_core::discover_tailscale_status(&user_cfg, addr.port()).await;
        if let Some(ts_ip) = ts.self_ip
            && let Ok(ts_addr) = format!("{ts_ip}:{}", addr.port()).parse::<SocketAddr>()
            && ts_addr != addr
        {
            let ts_app = api::tailscale_peer_router(state.clone());
            tokio::spawn(async move {
                match tokio::net::TcpListener::bind(ts_addr).await {
                    Ok(ts_listener) => {
                        tracing::info!("Team: other computers in the tailnet can reach http://{ts_addr}");
                        let service = ts_app.into_make_service_with_connect_info::<access::Peer>();
                        let _ = axum::serve(peer_listener::PeerListener::new(ts_listener), service).await;
                    }
                    Err(e) => tracing::warn!("Tailscale listener bind failed on {ts_addr}: {e}"),
                }
            });
        }
    }

    tracing::info!("NB Code (NorfBay Code) daemon listening on http://{addr}");
    let listener = socket.listen(1024)?;
    show::spawn(state.clone(), format!("http://{addr}"));
    // For someone who started this by hand. The log would keep the address, which lets one browser in.
    if std::io::IsTerminal::is_terminal(&std::io::stdout()) {
        println!("Open NB Code in your browser: {}", state.devices.link()?);
    }
    phone::renew_addresses();
    nearby::spawn();
    state.browser.clear_abandoned_sessions().await;
    tokio::spawn({
        let browser = state.browser.clone();
        async move { browser.reopen_windows().await }
    });
    // The access guard needs to know who opened each connection.
    let server = axum::serve(listener, app.into_make_service_with_connect_info::<access::Peer>());
    is_ready.store(true, Ordering::SeqCst);
    tokio::select! {
        served = async { server.await } => served?,
        _ = asked_to_end => {
            tracing::info!("Quitting: ending running work");
            account::shut_down();
            state.shut_down().await;
            environments::stop_all(&state).await;
        }
    }
    Ok(())
}
