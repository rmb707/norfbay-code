//! What a real `nbd` takes over from T3 Code, and when.
#![cfg(unix)]

use reqwest::{Client, Method, RequestBuilder};
use serde_json::{Value, json};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

struct Daemon {
    process: Child,
    root: PathBuf,
    url: String,
}

impl Daemon {
    /// With these settings of T3 Code in its home.
    async fn start(t3: Value) -> Self {
        Self::start_beside(t3, json!({})).await
    }

    /// And these of Claude Code.
    async fn start_beside(t3: Value, claude: Value) -> Self {
        let root = std::env::temp_dir().join(nb_core::new_id("nbd-t3"));
        std::fs::create_dir_all(root.join(".t3/userdata")).unwrap();
        std::fs::create_dir_all(root.join("project")).unwrap();
        std::fs::write(root.join(".t3/userdata/settings.json"), t3.to_string()).unwrap();
        std::fs::write(root.join(".claude.json"), claude.to_string()).unwrap();
        let mut daemon = Self { process: Command::new("true").spawn().unwrap(), root, url: String::new() };
        daemon.restart().await;
        daemon
    }

    async fn restart(&mut self) {
        // Another program can take the port before nbd has it.
        for _ in 0..5 {
            if self.starts().await {
                return;
            }
        }
        panic!("nbd did not start: {}", std::fs::read_to_string(self.root.join("errors")).unwrap());
    }

    async fn starts(&mut self) -> bool {
        let _ = self.process.kill();
        self.process.wait().unwrap();
        let address = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().to_string();
        self.url = format!("http://{address}");
        self.process = Command::new(env!("CARGO_BIN_EXE_nbd"))
            .env_clear()
            .env("HOME", &self.root)
            .env("NB_CODE_HOME", self.root.join("home"))
            .env("NB_CODE_BIND", &address)
            .env("NB_CODE_ROLE", "staging")
            .env("SHELL", "/bin/sh")
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(self.root.join("errors")).unwrap())
            .spawn()
            .unwrap();
        for _ in 0..1200 {
            if self.process.try_wait().unwrap().is_some() {
                return false;
            }
            // The nbd of another test can answer on this port. Only this one knows this key.
            if self.saved_key().is_some()
                && self.ask(Method::GET, "/api/settings").send().await.is_ok_and(|answer| answer.status().is_success())
            {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        false
    }

    fn saved_key(&self) -> Option<String> {
        serde_json::from_slice(&std::fs::read(self.root.join("home/access-key.json")).ok()?).ok()
    }

    /// With the key, like the owner's own programs.
    fn ask(&self, method: Method, path: &str) -> RequestBuilder {
        let key = self.saved_key().unwrap();
        Client::new().request(method, format!("{}{path}", self.url)).header(nb_core::access_key::HEADER, key)
    }

    async fn post(&self, path: &str, body: Value) -> Value {
        let answer = self.ask(Method::POST, path).json(&body).send().await.unwrap();
        let (status, said) = (answer.status(), answer.text().await.unwrap());
        assert!(status.is_success(), "{path}: {status} {said}");
        serde_json::from_str(&said).unwrap()
    }

    async fn provider(&self, id: &str) -> Option<Value> {
        let answer = self.ask(Method::GET, "/api/providers").send().await.unwrap();
        let all: Value = answer.json().await.unwrap();
        all["providers"].as_array().unwrap().iter().find(|provider| provider["id"] == id).cloned()
    }

    /// Whether the Antigravity in the list is the one T3 Code set up, or a copy of it. One that somebody installed
    /// on this computer has the path of its program.
    async fn has_antigravity_of_t3(&self) -> bool {
        self.provider("antigravity").await.is_some_and(|provider| provider["binary_path"].is_null())
    }

    fn connectors(&self) -> String {
        std::fs::read_to_string(self.root.join("home/mcp-servers.json")).unwrap_or_default()
    }

    /// Puts an Antigravity with a login where T3 Code keeps it.
    fn add_antigravity_to_t3(&self) {
        let version = self.root.join(".t3/tools/antigravity-acp/any/versions/1");
        std::fs::create_dir_all(&version).unwrap();
        std::fs::create_dir_all(self.root.join(".t3/userdata/providers/antigravity/1/antigravity-acp")).unwrap();
        std::os::unix::fs::symlink("/bin/cat", version.join("antigravity")).unwrap();
    }

    fn secrets(&self) -> String {
        std::fs::read_to_string(self.root.join("home/secrets.json")).unwrap_or_default()
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[tokio::test]
async fn a_connector_that_another_app_has_without_its_key_keeps_the_one_from_t3() {
    let files = |env: Value| json!({ "mcpServers": { "files": { "command": "files-server", "enabled": false, "env": env } } });
    let same = Daemon::start_beside(files(json!({ "FILES_KEY": "shared" })), files(json!({ "FILES_KEY": "shared" }))).await;
    same.post("/api/mcps/sync", json!({})).await;
    assert!(!same.secrets().contains("shared"), "the other app keeps it");
    let daemon = Daemon::start_beside(files(json!({ "FILES_KEY": "only-t3" })), files(json!({}))).await;
    daemon.post("/api/mcps/sync", json!({})).await;
    assert!(daemon.secrets().contains("only-t3"));
}

#[tokio::test]
async fn a_key_entered_here_goes_before_the_one_in_t3() {
    let t3 = json!({ "mcpServers": { "github": { "command": "github-server", "enabled": false,
        "env": { "GITHUB_PERSONAL_ACCESS_TOKEN": "t3-token", "GITHUB_HOST": "git.example" } } } });
    let daemon = Daemon::start(t3).await;
    let entered = json!([{ "service": "dev.nbcode.mcp.github", "account": "github", "secret": "entered-here" }]);
    std::fs::write(daemon.root.join("home/secrets.json"), entered.to_string()).unwrap();
    daemon.post("/api/mcps/sync", json!({})).await;
    let secrets = daemon.secrets();
    assert!(secrets.contains("entered-here") && secrets.contains("git.example") && !secrets.contains("t3-token"), "{secrets}");
}

#[tokio::test]
async fn connectors_wait_for_the_import_too_and_an_update_takes_them_along() {
    let t3 = json!({ "mcpServers": { "files": { "command": "files-server", "enabled": false, "env": { "FILES_KEY": "t3-key" } } } });
    let mut new =
        Daemon::start_beside(t3.clone(), json!({ "mcpServers": { "notes": { "command": "notes-server", "disabled": true } } })).await;
    for _ in 0..2 {
        assert!(!new.secrets().contains("t3-key") && !new.connectors().contains("files"), "nobody asked for it");
        assert!(new.connectors().contains("notes"), "those of other apps are listed as before");
        new.restart().await;
    }
    let only = json!({ "projects": false, "chats": false, "mcps": true, "subscriptions": false });
    new.post("/api/import/run", only).await;
    assert!(new.secrets().contains("t3-key") && new.connectors().contains("files"));

    // Until 0.13, the list said where a connector came from, and its keys stayed there.
    let mut updated = Daemon::start(json!({})).await;
    std::fs::write(updated.root.join(".t3/userdata/settings.json"), t3.to_string()).unwrap();
    let saved = json!([{ "name": "files", "sources": ["t3"], "enabled": false, "transport": "stdio", "command": "files-server", "args": [],
        "url": null, "env_keys": ["FILES_KEY"], "header_keys": [], "auth_mode": "native_store", "auth_note": "" }]);
    std::fs::write(updated.root.join("home/mcp-servers.json"), saved.to_string()).unwrap();
    updated.restart().await;
    // It answers before it has looked through them all.
    let taken_along = || updated.secrets().contains("t3-key") && !updated.connectors().contains("\"t3\"");
    for _ in 0..100 {
        if taken_along() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(taken_along(), "{}", updated.connectors());
}

#[tokio::test]
async fn the_antigravity_of_t3_waits_for_the_import_too() {
    let mut new = Daemon::start(json!({})).await;
    new.add_antigravity_to_t3();
    new.restart().await;
    assert!(!new.has_antigravity_of_t3().await, "nobody asked for it");
    let only = json!({ "projects": false, "chats": false, "mcps": false, "subscriptions": true });
    new.post("/api/import/run", only).await;
    assert!(new.has_antigravity_of_t3().await);
    new.restart().await;
    assert!(new.has_antigravity_of_t3().await);

    // Until 0.13 the settings didn't say whether T3 Code was left.
    let mut updated = Daemon::start(json!({})).await;
    updated.add_antigravity_to_t3();
    let project = json!({ "title": "Mine", "workspace_root": updated.root.join("project") });
    updated.post("/api/projects", project).await;
    std::fs::remove_file(updated.root.join("home/settings.json")).unwrap();
    updated.restart().await;
    assert!(updated.has_antigravity_of_t3().await, "it goes on");
}

/// The same happens while the keychain is locked.
#[tokio::test]
async fn an_import_that_could_not_save_the_keys_says_so() {
    let daemon = Daemon::start(hub()).await;
    std::fs::write(daemon.root.join("home/secrets.json"), "{").unwrap();
    let only = json!({ "projects": false, "chats": false, "mcps": false, "subscriptions": true });
    let answer = daemon.ask(Method::POST, "/api/import/run").json(&only).send().await.unwrap();
    let (failed, said) = (answer.status().is_server_error(), answer.text().await.unwrap());
    assert!(failed && said.contains("could not be taken over"), "{said}");
}

fn hub() -> Value {
    json!({ "providerInstances": { "claude-second": { "driver": "claudeAgent", "enabled": true, "environment": [
        { "name": "ANTHROPIC_BASE_URL", "value": "https://hub.example" },
        { "name": "ANTHROPIC_AUTH_TOKEN", "value": "t3-key", "sensitive": true } ] } } })
}

#[tokio::test]
async fn somebody_new_who_did_not_import_is_not_overruled_by_the_next_start() {
    let mut daemon = Daemon::start(hub()).await;
    let project = json!({ "title": "Mine", "workspace_root": daemon.root.join("project") });
    daemon.post("/api/projects", project).await;
    daemon.restart().await;
    assert!(daemon.provider("claude-second").await.is_none(), "nobody asked for it");
    assert!(!daemon.secrets().contains("t3-key"));

    let only = json!({ "projects": false, "chats": false, "mcps": false, "subscriptions": true });
    daemon.post("/api/import/run", only).await;
    assert_eq!(daemon.provider("claude-second").await.unwrap()["base_url"], "https://hub.example");
    assert!(daemon.secrets().contains("t3-key"));
}

#[tokio::test]
async fn a_sync_leaves_the_keys_of_the_persons_own_connector() {
    let files = |key: &str| json!({ "command": "files-server", "enabled": false, "env": { "FILES_KEY": key } });
    let daemon = Daemon::start(json!({ "mcpServers": { "files": files("old-key") } })).await;
    let own = json!({ "name": "files", "enabled": false, "transport": "stdio", "command": "files-server", "args": [], "env": { "FILES_KEY": "new-key" } });
    daemon.post("/api/mcps", own).await;
    assert!(daemon.secrets().contains("new-key"));
    daemon.post("/api/mcps/sync", json!({})).await;
    assert!(daemon.secrets().contains("new-key") && !daemon.secrets().contains("old-key"), "{}", daemon.secrets());
}
