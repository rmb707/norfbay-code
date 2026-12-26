#![cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

/// What `nb doctor` says about Antigravity for someone with this home folder and nothing on their `PATH`.
fn antigravity_in(home: &Path) -> String {
    let doctor = Command::new(env!("CARGO_BIN_EXE_nbd"))
        .args(["cli", "doctor"])
        .env_clear()
        .env("HOME", home)
        .env("NB_CODE_HOME", home.join("nb-home"))
        .env("NB_CODE_URL", "http://127.0.0.1:9")
        .env("PATH", "/usr/bin:/bin")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&doctor.stdout).to_string();
    said.lines().find(|line| line.contains("Antigravity:")).unwrap_or_else(|| panic!("no row for it in {said}")).to_string()
}

/// Its chats worked while this said that it isn't installed.
#[test]
fn an_antigravity_that_t3_set_up_is_not_called_missing() {
    let home = std::env::temp_dir().join(nb_core::new_id("nbd-doctor"));
    let userdata = home.join(".t3/userdata");
    std::fs::create_dir_all(userdata.join("providers/antigravity/default/antigravity-acp")).unwrap();
    let version = home.join(".t3/tools/antigravity-acp/darwin-arm64/versions/1");
    std::fs::create_dir_all(&version).unwrap();
    std::fs::write(version.join("antigravity"), "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(version.join("antigravity"), std::fs::Permissions::from_mode(0o755)).unwrap();
    // This one stands in for it and says nothing, so it was found and started.
    let found = antigravity_in(&home);
    assert!(found.contains("exited before it answered"), "{found}");
    std::fs::remove_dir_all(&home).unwrap();
}
