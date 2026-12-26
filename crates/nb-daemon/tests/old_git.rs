//! What someone with an older Git is told, and that it comes before anything is changed.
#![cfg(unix)]

#[path = "../../test-tools/git_settings.rs"]
mod git_settings;

use nb_core::access_key;
use serde_json::{Value, json};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

const TOO_OLD: &str = "This computer has Git 2.34.1, and NB Code needs 2.38 or newer. ";

fn nbd(root: &Path) -> Command {
    let mut nbd = Command::new(env!("CARGO_BIN_EXE_nbd"));
    let path = format!("{}/.local/bin:/usr/bin:/bin", root.display());
    nbd.env_clear().env("HOME", root).env("NB_CODE_HOME", root.join("home")).env("SHELL", "/bin/sh").env("PATH", path);
    nbd
}

#[tokio::test]
async fn an_older_git_is_named_before_anything_is_made() {
    let root = std::env::temp_dir().join(nb_core::new_id("nbd-old-git"));
    let git = root.join(".local/bin/git");
    std::fs::create_dir_all(git.parent().unwrap()).unwrap();
    // Says that it is older, and otherwise is the real one.
    let stand_in = "#!/bin/sh\n[ \"$1\" = --version ] && echo 'git version 2.34.1' || exec /usr/bin/git \"$@\"\n";
    std::fs::write(&git, stand_in).unwrap();
    std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
    let source = root.join("source");
    assert!(Command::new("/usr/bin/git").args(["init", "--quiet"]).arg(&source).status().unwrap().success());

    let address = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().to_string();
    let mut daemon = nbd(&root).env("NB_CODE_BIND", &address).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    let client = reqwest::Client::new();
    let url = format!("http://{address}/api");
    while client.get(format!("{url}/health")).send().await.is_err() {
        assert!(daemon.try_wait().unwrap().is_none(), "nbd did not start");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let key: String = serde_json::from_slice(&std::fs::read(root.join("home/access-key.json")).unwrap()).unwrap();
    let ask = async |method: &str, path: &str, body: Value| {
        let request = client.request(method.parse().unwrap(), format!("{url}{path}")).header(access_key::HEADER, &key);
        request.json(&body).send().await.unwrap().json::<Value>().await.unwrap()
    };

    let setup = ask("GET", "/setup", Value::Null).await;
    assert!(setup["git_problem"]["what"].as_str().unwrap().starts_with(TOO_OLD), "{setup}");

    let copy = root.join("deep/copy");
    let cloned =
        ask("POST", "/projects", json!({ "title": "Copy", "workspace_root": copy, "clone_url": format!("file://{}", source.display()) }))
            .await;
    assert!(cloned["error"].as_str().unwrap().starts_with(TOO_OLD), "{cloned}");
    assert!(!root.join("deep").exists());

    let opened = ask("POST", "/projects", json!({ "title": "Source", "workspace_root": source })).await;
    let id = opened["id"].as_str().or(opened["project"]["id"].as_str()).unwrap();
    let changes = ask("GET", &format!("/projects/{id}/changes"), Value::Null).await;
    assert!(changes["problem"].as_str().unwrap().starts_with(TOO_OLD), "{changes}");

    daemon.kill().unwrap();
    daemon.wait().unwrap();
    let doctor = nbd(&root).args(["cli", "doctor"]).env("NB_CODE_URL", "http://127.0.0.1:9").output().unwrap();
    let said = String::from_utf8_lossy(&doctor.stdout);
    assert!(said.contains(TOO_OLD), "{said}");
    std::fs::remove_dir_all(&root).unwrap();
}
