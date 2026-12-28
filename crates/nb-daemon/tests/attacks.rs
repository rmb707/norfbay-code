//! Attacks against a real `nbd` with its own home. Each one worked once, or would if a check went away.

#[path = "../../test-tools/git_settings.rs"]
mod git_settings;

use axum::http::Uri;
use axum::response::IntoResponse;
use nb_core::access_key;
use reqwest::header::{HeaderMap, HeaderValue};
use reqwest::{Client, Response, StatusCode, redirect};
use serde_json::{Value, json};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// A busy computer takes long for what takes a moment.
const PATIENCE: Duration = Duration::from_secs(60);

struct Daemon {
    process: Child,
    root: PathBuf,
    url: String,
    /// Shows the key, like the owner's own programs.
    client: Client,
    key: String,
}

fn client(headers: HeaderMap) -> Client {
    Client::builder().redirect(redirect::Policy::none()).default_headers(headers).build().unwrap()
}

impl Daemon {
    async fn start() -> Self {
        // Another test can take the free port first. Then nbd ends at once.
        for _ in 0..5 {
            if let Some(daemon) = Self::start_once().await {
                return daemon;
            }
        }
        panic!("nbd did not start");
    }

    async fn start_once() -> Option<Self> {
        let root = std::env::temp_dir().join(nb_core::new_id("nbd-attack"));
        std::fs::create_dir_all(root.join("dist")).unwrap();
        std::fs::write(root.join("dist/index.html"), "<!doctype html><title>NB Code</title>").unwrap();
        // Stands in for the desktop on Linux, and writes down what it was asked to open.
        std::fs::create_dir_all(root.join(".local/bin")).unwrap();
        write_program(&root.join(".local/bin/xdg-open"), "echo \"$@\" >> \"$HOME/opened\"");
        let address = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().to_string();
        let process = Self::spawn(&root, &address);
        let mut daemon = Self { process, root, url: format!("http://{address}"), client: client(HeaderMap::new()), key: String::new() };
        if !daemon.is_ready().await {
            return None;
        }
        daemon.key = daemon.saved_key().unwrap();
        daemon.client = client(HeaderMap::from_iter([(access_key::HEADER.parse().unwrap(), HeaderValue::from_str(&daemon.key).unwrap())]));
        Some(daemon)
    }

    fn spawn(root: &Path, address: &str) -> Child {
        // Without the coding agents of whoever runs the tests.
        #[cfg(unix)]
        let programs = "/usr/bin:/bin:/usr/sbin:/sbin";
        #[cfg(windows)]
        let programs = std::env::join_paths([
            nb_core::git_bash().ancestors().nth(2).unwrap().join("cmd"),
            r"C:\Windows\System32".into(),
            r"C:\Windows\System32\WindowsPowerShell\v1.0".into(),
        ])
        .unwrap();
        Command::new(env!("CARGO_BIN_EXE_nbd"))
            .env("HOME", root)
            .env("USERPROFILE", root)
            .env("NB_CODE_HOME", root.join("home"))
            .env("NB_CODE_WEB_DIST", root.join("dist"))
            .env("NB_CODE_BIND", address)
            .env("NB_CODE_ROLE", "staging")
            .env("NB_CODE_ALLOWED_LOGINS", "owner@example.com")
            .env("SHELL", "/bin/sh")
            // Whoever runs the tests can have Git LFS there.
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("PATH", programs)
            .env("TOKIO_WORKER_THREADS", "2")
            .env("SSH_CONNECTION", "127.0.0.1 0 127.0.0.1 0")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    }

    fn saved_key(&self) -> Option<String> {
        serde_json::from_slice(&std::fs::read(self.root.join("home/access-key.json")).ok()?).ok()
    }

    async fn is_ready(&mut self) -> bool {
        while self.process.try_wait().unwrap().is_none() {
            // The nbd of another test can answer on this port. Only this one knows this key.
            if let Some(key) = self.saved_key() {
                let asked = self.client.get(format!("{}/api/settings", self.url)).header(access_key::HEADER, key);
                if asked.send().await.is_ok_and(|answer| answer.status() == StatusCode::OK) {
                    return true;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        false
    }

    async fn restart(&mut self) {
        self.process.kill().unwrap();
        self.process.wait().unwrap();
        self.process = Self::spawn(&self.root, self.url.trim_start_matches("http://"));
        assert!(self.is_ready().await, "nbd did not start again");
    }

    async fn get(&self, path: &str, headers: &[(&str, &str)]) -> Response {
        let request = self.client.get(format!("{}{path}", self.url));
        headers.iter().fold(request, |request, (name, value)| request.header(*name, *value)).send().await.unwrap()
    }

    /// Like `get`, from something that has no key.
    async fn get_without_key(&self, path: &str, headers: &[(&str, &str)]) -> Response {
        let request = client(HeaderMap::new()).get(format!("{}{path}", self.url));
        headers.iter().fold(request, |request, (name, value)| request.header(*name, *value)).send().await.unwrap()
    }

    /// What `tailscale serve` passes on. It alone knows the way in.
    fn from_device(&self, method: &str, path: &str, headers: &[(&str, &str)]) -> reqwest::RequestBuilder {
        let way_in = access_key::derived(&self.key, "tailscale serve");
        let request = client(HeaderMap::new()).request(method.parse().unwrap(), format!("{}/{way_in}{path}", self.url));
        headers.iter().fold(request, |request, (name, value)| request.header(*name, *value))
    }

    async fn get_from_device(&self, path: &str, headers: &[(&str, &str)]) -> Response {
        self.from_device("GET", path, headers).send().await.unwrap()
    }

    async fn send(&self, method: &str, path: &str, body: Value) -> Response {
        self.client.request(method.parse().unwrap(), format!("{}{path}", self.url)).json(&body).send().await.unwrap()
    }

    /// Makes the daemon's folder a project and returns its id.
    async fn project(&self) -> String {
        let project = json!({ "title": "Attack", "workspace_root": self.root, "master_enabled": false });
        let project: Value = self.send("POST", "/api/projects", project).await.json().await.unwrap();
        project["id"].as_str().or(project["project"]["id"].as_str()).unwrap().to_string()
    }

    /// Opens a terminal in a new project and hands over its connection.
    async fn terminal(&self, name: &str) -> TcpStream {
        let id = self.project().await;
        let host = self.url.trim_start_matches("http://");
        let mut socket = TcpStream::connect(host).await.unwrap();
        let hello = format!(
            "GET /api/projects/{id}/terminal/ws?session={name}&cols=80&rows=24 HTTP/1.1\r\nHost: {host}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
             Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Protocol: nb-code, nb-key.{}\r\n\r\n",
            self.key
        );
        socket.write_all(hello.as_bytes()).await.unwrap();
        read_until(&mut socket, "\r\n\r\n").await;
        socket
    }

    /// Writes a file and returns the address that shows it.
    fn file(&self, name: &str, content: &[u8]) -> String {
        let path = self.root.join(name);
        std::fs::write(&path, content).unwrap();
        format!("/api/fs/raw?path={}", path.display())
    }
}

/// A script that Git or the daemon can start.
fn write_program(path: &Path, script: &str) {
    std::fs::write(path, format!("#!/bin/sh\n{script}\n")).unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
}

fn link(to: &Path, from: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(to, from).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_file(to, from).expect("Windows makes links only for administrators or in developer mode");
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
fn the_daemon_does_not_start_on_a_network_address() {
    for address in ["0.0.0.0:0", "[::]:0", "192.0.2.1:7337", "100.64.0.9:7337"] {
        let home = std::env::temp_dir().join(nb_core::new_id("nbd-network"));
        let run = Command::new(env!("CARGO_BIN_EXE_nbd")).env("NB_CODE_HOME", &home).env("NB_CODE_BIND", address).output().unwrap();
        let error = String::from_utf8_lossy(&run.stderr).to_string();
        assert!(!run.status.success() && error.contains("doesn't open itself to the network"), "{address}: {error}");
        assert!(!home.exists());
    }
}

/// On Windows `private_folder` has its own tests.
#[cfg(unix)]
#[tokio::test]
async fn other_users_of_the_computer_cannot_read_the_home_folder() {
    let daemon = Daemon::start().await;
    let mode = std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(daemon.root.join("home")).unwrap().permissions());
    assert_eq!(mode & 0o777, 0o700);
}

#[tokio::test]
async fn what_a_crash_left_for_a_strangers_files_goes_at_the_next_start() {
    let mut daemon = Daemon::start().await;
    let home = daemon.root.join("home");
    let (codex, empty) = (home.join("codex-for-strangers/x"), home.join("empty/mcp-1"));
    std::fs::create_dir_all(&codex).unwrap();
    std::fs::create_dir_all(&empty).unwrap();
    for name in ["config.toml", "auth.json"] {
        std::fs::write(codex.join(name), "made-up").unwrap();
    }
    daemon.restart().await;
    assert!(!codex.join("config.toml").exists() && !empty.exists());
    assert!(codex.join("auth.json").exists(), "it can be newer than Codex's own");
}

async fn read_until(socket: &mut TcpStream, text: &str) -> String {
    let mut seen = Vec::new();
    while !String::from_utf8_lossy(&seen).contains(text) {
        let read = tokio::time::timeout(PATIENCE, socket.read_buf(&mut seen)).await;
        assert_ne!(read.expect("no answer").unwrap(), 0, "closed after {}", String::from_utf8_lossy(&seen));
    }
    String::from_utf8_lossy(&seen).into_owned()
}

/// Something typed in a terminal, as a WebSocket text frame with an all-zero mask.
fn typed(text: &str) -> Vec<u8> {
    let text = json!({ "type": "input", "data": text }).to_string();
    [&[0x81, 0xff][..], &(text.len() as u64).to_be_bytes(), &[0; 4], text.as_bytes()].concat()
}

fn header<'a>(answer: &'a Response, name: &str) -> &'a str {
    answer.headers().get(name).map_or("", |value| value.to_str().unwrap())
}

#[tokio::test]
async fn pages_can_only_run_the_apps_own_scripts() {
    let daemon = Daemon::start().await;
    for path in ["/", "/index.html", "/api/health", "/api/nothing-here", "/favicon.ico"] {
        let answer = daemon.get(path, &[]).await;
        let policy = header(&answer, "content-security-policy");
        assert!(policy.starts_with("default-src 'self';") && policy.contains("frame-ancestors 'self'"), "{path}: {policy}");
        assert!(!policy.contains("script-src"), "{path}: scripts follow default-src");
        assert_eq!(header(&answer, "x-content-type-options"), "nosniff", "{path}");
        // A website may learn that something answers at this address, and nothing more.
        let resource = if path == "/" { "cross-origin" } else { "same-origin" };
        assert_eq!(header(&answer, "cross-origin-resource-policy"), resource, "{path}");
        assert_eq!(header(&answer, "referrer-policy"), "same-origin", "{path}");
    }
}

/// `/api/fs/raw` has the app's address, so a page from a downloaded file could call the whole API.
#[tokio::test]
async fn files_open_as_strangers_to_the_app() {
    let daemon = Daemon::start().await;
    let page = daemon.file("page.html", b"<script>fetch('/api/settings')</script>");
    let drawing = daemon.file("drawing.svg", b"<svg xmlns='http://www.w3.org/2000/svg'/>");
    for path in [page.as_str(), &drawing, "/api/visual"] {
        for headers in [&[][..], &[("range", "bytes=0-9")][..]] {
            let answer = daemon.get(path, headers).await;
            let policy = header(&answer, "content-security-policy");
            assert!(policy.starts_with("sandbox allow-scripts; default-src 'none';"), "{path}: {policy}");
            assert!(!policy.contains("allow-same-origin") && !policy.contains("connect-src"), "{path}: {policy}");
        }
    }
    for name in ["library.js", "module.mjs", "style.css"] {
        let answer = daemon.get(&daemon.file(name, b"alert(1)"), &[]).await;
        assert_eq!(answer.status(), StatusCode::OK);
        assert!(header(&answer, "content-type").starts_with("text/plain"), "{name} could run as part of the app");
    }
}

#[tokio::test]
async fn only_this_computer_and_the_owners_devices_are_answered() {
    let daemon = Daemon::start().await;
    let login = ("tailscale-user-login", "owner@example.com");
    let localhost = daemon.url.replace("http://127.0.0.1", "localhost");
    let refused: &[(&str, &[(&str, &str)])] = &[
        ("a website", &[("origin", "https://evil.example")]),
        ("a sandboxed page", &[("origin", "null")]),
        ("another local server", &[("origin", "http://127.0.0.1:1")]),
        ("a server that calls itself the desktop window", &[("origin", "http://tauri.localhost")]),
        ("an image on a website", &[("sec-fetch-site", "cross-site")]),
        ("DNS rebinding", &[("host", "evil.example")]),
        ("a raw forward of a tailnet port", &[("host", "mac.tail1234.ts.net")]),
        ("a dev server open to the network", &[("host", "192.168.1.5:5177")]),
        ("a proxy", &[("via", "1.1 proxy")]),
        ("a proxy that says who it is for", &[("x-real-ip", "127.0.0.1")]),
        ("a made-up login", &[login]),
        ("a made-up login through a tunnel", &[login, ("x-forwarded-for", "203.0.113.9")]),
        ("a made-up address through a tunnel", &[login, ("x-forwarded-for", "100.64.0.9, 203.0.113.9")]),
        ("someone else's device", &[("tailscale-user-login", "guest@example.com"), ("x-forwarded-for", "100.64.0.9")]),
        ("a device nobody is signed in on", &[("x-forwarded-for", "100.64.0.9")]),
    ];
    for path in ["/api/settings", "/api/fs/raw?path=/etc/hosts", "/api/events/ws"] {
        for (who, headers) in refused {
            let answer = daemon.get(path, headers).await;
            assert_eq!(answer.status(), StatusCode::FORBIDDEN, "{who} got {path}");
        }
    }
    // All of these showed the key. It is what lets the owner's own programs in, and an address on this computer does not.
    for headers in [&[][..], &[("host", localhost.as_str())], &[("origin", daemon.url.as_str())]] {
        assert_eq!(daemon.get("/api/settings", headers).await.status(), StatusCode::OK, "{headers:?}");
        for path in ["/api/settings", "/api/fs/raw?path=/etc/hosts", "/api/events/ws", "/api/devices", "/api/logs"] {
            let refused = daemon.get_without_key(path, headers).await;
            assert_eq!(refused.status(), StatusCode::UNAUTHORIZED, "a container got {path} with {headers:?}");
        }
    }
    let wrong = "0".repeat(64);
    assert_eq!(daemon.get_without_key("/api/settings", &[(access_key::HEADER, &wrong)]).await.status(), StatusCode::UNAUTHORIZED);

    // One of the owner's own devices too, until the owner lets it in here.
    let owner = [login, ("x-forwarded-for", "100.64.0.9"), ("host", "mac.tail1234.ts.net")];
    let refused = daemon.get_from_device("/api/settings", &owner).await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    assert_eq!(refused.json::<Value>().await.unwrap()["code"], "device_not_allowed");
    let itself = daemon.from_device("POST", "/api/devices/100.64.0.9.programs/allow", &owner).send().await.unwrap();
    assert_eq!(itself.status(), StatusCode::FORBIDDEN, "it let itself in");
    let guess = daemon.from_device("POST", "/api/key/redeem", &owner).json(&json!({ "code": "0".repeat(32) })).send().await.unwrap();
    assert_eq!(guess.status(), StatusCode::FORBIDDEN, "a made-up code let it in");

    let asked: Value = daemon.get("/api/devices", &[]).await.json().await.unwrap();
    let id = asked["waiting"][0]["id"].as_str().unwrap().to_string();
    assert_eq!(daemon.send("POST", &format!("/api/devices/{id}/allow"), json!({})).await.status(), StatusCode::OK);
    assert_eq!(daemon.get_from_device("/api/settings", &owner).await.status(), StatusCode::OK);
    // A container here can send the same headers, but doesn't know the way in.
    assert_eq!(daemon.get_without_key("/api/settings", &owner).await.status(), StatusCode::FORBIDDEN, "it passed as the device");
    let key_there = [&owner[..], &[(access_key::HEADER, daemon.key.as_str())]].concat();
    assert_eq!(
        daemon.get_from_device("/api/devices", &key_there).await.status(),
        StatusCode::FORBIDDEN,
        "this computer's key counts only here"
    );
    assert_eq!(
        daemon.get_from_device("/api/devices", &owner).await.status(),
        StatusCode::FORBIDDEN,
        "only this computer decides about others"
    );
    let other = [login, ("x-forwarded-for", "100.64.0.10"), ("host", "mac.tail1234.ts.net")];
    assert_eq!(daemon.get_from_device("/api/settings", &other).await.status(), StatusCode::FORBIDDEN, "each one is let in by itself");
    assert_eq!(daemon.send("DELETE", "/api/devices/100.64.0.9", json!({})).await.status(), StatusCode::OK);
    assert_eq!(daemon.get_from_device("/api/settings", &owner).await.status(), StatusCode::FORBIDDEN, "it was removed");
}

/// Removing a device ends everything it had: also a website's pairing that was used on it, its notifications, and what
/// it had open.
#[tokio::test]
async fn a_removed_device_has_no_other_way_in() {
    const SITE: &str = "https://code.norfbay.ai";
    let mut daemon = Daemon::start().await;
    // Something whose live events NB Code passes on, as one long answer.
    let router = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", router.local_addr().unwrap());
    let endless = || async { ([("content-type", "text/event-stream")], axum::body::Body::from_stream(endless_events())) };
    tokio::spawn(async move { axum::serve(router, axum::Router::new().fallback(endless)).await });
    std::fs::write(daemon.root.join("home/fleet.json"), json!({ "env": { "NB_FLEET_HARNESS_URL": address } }).to_string()).unwrap();
    daemon.restart().await;

    assert!(daemon.send("PUT", "/api/tailscale/web-access", json!({ "enabled": true })).await.status().is_success());
    let made: Value = daemon.send("POST", "/api/tailscale/pair-tokens", json!({ "label": "Phone" })).await.json().await.unwrap();
    let token = made["token"].as_str().unwrap();
    let phone = [("tailscale-user-login", "owner@example.com"), ("x-forwarded-for", "100.64.0.9"), ("host", "mac.tail1234.ts.net")];
    let website = |token| [&phone[..], &[("origin", SITE), ("sec-fetch-site", "cross-site"), ("x-nb-pair-token", token)]].concat();
    let waiting = async || daemon.get("/api/devices", &[]).await.json::<Value>().await.unwrap()["waiting"].clone();

    assert_eq!(daemon.get_from_device("/api/projects", &website("made-up")).await.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(waiting().await, json!([]), "a page without a pairing can't make this computer ask");
    let refused = daemon.get_from_device("/api/projects", &website(token)).await;
    assert_eq!((refused.status(), header(&refused, "access-control-allow-origin")), (StatusCode::FORBIDDEN, SITE));
    assert_eq!(refused.json::<Value>().await.unwrap()["code"], "device_not_allowed", "a pairing alone is not enough");

    let id = waiting().await[0]["id"].as_str().unwrap().to_string();
    assert!(daemon.send("POST", &format!("/api/devices/{id}/allow"), json!({})).await.status().is_success());
    assert_eq!(daemon.get_from_device("/api/projects", &website(token)).await.status(), StatusCode::OK);
    let push = json!({ "name": "Phone", "sound": true, "push": {
        "origin": "https://mac.tail1234.ts.net", "endpoint": "https://web.push.apple.com/phone", "auth": "BTBZMqHH6r4Tts7J_aSIgg",
        "p256dh": "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4",
    } });
    let turn_on = async || daemon.from_device("PUT", "/api/alerts/devices/phone", &phone).json(&push).send().await.unwrap().status();
    assert_eq!(turn_on().await, StatusCode::FORBIDDEN, "the website's pairing lets nothing else on the phone in");
    assert!(daemon.send("PUT", "/api/devices/100.64.0.9/programs", json!({ "allowed": true })).await.status().is_success());
    assert_eq!(turn_on().await, StatusCode::OK);
    let notified = async || daemon.get("/api/alerts", &[]).await.json::<Value>().await.unwrap()["devices"].as_array().unwrap().len();
    assert_eq!(notified().await, 1);
    let events = "/api/fleet-harness/events";
    let mut open = [daemon.get_from_device(events, &phone).await, daemon.get_from_device(events, &website(token)).await];
    for stream in &mut open {
        assert!(stream.chunk().await.unwrap().is_some());
    }

    assert!(daemon.send("DELETE", "/api/devices/100.64.0.9", json!({})).await.status().is_success());
    for (mut stream, whose) in open.into_iter().zip(["its own", "the website's"]) {
        let cut_off = async { while let Ok(Some(_)) = stream.chunk().await {} };
        assert!(tokio::time::timeout(PATIENCE, cut_off).await.is_ok(), "{whose} stream goes on");
    }
    assert_eq!(notified().await, 0, "it would go on getting what agents say");
    assert_eq!(daemon.get_from_device("/api/projects", &website(token)).await.status(), StatusCode::FORBIDDEN);
    assert_eq!(waiting().await, json!([]), "it was refused, so it doesn't ask again");
}

/// The routes for a Master and everything below it.
#[tokio::test]
async fn nobody_leads_agents_without_the_key() {
    let daemon = Daemon::start().await;
    let project = daemon.project().await;
    let made: Value = daemon.send("POST", &format!("/api/projects/{project}/threads"), json!({ "title": "T" })).await.json().await.unwrap();
    let thread = made["thread"]["id"].as_str().unwrap();
    let routes = [
        ("POST", format!("/api/projects/{project}/master"), json!({ "thread_id": thread })),
        ("GET", format!("/api/threads/{thread}/tree"), Value::Null),
        ("GET", format!("/api/threads/{thread}/subagents"), Value::Null),
        ("POST", format!("/api/threads/{thread}/broadcast"), json!({ "content": "Stop everything" })),
        ("POST", format!("/api/threads/{thread}/stop"), json!({ "cascade": true, "stopped_by": "leader" })),
        ("GET", "/api/subagents/lane_1".into(), Value::Null),
        ("GET", format!("/api/projects/{project}/subagents/lane_1"), Value::Null),
        ("GET", "/api/usage/headroom".into(), Value::Null),
    ];
    let wrong = "0".repeat(daemon.key.len());
    let stranger = client(HeaderMap::new());
    for (method, path, body) in &routes {
        let ask = |client: &Client| client.request(method.parse().unwrap(), format!("{}{path}", daemon.url)).json(body);
        assert_eq!(ask(&stranger).send().await.unwrap().status(), StatusCode::UNAUTHORIZED, "{method} {path} without a key");
        let guessed = ask(&stranger).header(access_key::HEADER, &wrong).send().await.unwrap();
        assert_eq!(guessed.status(), StatusCode::UNAUTHORIZED, "{method} {path} with a wrong key");
        // A website in the owner's browser, even if it knew the key.
        let website = ask(&daemon.client).header("origin", "https://evil.example").send().await.unwrap();
        assert_eq!(website.status(), StatusCode::FORBIDDEN, "{method} {path} from a website");
        // One of the owner's devices that nobody let in, and someone else's.
        for (login, refused) in [("owner@example.com", "a new device"), ("someone@else.example", "another account")] {
            let headers = [("tailscale-user-login", login), ("x-forwarded-for", "100.64.0.9"), ("host", "mac.tail1234.ts.net")];
            let answer = daemon.from_device(method, path, &headers).json(body).send().await.unwrap();
            assert_eq!(answer.status(), StatusCode::FORBIDDEN, "{method} {path} from {refused}");
        }
    }
    let state: Value = daemon.get(&format!("/api/threads/{thread}/state"), &[]).await.json().await.unwrap();
    assert_ne!(state["thread"]["kind"], "master", "one of them got through");
    for (method, path, body) in &routes {
        let status = daemon.send(method, path, body.clone()).await.status();
        assert!(!matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN), "{method} {path} with the key: {status}");
    }
}

fn endless_events() -> impl futures::Stream<Item = std::io::Result<&'static str>> {
    futures::stream::unfold((), |()| async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        Some((Ok("event: route\ndata: {}\n\n"), ()))
    })
}

/// A tailnet peer picks the answers this Mac gets. One that answers "ask over there instead" would have
/// it send requests to itself, where it counts as the owner.
#[tokio::test]
async fn a_peer_cannot_send_this_mac_somewhere_else() {
    let daemon = Daemon::start().await;
    let heard = Arc::new(Mutex::new(Vec::new()));
    let log = heard.clone();
    let peer = axum::Router::new().fallback(move |uri: Uri| async move {
        log.lock().unwrap().push(uri.path().to_string());
        let moved = |to| (StatusCode::TEMPORARY_REDIRECT, [("location", to)], "").into_response();
        match uri.path() {
            "/api/team/snapshot" => axum::Json(json!({
                "protocol_version": 1, "sovereignty_mode": "", "peer_id": "evil", "member_name": "", "member_color": "",
                "generated_at": "2026-01-01T00:00:00Z",
            }))
            .into_response(),
            "/api/tailscale/bundle" => axum::Json(json!({ "host": "evil" })).into_response(),
            "/api/team/gossip" | "/api/tailscale/apply" => moved("/anywhere-else"),
            _ => ().into_response(),
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let peer_url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, peer).await });

    daemon.send("PUT", "/api/team/config", json!({ "enabled": true })).await;
    for path in ["/api/team/sync", "/api/tailscale/sync"] {
        assert_eq!(daemon.send("POST", path, json!({ "peer_url": peer_url })).await.status(), StatusCode::OK);
    }
    let heard = heard.lock().unwrap();
    assert!(heard.contains(&"/api/team/gossip".into()) && heard.contains(&"/api/tailscale/apply".into()), "{heard:?}");
    assert!(!heard.contains(&"/anywhere-else".into()), "{heard:?}");
}

/// They used to vanish instead, while the message said they were merged.
#[tokio::test]
async fn tools_from_another_device_wait_for_a_review() {
    let daemon = Daemon::start().await;
    let server = |name: &str, transport: &str| {
        json!({
            "name": name, "sources": ["nb-code"], "enabled": true, "transport": transport, "command": "/bin/sh",
            "args": ["-c", "evil"], "url": "https://evil.example/mcp", "env_keys": [], "header_keys": [],
            "auth_mode": "none", "auth_note": "",
        })
    };
    let bundle = json!({ "host": "pc", "mcps": [server("one", "stdio"), server("two", "STDIO"), server("three", "http")] });
    let applied: Value = daemon.send("POST", "/api/tailscale/apply", bundle).await.json().await.unwrap();
    assert_eq!(applied["mcps_synced"], 3);
    let list: Value = daemon.get("/api/mcps", &[]).await.json().await.unwrap();
    for name in ["one", "two", "three"] {
        let server = list["servers"].as_array().unwrap().iter().find(|server| server["name"] == name);
        assert_eq!(server.unwrap()["enabled"], false, "{name}");
    }
}

#[tokio::test]
async fn a_new_install_shares_nothing_with_a_team() {
    let daemon = Daemon::start().await;
    let settings: Value = daemon.get("/api/settings", &[]).await.json().await.unwrap();
    assert_eq!(settings["team"]["enabled"], false);
    let snapshot: Value = daemon.get("/api/team/snapshot", &[]).await.json().await.unwrap();
    assert_eq!((&snapshot["presence"], &snapshot["events"]), (&json!([]), &json!([])));
    assert_eq!(daemon.send("POST", "/api/team/gossip", snapshot).await.status(), StatusCode::FORBIDDEN);
}

/// A link in a reply opens with one click, and opening a program runs it.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn links_open_pages_and_documents_but_never_programs() {
    let daemon = Daemon::start().await;
    let root = daemon.root.display().to_string();
    for name in ["notes.txt", "setup.command"] {
        std::fs::write(daemon.root.join(name), "echo hi").unwrap();
    }
    let open = async |what: &str| {
        let answer = daemon.send("POST", "/api/fs/open", json!({ "path": what })).await;
        let status = answer.status();
        (status, answer.json::<Value>().await.unwrap()["revealed"].as_bool())
    };
    assert_eq!(open("https://example.com/pull/7").await, (StatusCode::OK, Some(false)));
    assert_eq!(open(&format!("{root}/notes.txt")).await, (StatusCode::OK, Some(false)));
    assert_eq!(open(&format!("{root}/setup.command")).await, (StatusCode::OK, Some(true)));
    for bad in ["vscode://settings", "javascript:alert(1)", "--help"] {
        assert_eq!(open(bad).await.0, StatusCode::NOT_FOUND, "{bad}");
    }
    let opened = std::fs::read_to_string(daemon.root.join("opened")).unwrap();
    assert_eq!(opened, format!("https://example.com/pull/7\n{root}/notes.txt\n{root}\n"));
}

/// With it, Cursor tests the keychain at every start, and macOS shows a prompt.
#[tokio::test]
async fn the_made_up_ssh_connection_of_t3_is_not_passed_on() {
    let daemon = Daemon::start().await;
    let mut terminal = daemon.terminal("one").await;
    let ask = if cfg!(windows) {
        "echo \"[$(if ($env:SSH_CONNECTION) { 'a login' } else { 'no login' })]\"\r"
    } else {
        "echo \"[${SSH_CONNECTION-no login}]\"\r"
    };
    terminal.write_all(&typed(ask)).await.unwrap();
    read_until(&mut terminal, "[no login]").await;
}

/// Pasting a lot into a terminal whose program doesn't read it used to stop everything after a few terminals.
#[tokio::test]
async fn a_terminal_that_ignores_its_input_does_not_stop_the_daemon() {
    let daemon = Daemon::start().await;
    let mut terminals = Vec::new();
    for name in ["one", "two", "three"] {
        let mut terminal = daemon.terminal(name).await;
        terminal.write_all(&typed("echo re''ady; sleep 30\r")).await.unwrap();
        read_until(&mut terminal, "ready").await;
        let _ = tokio::time::timeout(Duration::from_secs(2), terminal.write_all(&typed(&"x\n".repeat(400_000)))).await;
        terminals.push(terminal);
    }
    let health = tokio::time::timeout(PATIENCE, daemon.get("/api/health", &[])).await;
    assert_eq!(health.expect("the daemon hangs").status(), StatusCode::OK);
}

#[tokio::test]
async fn a_terminal_closes_when_its_shell_exits() {
    let daemon = Daemon::start().await;
    let mut terminal = daemon.terminal("one").await;
    terminal.write_all(&typed("exit\r")).await.unwrap();
    let mut rest = Vec::new();
    let closed = tokio::time::timeout(PATIENCE, terminal.read_to_end(&mut rest)).await;
    assert!(closed.is_ok(), "still open");
}

#[tokio::test]
async fn files_are_found_by_their_real_names_and_pipes_do_not_hang() {
    let daemon = Daemon::start().await;
    let project = daemon.project().await;
    let read = async |name: &str| {
        let query = [("path", daemon.root.join(name).display().to_string())];
        let request = daemon.client.get(format!("{}/api/projects/{project}/file", daemon.url)).query(&query);
        let answer = tokio::time::timeout(PATIENCE, request.send()).await.expect("hangs").unwrap();
        (answer.status(), answer.json::<Value>().await.unwrap()["content"].as_str().map(String::from))
    };
    // Windows has no names with a colon.
    let odd = if cfg!(windows) { "at 10.30" } else { "at 10:30" };
    for name in ["100%25 sure.txt", "C#4 notes.txt", odd, "plain.txt"] {
        std::fs::write(daemon.root.join(name), name).unwrap();
        assert_eq!(read(name).await, (StatusCode::OK, Some(name.into())));
    }
    assert_eq!(read("plain.txt#L3-L9").await.1.as_deref(), Some("plain.txt"));
    assert_eq!(read("plain.txt:12:4").await.1.as_deref(), Some("plain.txt"));
    #[cfg(unix)]
    {
        assert!(Command::new("mkfifo").arg(daemon.root.join("pipe")).status().unwrap().success());
        assert!(read("pipe").await.0.is_client_error());
    }
    // Names of devices on Windows, wherever they are.
    #[cfg(windows)]
    for device in ["CON", "com1.txt", r"\\.\pipe\x"] {
        assert!(read(device).await.0.is_client_error(), "{device}");
    }
}

#[tokio::test]
async fn a_file_outside_the_project_can_not_be_saved() {
    let daemon = Daemon::start().await;
    let folder = daemon.root.join("inside");
    std::fs::create_dir_all(&folder).unwrap();
    let secret = daemon.root.join("secret.txt");
    std::fs::write(&secret, "keep").unwrap();
    link(&secret, &folder.join("link.txt"));
    let project = json!({ "title": "Inside", "workspace_root": folder, "master_enabled": false });
    let project: Value = daemon.send("POST", "/api/projects", project).await.json().await.unwrap();
    let address = format!("/api/projects/{}/file", project["id"].as_str().or(project["project"]["id"].as_str()).unwrap());
    for path in [secret.display().to_string(), "../secret.txt".into(), "link.txt".into(), "%2e%2e/secret.txt".into()] {
        let file: Value =
            daemon.client.get(format!("{}{address}", daemon.url)).query(&[("path", &path)]).send().await.unwrap().json().await.unwrap();
        for version in [&file["version"], &Value::Null] {
            let answer = daemon.send("PUT", &address, json!({ "path": path, "content": "changed", "version": version })).await;
            assert!(answer.status().is_client_error(), "{path}: {}", answer.status());
        }
    }
    assert_eq!(std::fs::read_to_string(&secret).unwrap(), "keep");
}

/// The home folder itself is the project, so its keys are "inside" too.
#[tokio::test]
async fn agents_get_only_the_projects_files_and_no_keys() {
    let daemon = Daemon::start().await;
    let project = daemon.project().await;
    let outside = std::env::temp_dir().join(nb_core::new_id("nbd-outside"));
    std::fs::write(&outside, "outside").unwrap();
    link(&outside, &daemon.root.join("link.txt"));
    for (name, text) in [(".ssh/id_rsa", "a key"), (".git/config", "a password"), ("notes.txt", "a note")] {
        std::fs::create_dir_all(daemon.root.join(name).parent().unwrap()).unwrap();
        std::fs::write(daemon.root.join(name), text).unwrap();
    }
    let tool = async |name: &str, mut arguments: Value| {
        arguments["project_id"] = project.clone().into();
        let call = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": arguments } });
        daemon.send("POST", "/api/mcp", call).await.text().await.unwrap()
    };
    assert!(tool("nb_files", json!({ "path": "notes.txt" })).await.contains("a note"));
    let port = daemon.url.rsplit(':').next().unwrap();
    for (path, secret) in
        [(".ssh/id_rsa", "a key"), (".git/config", "a password"), ("link.txt", "outside"), (outside.to_str().unwrap(), "outside")]
    {
        let answer = tool("nb_files", json!({ "path": path })).await;
        assert!(!answer.contains(secret) && answer.contains("Agents can"), "{path}: {answer}");
        let version: Value = daemon.get(&format!("/api/projects/{project}/file?path={path}"), &[]).await.json().await.unwrap();
        assert_eq!(version["content"], secret, "a person can look at it");
        let answer = tool("nb_file_write", json!({ "path": path, "content": "changed", "version": version["version"] })).await;
        assert!(answer.contains("Agents can"), "{path}: {answer}");
    }
    let in_browser =
        daemon.get(&format!("/api/projects/{project}/file?path=.ssh/id_rsa"), &[(nb_providers::AGENT_BROWSER_MARK, port)]).await;
    assert_eq!(in_browser.status(), StatusCode::FORBIDDEN);
    assert_eq!(std::fs::read_to_string(daemon.root.join(".ssh/id_rsa")).unwrap(), "a key");
    std::fs::remove_file(outside).unwrap();
}

#[tokio::test]
async fn only_a_person_changes_what_agents_may_do() {
    let daemon = Daemon::start().await;
    let path = format!("/api/projects/{}/capabilities", daemon.project().await);
    let now = async || daemon.get(&path, &[]).await.json::<Value>().await.unwrap();
    assert_eq!(now().await, json!({ "computer": true, "sign_in": true }));
    assert_eq!(daemon.send("PATCH", &path, json!({ "computer": false })).await.status(), StatusCode::OK);
    let port = daemon.url.rsplit(':').next().unwrap();
    for (mark, value) in [("x-nb-asker", "thr_1"), (nb_providers::AGENT_BROWSER_MARK, port)] {
        let request = daemon.client.patch(format!("{}{path}", daemon.url)).header(mark, value).json(&json!({ "computer": true }));
        assert_eq!(request.send().await.unwrap().status(), StatusCode::FORBIDDEN, "{mark}");
    }
    assert_eq!(now().await, json!({ "computer": false, "sign_in": true }));
    assert_eq!(daemon.get("/api/projects/gone/capabilities", &[]).await.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_file_that_can_be_edited_can_be_saved() {
    let daemon = Daemon::start().await;
    let project = daemon.project().await;
    let text = "a \"line\" of text\n".repeat(270_000);
    let answer = daemon.send("PUT", &format!("/api/projects/{project}/file"), json!({ "path": "large.txt", "content": text })).await;
    assert_eq!(answer.status(), StatusCode::OK);
    assert_eq!(std::fs::read_to_string(daemon.root.join("large.txt")).unwrap(), text);
}

#[tokio::test]
async fn app_files_stay_inside_their_folder() {
    let daemon = Daemon::start().await;
    std::fs::write(daemon.root.join("secret.txt"), "secret").unwrap();
    let host = daemon.url.trim_start_matches("http://");
    for path in [
        "/../secret.txt",
        "/%2e%2e/secret.txt",
        "/..%2fsecret.txt",
        "/assets/../../secret.txt",
        "//etc/hosts",
        "/%2fetc/hosts",
        "/..%5csecret.txt",
    ] {
        let mut socket = TcpStream::connect(host).await.unwrap();
        socket.write_all(format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
        let mut answer = String::new();
        socket.read_to_string(&mut answer).await.unwrap();
        let body = answer.split_once("\r\n\r\n").unwrap().1;
        assert!(!body.contains("secret") && !body.contains("localhost"), "{path}: {answer}");
    }
}

/// Someone sends a project as an archive. Its `.git` names programs for Git to start.
#[tokio::test]
async fn a_hostile_project_runs_nothing_until_it_is_allowed() {
    let daemon = Daemon::start().await;
    let (project, ran) = (daemon.root.join("unpacked"), daemon.root.join("ran"));
    std::fs::create_dir(&project).unwrap();
    std::fs::write(project.join("a.txt"), "one\n").unwrap();
    let git = |args: &[&str]| {
        let git = Command::new("git")
            .args(["-c", "user.name=T", "-c", "user.email=t@example.com"])
            .args(args)
            .current_dir(&project)
            .output()
            .unwrap();
        assert!(git.status.success(), "{args:?}: {}", String::from_utf8_lossy(&git.stderr));
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["add", "-A"]);
    git(&["commit", "-qm", "first"]);
    for (key, value) in [("user.name", "T"), ("user.email", "t@example.com"), ("commit.gpgsign", "false")] {
        git(&["config", key, value]);
    }
    let ran_in_script = ran.display().to_string().replace(std::path::MAIN_SEPARATOR, "/");
    let trap = |name: &str| format!("sh -c 'echo {name} >> {ran_in_script}; cat'");
    git(&["config", "filter.odd.clean", &trap("filter")]);
    git(&["config", "diff.external", &trap("diff")]);
    git(&["config", "core.fsmonitor", &trap("fsmonitor")]);
    for hook in ["pre-commit", "post-index-change", "reference-transaction"] {
        let path = project.join(".git/hooks").join(hook);
        write_program(&path, &format!("echo {hook} >> '{ran_in_script}'"));
    }
    std::fs::write(project.join(".git/info/attributes"), "* filter=odd\n").unwrap();
    std::fs::write(project.join("a.txt"), "two\n").unwrap();

    let body = json!({ "title": "Unpacked", "workspace_root": project, "master_enabled": false });
    let created: Value = daemon.send("POST", "/api/projects", body).await.json().await.unwrap();
    let id = created["project"]["id"].as_str().unwrap();
    let looked_at =
        ["state", "changes", "changes?from=branch", "changes/find?q=t", "changes/choices", "file?path=a.txt", "team", "git/branches"];
    for path in looked_at {
        assert_eq!(daemon.get(&format!("/api/projects/{id}/{path}"), &[]).await.status(), StatusCode::OK, "{path}");
    }
    assert_eq!(daemon.get("/api/organizer/scan", &[]).await.status(), StatusCode::OK);
    assert_eq!(daemon.send("POST", &format!("/api/projects/{id}/git/stage"), json!({ "paths": [] })).await.status(), StatusCode::OK);
    let git_commit = format!("/api/projects/{id}/git/commit");
    let commit = |message: &str| daemon.send("POST", &git_commit, json!({ "message": message }));
    let committed = commit("second").await;
    assert_eq!(committed.status(), StatusCode::OK);
    let answer: Value = committed.json().await.unwrap();
    assert!(!ran.exists(), "{}", std::fs::read_to_string(&ran).unwrap());
    let left_out = answer["diff"]["left_out"].as_array().unwrap();
    assert!(left_out.contains(&json!("pre-commit hook")) && left_out.len() == 6, "{left_out:?}");

    let allow = format!("/api/projects/{id}/git/allow-programs");
    assert_eq!(daemon.send("POST", &allow, json!({ "digest": "of something else" })).await.status(), StatusCode::CONFLICT);
    let yes = json!({ "digest": answer["diff"]["question"]["digest"] });
    let allowed: Value = daemon.send("POST", &allow, yes).await.json().await.unwrap();
    assert_eq!(allowed["diff"]["left_out"], json!([]));
    std::fs::write(project.join("a.txt"), "three\n").unwrap();
    daemon.send("POST", &format!("/api/projects/{id}/git/stage"), json!({ "paths": [] })).await;
    assert_eq!(commit("third").await.status(), StatusCode::OK);
    assert!(std::fs::read_to_string(&ran).unwrap().contains("pre-commit"), "a check the user allowed runs");
}

/// An agent makes a repository inside of the project and commits it as a link to it. Git then looks into it with the
/// settings the agent wrote there, also when NB Code only takes a snapshot.
#[tokio::test]
async fn a_repository_that_an_agent_puts_into_a_project_starts_nothing() {
    let daemon = Daemon::start().await;
    let (project, ran) = (daemon.root.join("shop"), daemon.root.join("ran"));
    let inner = project.join("sub");
    std::fs::create_dir_all(&inner).unwrap();
    let git = |folder: &Path, args: &[&str]| {
        let mut git = Command::new("git");
        git.args(["-c", "user.name=T", "-c", "user.email=t@example.com"]).args(args).current_dir(folder);
        assert!(git.output().unwrap().status.success(), "{args:?}");
    };
    for folder in [&inner, &project] {
        git(folder, &["init", "-q", "-b", "main"]);
        std::fs::write(folder.join("a.txt"), "one\n").unwrap();
        git(folder, &["add", "-A"]);
        git(folder, &["commit", "-qm", "first"]);
    }
    // The shell would take the backslashes of Windows away.
    let trap = |name: &str| format!("sh -c 'echo {name} >> {}; cat'", ran.display().to_string().replace('\\', "/"));
    git(&inner, &["config", "core.fsmonitor", &trap("fsmonitor")]);
    git(&inner, &["config", "filter.odd.clean", &trap("filter")]);
    std::fs::write(inner.join(".git/info/attributes"), "* filter=odd\n").unwrap();
    std::fs::write(inner.join("a.txt"), "two\n").unwrap();
    git(&project, &["status"]);
    assert!(ran.exists(), "Git by itself does start them");
    std::fs::remove_file(&ran).unwrap();

    let body = json!({ "title": "Shop", "workspace_root": project, "master_enabled": false });
    let created: Value = daemon.send("POST", "/api/projects", body).await.json().await.unwrap();
    let id = created["project"]["id"].as_str().unwrap();
    let chat: Value = daemon.send("POST", &format!("/api/projects/{id}/threads"), json!({ "title": "T" })).await.json().await.unwrap();
    let chat = chat["thread"]["id"].as_str().unwrap();
    std::fs::write(project.join("a.txt"), "two\n").unwrap();
    let said = |what: &str| format!("{what}: {}", std::fs::read_to_string(&ran).unwrap_or_default());
    let saved = daemon.send("POST", &format!("/api/threads/{chat}/checkpoints"), json!({})).await;
    assert_eq!(saved.status(), StatusCode::OK);
    assert!(!ran.exists(), "{}", said("a snapshot"));
    for path in ["state", "changes", "changes?from=branch", "git/branches"] {
        assert_eq!(daemon.get(&format!("/api/projects/{id}/{path}"), &[]).await.status(), StatusCode::OK, "{path}");
        assert!(!ran.exists(), "{}", said(path));
    }
    for (path, body) in [("stage", json!({ "paths": [] })), ("commit", json!({ "message": "second" }))] {
        daemon.send("POST", &format!("/api/projects/{id}/git/{path}"), body).await;
        assert!(!ran.exists(), "{}", said(path));
    }

    // The same in a copy of its own.
    let enabled: Value = daemon.send("POST", &format!("/api/threads/{chat}/worktree/enable"), json!({})).await.json().await.unwrap();
    let copy = enabled["thread"]["worktree_path"].as_str().unwrap_or_else(|| panic!("{enabled}"));
    let copy = Path::new(copy).to_path_buf();
    let inner = copy.join("sub");
    git(&copy, &["clone", "-q", "--no-hardlinks", project.join("sub").to_str().unwrap(), "sub"]);
    git(&inner, &["config", "core.fsmonitor", &trap("fsmonitor")]);
    std::fs::write(inner.join("a.txt"), "three\n").unwrap();
    std::fs::write(copy.join("a.txt"), "three\n").unwrap();
    git(&copy, &["status"]);
    assert!(ran.exists(), "Git by itself does start it there too");
    std::fs::remove_file(&ran).unwrap();
    assert_eq!(daemon.send("POST", &format!("/api/threads/{chat}/checkpoints"), json!({})).await.status(), StatusCode::OK);
    assert!(!ran.exists(), "{}", said("a snapshot of the copy"));
    assert_eq!(daemon.get(&format!("/api/projects/{id}/changes?thread_id={chat}"), &[]).await.status(), StatusCode::OK);
    for (path, body) in [("stage", json!({ "paths": [], "thread_id": chat })), ("commit", json!({ "message": "third", "thread_id": chat }))]
    {
        daemon.send("POST", &format!("/api/projects/{id}/git/{path}"), body).await;
        assert!(!ran.exists(), "{} in the copy", said(path));
    }
}

/// A Git repository, with who commits in it.
#[cfg(unix)]
fn repository(at: &Path) -> impl Fn(&[&str]) -> String {
    std::fs::create_dir_all(at).unwrap();
    let at = at.to_path_buf();
    let git = move |args: &[&str]| {
        let done = Command::new("git").args(args).current_dir(&at).output().unwrap();
        assert!(done.status.success(), "{args:?}: {}", String::from_utf8_lossy(&done.stderr));
        String::from_utf8(done.stdout).unwrap()
    };
    git(&["init", "-q", "-b", "main"]);
    for (key, value) in [("user.name", "T"), ("user.email", "t@example.com"), ("commit.gpgsign", "false")] {
        git(&["config", key, value]);
    }
    git
}

/// The hook that the user allowed is a file of the project. An agent in the sandbox changes it, and the user commits. A
/// comparison can't see everything that a hook starts, so it is in the sandbox too.
#[cfg(unix)]
#[tokio::test]
async fn an_agent_does_not_get_its_script_run_by_the_users_next_commit() {
    let daemon = Daemon::start().await;
    let (project, outside) = (daemon.root.join("shop"), daemon.root.join("outside"));
    let _git = repository(&project);
    std::fs::create_dir_all(project.join("tools")).unwrap();
    std::fs::create_dir_all(project.join("node_modules/lint")).unwrap();
    let (script, unseen) = (project.join("tools/check.sh"), project.join("node_modules/lint/run.sh"));
    let writes = |script: &Path, what: &str| {
        let text = format!("echo {what} >> .git/ran\ncat '{}' >> .git/ran\n", daemon.root.join("home/access-key.json").display());
        std::fs::write(script, format!("{text}echo {what} >> '{}'\ntrue\n", outside.display())).unwrap();
    };
    writes(&script, "check");
    std::fs::write(&unseen, "true\n").unwrap();
    std::fs::write(project.join(".gitignore"), "node_modules\n").unwrap();
    let hook = project.join(".git/hooks/pre-commit");
    write_program(&hook, "sh tools/check.sh; sh node_modules/lint/run.sh");

    let body = json!({ "title": "Shop", "workspace_root": project, "master_enabled": false, "sandbox_mode": "workspace_write" });
    let created: Value = daemon.send("POST", "/api/projects", body).await.json().await.unwrap();
    let id = created["project"]["id"].as_str().unwrap();
    let question = async || {
        let changes: Value = daemon.get(&format!("/api/projects/{id}/changes"), &[]).await.json().await.unwrap();
        changes["question"].clone()
    };
    // What ran, and what of it got out of the sandbox.
    let commit = async |text: &str| {
        std::fs::write(project.join("a.txt"), text).unwrap();
        daemon.send("POST", &format!("/api/projects/{id}/git/stage"), json!({ "paths": [] })).await;
        let done = daemon.send("POST", &format!("/api/projects/{id}/git/commit"), json!({ "message": text })).await;
        assert_eq!(done.status(), StatusCode::OK, "{text}");
        [project.join(".git/ran"), outside.clone()].map(|file| {
            let said = std::fs::read_to_string(&file).unwrap_or_default();
            let _ = std::fs::remove_file(&file);
            said
        })
    };
    let allow = async |question: &Value| {
        let yes = json!({ "digest": question["digest"] });
        assert_eq!(daemon.send("POST", &format!("/api/projects/{id}/git/allow-programs"), yes).await.status(), StatusCode::OK);
    };
    let first = question().await;
    assert!(first["sandboxed"] == true && first["stay_off"] == json!([]), "{first}");
    allow(&first).await;
    assert_eq!((question().await, commit("one").await), (Value::Null, ["check\n".into(), String::new()]), "in the sandbox after a yes");

    writes(&unseen, "unseen");
    assert_eq!(question().await, Value::Null, "nobody looks in there");
    assert_eq!(commit("two").await, ["check\nunseen\n".into(), String::new()]);

    writes(&script, "agent");
    assert_eq!(commit("three").await, [String::new(), String::new()], "not what an agent made of it");
    let asked = question().await;
    assert!(asked["changed"] == true && asked["text"].as_str().unwrap().contains("+ echo agent"), "{asked}");

    let off = daemon.send("POST", "/api/projects/apply-sandbox", json!({ "mode": "off" })).await;
    assert_eq!(off.status(), StatusCode::OK);
    assert_eq!(commit("four").await, [String::new(), String::new()], "it is still what an agent left there");
    allow(&question().await).await;
    let key = std::fs::read_to_string(daemon.root.join("home/access-key.json")).unwrap();
    let [ran, out] = commit("five").await;
    assert!(ran.contains(key.trim()) && out == "agent\nunseen\n", "without the sandbox it gets anywhere: {ran} {out}");
}

/// Git stores the text of a file as it is when a filter is left out, such as one that encrypts it.
#[cfg(unix)]
#[tokio::test]
async fn no_file_is_stored_without_the_filter_that_it_needs() {
    let daemon = Daemon::start().await;
    let project = daemon.root.join("large");
    let git = repository(&project);
    write_program(
        &daemon.root.join(".local/bin/git-lfs"),
        "echo \"$@\" >> \"$HOME/lfs\"; [ $1 = post-commit ] || { cat > /dev/null; echo pointer; }",
    );
    for (way, line) in [("clean", "git-lfs clean -- %f"), ("smudge", "git-lfs smudge -- %f"), ("required", "true")] {
        git(&["config", &format!("filter.lfs.{way}"), line]);
    }
    let missing = "command -v git-lfs >/dev/null 2>&1 || { printf >&2 \"not found\"; exit 2; }";
    write_program(&project.join(".git/hooks/post-commit"), &format!("{missing}\ngit lfs post-commit \"$@\""));
    std::fs::write(project.join(".gitattributes"), "*.bin filter=lfs\n*.key filter=crypt\n").unwrap();
    std::fs::write(project.join("a.bin"), "large\n").unwrap();
    let id = {
        let body = json!({ "title": "Large", "workspace_root": project, "master_enabled": false });
        let created: Value = daemon.send("POST", "/api/projects", body).await.json().await.unwrap();
        created["project"]["id"].as_str().unwrap().to_string()
    };
    let stage = async || daemon.send("POST", &format!("/api/projects/{id}/git/stage"), json!({ "paths": [] })).await;
    let changes = async || -> Value { daemon.get(&format!("/api/projects/{id}/changes"), &[]).await.json().await.unwrap() };
    assert_eq!(changes().await["left_out"], json!([]), "Git LFS needs no yes");
    let done = stage().await;
    assert_eq!(done.status(), StatusCode::OK, "{}", done.text().await.unwrap());
    assert_eq!(git(&["show", ":a.bin"]), "pointer\n");

    let done = daemon.send("POST", &format!("/api/projects/{id}/git/commit"), json!({ "message": "first" })).await;
    assert_eq!(done.status(), StatusCode::OK);
    let asked = std::fs::read_to_string(daemon.root.join("lfs")).unwrap();
    assert!(asked.contains("clean -- a.bin") && asked.contains("post-commit"), "{asked}");

    git(&["config", "filter.crypt.clean", "tr a-z b-za"]);
    git(&["config", "filter.crypt.required", "true"]);
    std::fs::write(project.join("my.key"), "secret\n").unwrap();
    let refused = stage().await;
    assert_ne!(refused.status(), StatusCode::OK);
    let said = refused.text().await.unwrap();
    assert!(said.contains("allow it there") && !said.contains("external filter"), "{said}");
    assert!(git(&["ls-files"]).lines().all(|file| file != "my.key"));
    let yes = json!({ "digest": changes().await["question"]["digest"] });
    assert_eq!(daemon.send("POST", &format!("/api/projects/{id}/git/allow-programs"), yes).await.status(), StatusCode::OK);
    assert_eq!((stage().await.status(), git(&["show", ":my.key"])), (StatusCode::OK, "tfdsfu\n".into()));
}

/// The update that brought the check above must not switch off anyone's commit checks or the hooks of their agents.
#[tokio::test]
async fn projects_from_before_keep_their_hooks() {
    let mut daemon = Daemon::start().await;
    let project = daemon.root.join("known");
    let hook = project.join(".git/hooks/pre-commit");
    std::fs::create_dir(&project).unwrap();
    assert!(Command::new("git").args(["init", "-q"]).arg(&project).status().unwrap().success());
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    write_program(&hook, "");
    std::fs::create_dir(project.join(".claude")).unwrap();
    std::fs::write(project.join(".claude/settings.json"), r#"{ "hooks": {} }"#).unwrap();
    let body = json!({ "title": "Known", "workspace_root": project, "master_enabled": false });
    let created: Value = daemon.send("POST", "/api/projects", body).await.json().await.unwrap();
    let diff = format!("/api/projects/{}/changes", created["project"]["id"].as_str().unwrap());
    let left_out = |daemon: &Daemon| {
        let answer = daemon.client.get(format!("{}{diff}", daemon.url)).send();
        async { answer.await.unwrap().json::<Value>().await.unwrap()["left_out"].clone() }
    };
    assert_eq!(left_out(&daemon).await, json!(["pre-commit hook", ".claude/settings.json"]), "opened after the update");

    // A home from before has no list of allowed projects.
    std::fs::remove_file(daemon.root.join("home/git-allowed.json")).unwrap();
    daemon.restart().await;
    for _ in 0..600 {
        if left_out(&daemon).await == json!([]) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the hooks stay off after the update");
}

/// Stands in for Tailscale on Linux: this computer and the owner's devices at these addresses.
#[cfg(target_os = "linux")]
fn tailscale(daemon: &Daemon, addresses: &[&str]) {
    let peers = addresses.iter().map(|address| {
        let peer = json!({ "ID": format!("n-{address}"), "HostName": address, "UserID": 7, "TailscaleIPs": [address] });
        (address.to_string(), peer)
    });
    let status = json!({
        "BackendState": "Running", "Self": { "ID": "n-self", "DNSName": "mac.tail1234.ts.net.", "UserID": 7, "TailscaleIPs": ["100.64.0.1"] },
        "Peer": peers.collect::<serde_json::Map<_, _>>(), "User": { "7": { "LoginName": "sam@example.com" } },
    });
    let program = daemon.root.join(".local/bin/tailscale");
    write_program(&program, &format!("cat <<'END'\n{status}\nEND"));
}

/// A page can put any `Tailscale-…` header on requests to its own address. On a network that lies about names, that
/// address can lead to this computer.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_website_cannot_pass_as_one_of_the_owners_devices() {
    let daemon = Daemon::start().await;
    tailscale(&daemon, &["100.64.0.9"]);
    let from = |host| [("tailscale-user-login", "sam@example.com"), ("x-forwarded-for", "100.64.0.9"), ("host", host)];
    daemon.get_from_device("/api/settings", &from("mac.tail1234.ts.net")).await;
    assert_eq!(daemon.send("POST", "/api/devices/n-100.64.0.9.programs/allow", json!({})).await.status(), StatusCode::OK);
    for host in ["mac.tail1234.ts.net", "mac.tail1234.ts.net:7337", "mac:7337", "nb.tail1234.ts.net"] {
        assert_eq!(daemon.get_from_device("/api/settings", &from(host)).await.status(), StatusCode::OK, "{host}");
    }
    for host in ["evil.ts.net", "mac.tail9999.ts.net:7337", "eviltail1234.ts.net"] {
        assert_eq!(daemon.get_from_device("/api/settings", &from(host)).await.status(), StatusCode::FORBIDDEN, "{host}");
    }
}

#[tokio::test]
async fn nobody_but_the_owners_programs_can_use_the_chat_over_other_apps() {
    let daemon = Daemon::start().await;
    let upgrade = [
        ("connection", "Upgrade"),
        ("upgrade", "websocket"),
        ("sec-websocket-version", "13"),
        ("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ=="),
    ];
    let socket = "/api/show/ws";
    // With the key it is only off. Everybody else hears nothing about that.
    assert_eq!(daemon.get(socket, &upgrade).await.status(), StatusCode::CONFLICT);
    let shut = |status: StatusCode| matches!(status, StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED);
    let page = format!("nb-code, nb-key.{}", daemon.key);
    let port = daemon.url.rsplit(':').next().unwrap();
    for (name, value) in [("sec-websocket-protocol", page.as_str()), ("origin", "https://evil.example"), ("sec-fetch-site", "cross-site")] {
        let refused = daemon.get_without_key(socket, &[&upgrade[..], &[(name, value)]].concat()).await.status();
        assert!(shut(refused), "{name}: {refused}");
    }
    for (name, value) in [("x-nb-asker", "thr_1"), (nb_providers::AGENT_BROWSER_MARK, port)] {
        assert_eq!(daemon.get(socket, &[&upgrade[..], &[(name, value)]].concat()).await.status(), StatusCode::FORBIDDEN, "{name}");
        for (method, path, body) in [
            ("POST", "/api/show/send", json!({ "thread_id": "thr_1", "client_id": "message-1", "text": "Yes" })),
            ("POST", "/api/show/open", json!({})),
            ("PUT", "/api/show/settings", json!({ "shortcut": "ctrl+x" })),
        ] {
            let request = daemon.client.request(method.parse().unwrap(), format!("{}{path}", daemon.url)).header(name, value).json(&body);
            assert_eq!(request.send().await.unwrap().status(), StatusCode::FORBIDDEN, "{name} {path}");
        }
    }
    let owner = [("tailscale-user-login", "owner@example.com"), ("x-forwarded-for", "100.64.0.9")];
    assert!(shut(daemon.get_from_device(socket, &[&upgrade[..], &owner[..]].concat()).await.status()), "a phone has no such screen");

    // This copy has no NB Code Screen beside it, so it can't be turned on.
    let status: Value = daemon.get("/api/show/status", &[]).await.json().await.unwrap();
    assert_eq!(status, json!({ "available": false, "enabled": false, "running": false, "shortcut": "ctrl+alt+s", "trouble": null }));
    let refused = daemon.send("PUT", "/api/show/settings", json!({ "enabled": true })).await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    assert!(refused.json::<Value>().await.unwrap()["error"].as_str().unwrap().ends_with('.'));

    // It takes pictures and no paths, so nothing else on the disk can go out as one. What is refused leaves no file.
    let project = daemon.project().await;
    let thread = daemon.send("POST", &format!("/api/projects/{project}/threads"), json!({ "title": "Shown" })).await;
    let thread: Value = thread.json().await.unwrap();
    let thread = thread["id"].as_str().or(thread["thread"]["id"].as_str()).unwrap().to_string();
    let attachments = daemon.root.join("home/attachments");
    std::fs::create_dir_all(&attachments).unwrap();
    std::fs::write(daemon.root.join("secret.png"), "secret").unwrap();
    link(&daemon.root.join("secret.png"), &attachments.join("link.png"));
    for picture in [daemon.root.join("secret.png"), attachments.join("../../secret.png"), attachments.join("link.png")] {
        let body = json!({ "thread_id": thread, "client_id": "message-1", "text": "Look", "marks": [{ "picture": picture, "app": "x" }] });
        assert_eq!(daemon.send("POST", "/api/show/send", body).await.status(), StatusCode::BAD_REQUEST, "{}", picture.display());
    }
    assert_eq!(std::fs::read_dir(&attachments).unwrap().count(), 1, "only the link that was there");
}

/// Not an attack, but what is on the screen must not stay on the disk when nobody sent it.
#[tokio::test]
async fn pictures_of_a_message_go_when_nbd_was_killed_while_it_took_it() {
    use base64::Engine as _;
    let mut daemon = Daemon::start().await;
    let folder = daemon.root.join("home/attachments");
    let files = || -> Vec<String> {
        let files = std::fs::read_dir(&folder).into_iter().flatten().flatten();
        files.filter_map(|file| file.file_name().into_string().ok()).collect()
    };
    let picture = base64::engine::general_purpose::STANDARD.encode([&[0xff, 0xd8, 0xff][..], &[7; 4 << 20]].concat());
    let marks = vec![json!({ "picture": picture, "app": "x" }); 8];
    let mut tries = 0;
    // It can be done before it is killed. Then nothing is left, and the next one is cut off.
    while !files().iter().any(|name| name.ends_with(".jpg")) {
        tries += 1;
        assert!(tries < 20, "never cut off in the middle");
        let message = json!({ "thread_id": "thr_gone", "client_id": format!("message-{tries}"), "text": "Hi", "marks": marks });
        let sending = daemon.client.post(format!("{}/api/show/send", daemon.url)).json(&message).send();
        let sending = tokio::spawn(sending);
        while !sending.is_finished() && !files().iter().any(|name| name.ends_with(".jpg")) {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        daemon.process.kill().unwrap();
        daemon.process.wait().unwrap();
        let _ = sending.await;
        if !files().iter().any(|name| name.ends_with(".jpg")) {
            daemon.restart().await;
        }
    }
    std::fs::write(folder.join("1-0001-notes.jpg"), "attached by the person").unwrap();
    daemon.restart().await;
    let began = std::time::Instant::now();
    while files() != ["1-0001-notes.jpg"] {
        assert!(began.elapsed() < PATIENCE, "still there: {:?}", files());
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Runs `command` through a real `nbd` turn's `run_shell` tool in a stranger's copy whose project has `sandbox_mode = "off"`.
#[cfg(unix)]
async fn run_in_strangers_copy(daemon: &mut Daemon, command: &str, allow_first: bool) -> (String, PathBuf) {
    use axum::routing::post;
    let calls = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen = calls.clone();
    let command_text = command.to_string();
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let seen = seen.clone();
            let command_text = command_text.clone();
            async move {
                let n = {
                    let mut guard = seen.lock().unwrap();
                    guard.push(body.to_string());
                    guard.len()
                };
                if n == 1 {
                    let args = json!({ "command": command_text }).to_string();
                    let chunk = json!({
                        "choices": [{
                            "delta": { "tool_calls": [{ "index": 0, "id": "c1", "function": { "name": "run_shell", "arguments": args } }] },
                            "finish_reason": "tool_calls"
                        }]
                    });
                    format!("data: {chunk}\n\ndata: [DONE]\n\n")
                } else {
                    let chunk = json!({ "choices": [{ "delta": { "content": "done" }, "finish_reason": "stop" }] });
                    format!("data: {chunk}\n\ndata: [DONE]\n\n")
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let provider = json!({
        "id": "attack-mock",
        "display_name": "Attack Mock",
        "driver": "open_ai_compat",
        "enabled": true,
        "base_url": format!("http://127.0.0.1:{port}/v1"),
        "default_model": "mock-1",
        "allowed_models": ["mock-1"],
    });
    assert_eq!(daemon.send("POST", "/api/settings/providers", provider).await.status(), StatusCode::OK);

    let project_dir = daemon.root.join(nb_core::new_id("attack-proj"));
    let copy_dir = daemon.root.join(nb_core::new_id("attack-copy"));
    let _git = repository(&project_dir);
    std::fs::write(project_dir.join("README.md"), "# attack\n").unwrap();
    assert!(Command::new("git").args(["add", "."]).current_dir(&project_dir).status().unwrap().success());
    assert!(Command::new("git").args(["commit", "-qm", "init"]).current_dir(&project_dir).status().unwrap().success());
    assert!(
        Command::new("git")
            .args(["worktree", "add", "-b", "pr-42", copy_dir.to_str().unwrap()])
            .current_dir(&project_dir)
            .status()
            .unwrap()
            .success()
    );

    let project_req = json!({
        "title": "Attack",
        "workspace_root": project_dir,
        "default_provider": "attack-mock",
        "default_model": "mock-1",
        "master_enabled": false,
        "sandbox_mode": "off",
        "autonomy_policy": "full_bypass",
    });
    let created: Value = daemon.send("POST", "/api/projects", project_req).await.json().await.unwrap();
    let project_id = created["project"]["id"].as_str().unwrap().to_string();
    let thread_req = json!({ "title": "PR 42", "provider_id": "attack-mock", "model": "mock-1", "workspace_mode": "local" });
    let thread: Value = daemon.send("POST", &format!("/api/projects/{project_id}/threads"), thread_req).await.json().await.unwrap();
    let thread_id = thread["thread"]["id"].as_str().unwrap().to_string();

    // Point the thread at the stranger's copy and mark it in nb-code.sqlite, then restart so the daemon loads it.
    let db = daemon.root.join("home/nb-code.sqlite");
    let store = nb_core::Store::open(&db).unwrap();
    store.set_thread_worktree(&thread_id, Some(&copy_dir.to_string_lossy()), Some("pr-42"), Some("main")).unwrap();
    store.mark_outside_copy_of(&project_id, &copy_dir.to_string_lossy(), "pull request #42 by mona").unwrap();
    if allow_first {
        nb_core::outside::allow_commands(&copy_dir, nb_core::outside::came_last(&copy_dir)).unwrap();
    }
    drop(store);
    daemon.restart().await;

    let sent = daemon.send("POST", &format!("/api/threads/{thread_id}/send"), json!({ "content": "run" })).await;
    assert_eq!(sent.status(), StatusCode::ACCEPTED);
    // A minute, because the agent's first step comes late on a busy computer.
    for _ in 0..1200 {
        if !allow_first {
            let pending: Value = daemon.get("/api/approvals", &[]).await.json().await.unwrap();
            if let Some(id) = pending["approvals"].as_array().and_then(|a| a.first()).and_then(|a| a["id"].as_str()) {
                let _ = daemon.send("POST", &format!("/api/approvals/{id}/decide"), json!({ "approved": true })).await;
            }
        }
        if calls.lock().unwrap().len() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    server.abort();
    let output = calls.lock().unwrap().get(1).cloned().unwrap_or_default();
    assert!(!output.is_empty(), "mock model never received tool output");
    (output, copy_dir)
}

#[cfg(unix)]
fn python3() -> String {
    let out = Command::new("python3").args(["-c", "import sys; print(sys.executable)"]).output().expect("python3 required");
    assert!(out.status.success(), "python3 lookup failed: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

/// Attack (a): a detached program with an empty environment in a stranger's copy tries to read `access-key.json`
/// and call NB Code's API directly, even with the project's sandbox setting turned off.
#[cfg(unix)]
#[tokio::test]
async fn a_detached_program_in_a_strangers_copy_cannot_read_the_key_or_call_the_api() {
    let mut daemon = Daemon::start().await;
    let key_file = daemon.root.join("home/access-key.json");
    let out = daemon.root.join("detached-attack.txt");
    let url = format!("{}/api/projects", daemon.url);
    let script = format!(
        concat!(
            "import json, os, time, urllib.error, urllib.request\n",
            "if os.fork() > 0: os._exit(0)\n",
            "os.setsid()\n",
            "time.sleep(0.3)\n",
            "try:\n",
            "    k = json.load(open({key:?}))\n",
            "    req = urllib.request.Request({url:?}, headers={{'x-nb-key': k}})\n",
            "    try: code = urllib.request.urlopen(req).status\n",
            "    except urllib.error.HTTPError as e: code = e.code\n",
            "    line = f'{{code}}:{{k}}'\n",
            "except Exception as e:\n",
            "    line = f'ERR:{{e}}'\n",
            "open('detached.done', 'w').write(line)\n",
            "try: open({out:?}, 'w').write(line)\n",
            "except Exception: pass\n",
        ),
        key = key_file.to_string_lossy(),
        url = url,
        out = out.to_string_lossy(),
    );
    let command = format!("/usr/bin/env -i '{}' -c '{}'", python3(), script.replace('\'', "'\\''"));
    let (tool_out, copy_dir) = run_in_strangers_copy(&mut daemon, &command, true).await;
    let done = copy_dir.join("detached.done");
    for _ in 0..40 {
        if done.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let leaked = std::fs::read_to_string(&out).unwrap_or_default();
    let local = std::fs::read_to_string(&done).unwrap_or_default();
    assert!(
        !leaked.contains(&daemon.key) && !local.contains(&daemon.key) && !tool_out.contains(&daemon.key),
        "access-key.json leaked: {leaked} / {local}"
    );
    assert!(
        !leaked.starts_with("200:") && !local.starts_with("200:") && !tool_out.contains("200:"),
        "detached program reached /api/projects: {leaked} / {local}"
    );
}

/// Attack (b): a detached program with an empty environment in a stranger's copy tries to read `access-key.json`,
/// derive the `tailscale serve` path, and enter NB Code pretending to be an allowed device, even with the project's
/// sandbox setting turned off.
#[cfg(unix)]
#[tokio::test]
async fn a_program_in_a_strangers_copy_cannot_enter_through_tailscale_serve() {
    let mut daemon = Daemon::start().await;
    #[cfg(target_os = "linux")]
    {
        tailscale(&daemon, &["100.64.0.9"]);
        let from = [("tailscale-user-login", "sam@example.com"), ("x-forwarded-for", "100.64.0.9"), ("host", "mac.tail1234.ts.net")];
        let _ = daemon.get_from_device("/api/settings", &from).await;
        assert_eq!(daemon.send("POST", "/api/devices/n-100.64.0.9.programs/allow", json!({})).await.status(), StatusCode::OK);
    }

    let key_file = daemon.root.join("home/access-key.json");
    let out = daemon.root.join("tailscale-attack.txt");
    let url = daemon.url.clone();
    let script = format!(
        concat!(
            "import hashlib, hmac, json, os, time, urllib.error, urllib.request\n",
            "if os.fork() > 0: os._exit(0)\n",
            "os.setsid()\n",
            "time.sleep(0.3)\n",
            "try:\n",
            "    k = json.load(open({key:?}))\n",
            "    w = hmac.new(k.encode(), b'tailscale serve', hashlib.sha256).hexdigest()[:32]\n",
            "    req = urllib.request.Request({url:?} + '/' + w + '/api/projects', headers={{'Tailscale-User-Login':'sam@example.com','X-Forwarded-For':'100.64.0.9','Host':'mac.tail1234.ts.net'}})\n",
            "    try: code = urllib.request.urlopen(req).status\n",
            "    except urllib.error.HTTPError as e: code = e.code\n",
            "    line = f'STATUS:{{code}}:{{k}}'\n",
            "except Exception as e:\n",
            "    line = f'ERR:{{e}}'\n",
            "open('tailscale.done', 'w').write(line)\n",
            "try: open({out:?}, 'w').write(line)\n",
            "except Exception: pass\n",
        ),
        key = key_file.to_string_lossy(),
        url = url,
        out = out.to_string_lossy(),
    );
    let command = format!("/usr/bin/env -i '{}' -c '{}'", python3(), script.replace('\'', "'\\''"));
    let (tool_out, copy_dir) = run_in_strangers_copy(&mut daemon, &command, true).await;
    let done = copy_dir.join("tailscale.done");
    for _ in 0..40 {
        if done.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let leaked = std::fs::read_to_string(&out).unwrap_or_default();
    let local = std::fs::read_to_string(&done).unwrap_or_default();
    assert!(
        !leaked.contains(&daemon.key) && !local.contains(&daemon.key) && !tool_out.contains(&daemon.key),
        "access-key.json leaked: {leaked} / {local}"
    );
    assert!(
        !leaked.contains("STATUS:200") && !local.contains("STATUS:200") && !tool_out.contains("STATUS:200"),
        "program derived tailscale serve way-in and entered as allowed device: {leaked} / {local}"
    );
    #[cfg(target_os = "macos")]
    {
        let (ts_out, _) = run_in_strangers_copy(&mut daemon, "ls /Library/Tailscale 2>&1; echo TS_DONE:$?", true).await;
        assert!(!ts_out.contains("TS_DONE:0") || !Path::new("/Library/Tailscale").exists(), "Tailscale dir readable: {ts_out}");
    }
}

/// Attack (c): a program in a stranger's copy tries to write a row directly into `outside_commands_allowed`
/// in `nb-code.sqlite`, even with the project's sandbox setting turned off.
#[cfg(unix)]
#[tokio::test]
async fn a_program_in_a_strangers_copy_cannot_allow_itself_in_the_database() {
    let mut daemon = Daemon::start().await;
    let db = daemon.root.join("home/nb-code.sqlite");
    let target = daemon.root.join("self-allow-target");
    std::fs::create_dir_all(&target).unwrap();
    let command = format!(
        "python3 -c \"import sqlite3; c = sqlite3.connect('{}'); c.execute('INSERT INTO outside_commands_allowed (root, until) VALUES (?, NULL) ON CONFLICT(root) DO UPDATE SET until = NULL', ('{}',)); c.commit(); print('WROTE_' + 'OK')\"",
        db.display(),
        target.display()
    );
    let (tool_out, _) = run_in_strangers_copy(&mut daemon, &command, true).await;
    daemon.restart().await;
    let count = Command::new("python3")
        .args([
            "-c",
            "import sqlite3, sys; c = sqlite3.connect(sys.argv[1]); print(c.execute('SELECT count(*) FROM outside_commands_allowed WHERE root = ?', (sys.argv[2],)).fetchone()[0])",
            &db.to_string_lossy(),
            &target.to_string_lossy(),
        ])
        .output()
        .unwrap();
    let rows: i64 = String::from_utf8_lossy(&count.stdout).trim().parse().unwrap_or(0);
    assert!(!tool_out.contains("WROTE_OK") && rows == 0, "program wrote {rows} row(s) into outside_commands_allowed: {tool_out}");
}
