pub mod access_key;
pub mod actions;
pub mod agent_registry;
pub mod agent_settings;
pub mod agents;
pub mod alerts;
pub mod arenas;
pub mod aside;
pub mod automation_events;
pub mod automations;
pub mod backup;
pub mod behind;
mod blobs;
pub mod changelog;
pub mod cli;
pub mod clip;
pub mod crashes;
pub mod crew;
pub mod deletion;
pub mod domain;
pub mod files;
pub mod fingerprint;
pub mod fleet;
pub mod git;
#[cfg(test)]
#[path = "../../test-tools/git_settings.rs"]
mod git_settings;
pub mod git_version;
pub mod globs;
pub mod goals;
pub mod inside;
#[cfg(not(target_os = "macos"))]
mod keeper;
pub mod keychain;
pub mod leaving_t3;
pub mod lessons;
pub mod loops;
mod machine;
pub mod makers;
pub mod memory;
pub mod model_catalog;
#[cfg(test)]
mod older_versions;
pub mod organize;
pub mod organizer;
pub mod outside;
pub mod plans;
pub mod playbooks;
pub mod prices;
pub mod pull_requests;
pub mod redact;
pub mod replies;
mod repository;
pub mod retries;
pub mod reviews;
pub mod running;
pub mod search;
pub mod sent_once;
pub mod settings;
pub mod shortcuts;
pub mod sign_ins;
pub mod started;
pub mod stash;
pub mod store;
pub mod swarm;
pub mod t3_import;
pub mod turn_mode;
pub mod turns;
pub mod undone_parts;
pub mod usage_log;
pub mod work_log;

pub use actions::{ActionRun, RunStatus};
pub use alerts::{AlertDevice, AlertKind, AlertRules, AlertSettings, PushAddress};
pub use automation_events::{AutomationEvent, News};
pub use automations::{Automation, AutomationRun, AutomationStep, AutomationThreadMode, Condition, Schedule, Wanted};
pub use changelog::{
    ChangeBadgeKind, ReleaseEntry, ReleaseHighlight, ReleaseManifest, current_app_version, current_release_entry, is_version_newer,
    load_embedded_manifest, normalize_version,
};
#[cfg(windows)]
pub use cli::git_bash;
pub use cli::{AgentCli, AntigravityCopy, find_cli};
pub use clip::{ARGUMENT_CHARS, beginning, clip, clip_arguments};
pub use crew::{CrewDraft, CrewMember, Hands};
pub use domain::*;
pub use fleet::{Fleet, FleetComputer, apply_fleet_env, fleet, fleet_proxy_origin};
#[cfg(windows)]
pub use machine::windows_memory_status;
pub use machine::{all_memory, may_have_graphics_card, system_start};
pub use memory::{Memory, MemoryCounts, MemoryKind, MemoryPatch, MemoryScope, MemoryStatus, NewMemory};
pub use model_catalog::{ModelSpec, effort_description, effort_label, model_spec};
pub use organize::{Before, Organize, ThreadPlace};
pub use organizer::{
    ClusterScanResult, ConsolidateResult, DuplicateCluster, OrganizerReport, ProjectCheckout, WorkspaceFingerprint, clean_project_title,
    extract_host_tag, fingerprint_project, is_sprawl_or_worktree_path, normalize_git_remote, scan_cluster_mirrors, scan_organizer,
};
pub use pull_requests::{MergeOrder, PullRequestLink, PullRequestWatch};
pub use redact::{PLACEHOLDER_NOTE, is_secret_env_name, keeps_private_keys, redact_json, redact_private_keys, redact_text};
pub use reviews::{
    CodeReview, FindingStatus, ProjectReviewSettings, ReviewCategory, ReviewFinding, ReviewSeverity, ReviewTargetKind, Reviewer,
    finding_fingerprint, normalize_file_path, summarize_findings,
};
pub use settings::{
    Capability, DEFAULT_AUTO_COMPACT_PERCENT, FavoriteModel, HarnessConfig, KeepAwake, LocalNodeConfig, MAX_AUTO_COMPACT_PERCENT,
    MAX_CUSTOM_MAX_TOKENS, MIN_AUTO_COMPACT_PERCENT, MIN_CUSTOM_MAX_TOKENS, ModelGovernanceConfig, OwnModels, PersistedUserSettings,
    PrivacyConfig, SaveProviderReq, ShowAndTell, SidebarConfig, TailscalePeerInfo, TailscaleStatus, TeamConfig, ThreadRules,
    UpdatePreferences, UserSettingsPayload, WorkspaceProfile, default_local_nodes, default_workspace_profiles, discover_tailscale_status,
    edit_user_settings, infer_provider_tier, load_user_settings, merge_providers_with_settings, move_project_capabilities, own_models,
    parse_driver_kind, record_peer_sync_time, sanitize_auto_compact_percent, sanitize_max_tokens, sanitize_model_id,
    save_provider_keychain_secret, save_user_settings, tailscale_program, tailscale_status_json,
};
pub use store::Store;
pub use swarm::{SwarmCaller, SwarmReply, changes_board, swarm_tools};
pub use t3_import::{
    BrowserProfileInfo, ChatImportReport, FullImportReport, FullImportRequest, ImportPreview, McpServerConfig, NB_BROWSER_FOLDER,
    SubscriptionImportInfo, SystemChromeProfileHint, T3ImportReport, active_browser_profile_dir, active_browser_profile_id,
    browser_profile_dir_by_id, browser_profile_meta_dir, browser_profile_name, clear_profile_cookies, create_browser_profile,
    default_t3_userdata, delete_browser_profile, discover_browser_profiles, discover_ecosystem_mcps, discover_mcps_beside_t3,
    discover_system_chrome_profiles, expand_env, import_t3_chats, import_t3_projects, import_t3_projects_with_opts, installed_providers,
    load_saved_mcps, mcp_headers_service, mcp_secrets, preview_ecosystem_import, profile_cookie_summary, save_mcps,
    set_active_browser_profile, system_chrome_folder, touch_browser_profile_last_used, update_browser_profile,
};
pub use turn_mode::{TurnMode, is_quiet_reply};

use std::path::{Path, PathBuf};

/// Root directory for NB Code runtime state (`~/.nb-code` unless `NB_CODE_HOME` is set).
pub fn nb_home_dir() -> PathBuf {
    let users = std::env::home_dir().unwrap_or_else(|| ".".into()).join(".nb-code");
    let folder = std::env::var("NB_CODE_HOME").ok().filter(|folder| !folder.trim().is_empty()).map(PathBuf::from);
    let folder = folder.unwrap_or_else(|| users.clone());
    // Test programs get a folder of their own, not the user's conversations, also when an agent inside NB Code runs
    // them and passes on its settings.
    match test_program() {
        Some(exe) if folder == users => exe.with_extension("home"),
        _ => folder,
    }
}

#[doc(hidden)]
pub static IN_TESTS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Happens before anything else in a program of tests. See `these_are_tests`.
#[doc(hidden)]
pub fn begin_tests() {
    IN_TESTS.store(true, std::sync::atomic::Ordering::Relaxed);
    // SAFETY: Nothing else runs yet that could read or change them.
    unsafe {
        // An agent inside NB Code passes on the settings of the running app, and tests would ask its real servers.
        if std::env::var_os("NB_CODE_BY_AGENT").is_some() {
            for (name, _) in std::env::vars_os() {
                // Whoever starts the tests sets these two for them.
                let is_for_tests = |name: &str| ["NB_CODE_HOME", "NB_RECORD_DATABASE"].contains(&name);
                if name.to_str().is_some_and(|name| name.starts_with("NB_") && !is_for_tests(name)) {
                    std::env::remove_var(name);
                }
            }
        }
        // Conversations that tests write down don't belong among the user's either.
        std::env::set_var("CLAUDE_CONFIG_DIR", nb_home_dir().join("claude"));
    }
}

/// Belongs in every crate that has tests. It keeps them away from the user's own files and keys, also when their program was
/// copied out of the folder where Cargo puts it.
#[macro_export]
macro_rules! these_are_tests {
    () => {
        #[cfg(test)]
        #[used]
        #[cfg_attr(target_vendor = "apple", unsafe(link_section = "__DATA,__mod_init_func"))]
        #[cfg_attr(all(unix, not(target_vendor = "apple")), unsafe(link_section = ".init_array"))]
        #[cfg_attr(windows, unsafe(link_section = ".CRT$XCU"))]
        static THESE_ARE_TESTS: extern "C" fn() = {
            extern "C" fn say() {
                $crate::begin_tests();
            }
            say
        };

        #[cfg(test)]
        #[test]
        fn tests_know_that_they_are_tests() {
            assert!($crate::IN_TESTS.load(std::sync::atomic::Ordering::Relaxed));
        }
    };
}
these_are_tests!();

/// This program, if it runs tests.
fn test_program() -> Option<PathBuf> {
    let is_one = |exe: &PathBuf| IN_TESTS.load(std::sync::atomic::Ordering::Relaxed) || exe.parent().is_some_and(is_for_tests);
    std::env::current_exe().ok().filter(is_one)
}

/// Cargo puts test programs in `deps`, and newer versions in `build/<package>/<hash>/out`.
fn is_for_tests(folder: &Path) -> bool {
    folder.ends_with("deps") || (folder.ends_with("out") && folder.ancestors().nth(3).is_some_and(|build| build.ends_with("build")))
}

/// Whether this NB Code is there to try something out. It must leave alone what belongs to the user's own.
pub fn is_trial() -> bool {
    test_program().is_some() || std::env::var("NB_CODE_ROLE").is_ok_and(|role| role == "staging")
}

#[cfg(test)]
mod tests {
    #[test]
    fn tests_stay_out_of_the_users_folder() {
        assert_ne!(super::nb_home_dir(), std::env::home_dir().unwrap().join(".nb-code"));
        assert_eq!(super::keychain::store_name(), "a private file on this computer");
        assert_eq!(std::env::var_os("CLAUDE_CONFIG_DIR"), Some(super::nb_home_dir().join("claude").into()));
    }

    #[test]
    fn a_program_of_tests_stays_out_of_the_users_folder_wherever_it_is() {
        let elsewhere = std::env::temp_dir().join(crate::new_id("nb-moved-tests"));
        std::fs::create_dir_all(&elsewhere).unwrap();
        let moved = elsewhere.join("moved");
        std::fs::copy(std::env::current_exe().unwrap(), &moved).unwrap();
        let ran = std::process::Command::new(&moved)
            .args(["--exact", "tests::tests_stay_out_of_the_users_folder"])
            .env_remove("NB_CODE_HOME")
            .env_remove("NB_CODE_ROLE")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&ran.stdout);
        assert!(ran.status.success() && said.contains("1 passed"), "{said}");
        std::fs::remove_dir_all(elsewhere).unwrap();
    }

    #[test]
    fn test_programs_are_known_by_where_cargo_puts_them() {
        let is_for_tests = |folder: &str| super::is_for_tests(folder.as_ref());
        assert!(is_for_tests("/code/target/debug/deps"));
        assert!(is_for_tests("/code/target/debug/build/nb-core/019f7924e476d066/out"));
        for real in ["/code/target/release", "/Applications/NB Code.app/Contents/MacOS", "/home/sam/out", "/home/sam/build/out"] {
            assert!(!is_for_tests(real), "{real}");
        }
    }
}
