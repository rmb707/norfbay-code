//! Runs the scripts of this repository on stand-ins for everything they would build, sign, stop or upload.
#![cfg(unix)]

#[path = "../../../test-tools/git_settings.rs"]
mod git_settings;
mod release;
mod safe_swap;

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

/// A stand-in for nbd: answers what the scripts check, as the build whose files it serves.
const NBD: &str = r#"#!/usr/bin/env python3
import http.server, json, os
dist = os.environ["NB_CODE_WEB_DIST"]
build = json.load(open(dist + "/nb-build.json"))
class Nbd(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def answer(self, code, body):
        self.send_response(code); self.send_header("Content-Length", str(len(body))); self.end_headers()
        self.wfile.write(body)
    def do_POST(self): self.answer(200, b"{}")
    def do_GET(self):
        if self.path == "/api/health":
            self.answer(200, json.dumps({"ok": True, "pid": os.getpid(), "version": build.get("version"),
                "build_sha": build["sha"], "web_dist_sha": build["sha"], "frontend_backend_matched": True,
                "safe_to_swap": True}).encode())
        elif self.path == "/api/events/ws":
            self.send_response(101); self.end_headers(); self.close_connection = True
        elif self.path == "/api/workspace/tree": self.answer(200, b"{}")
        elif self.path.startswith("/api/"): self.answer(404, b'{"ok":false}')
        else: self.answer(200, b'<script src="/app.js"></script>')
    def log_message(self, *a): pass
host, port = os.environ["NB_CODE_BIND"].split(":")
http.server.ThreadingHTTPServer((host, int(port)), Nbd).serve_forever()
"#;

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn write_program(path: &Path, text: &str) {
    write(path, text);
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn git(folder: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com", "-C"])
        .arg(folder)
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// These tests also run inside a real release, whose settings must not reach the stand-ins.
fn without_settings(command: &mut Command) {
    for (name, _) in std::env::vars().filter(|(name, _)| name.starts_with("NB_") || name.starts_with("CARGO_")) {
        command.env_remove(name);
    }
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(20), "waited too long for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}
