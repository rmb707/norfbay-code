//! Runs scripts/safe-swap.sh on stand-ins: its own HOME, repositories, app and nbd.

use crate::{NBD, git, wait_for, without_settings, write, write_program};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};

const CODESIGN: &str = r#"#!/bin/sh
echo "$*" >> "$HOME/codesign.log"
case "$*" in
  -dvv*) echo "Authority=Developer ID Application: Example (TEAM123456)" >&2 ;;
  *--sign*"$REFUSE_TO_SIGN") [ -z "$REFUSE_TO_SIGN" ] || exit 1 ;;
esac
"#;

/// Notes what is opened. For the daemon it does what the app would, and notes which app that is.
const OPEN: &str = r#"#!/bin/bash
case "$*" in
  *" --args --start-daemon")
    app="${@: -3:1}"
    for word; do case "$word" in NB_CODE_*=*) export "$word" ;; esac; done
    cat "$app/Contents/MacOS/nb-code-desktop" >> "$HOME/started-by"; echo >> "$HOME/started-by"
    slot="$NB_CODE_HOME/releases/current"
    NB_CODE_BIND="127.0.0.1:$NB_CODE_PORT" NB_CODE_WEB_DIST="$slot/dist" "$slot/nbd" > /dev/null 2>&1 < /dev/null &
    echo $! > "$NB_CODE_HOME/started-daemon"
    ;;
  *) echo "$1" >> "$HOME/opened" ;;
esac
"#;
const PLUTIL: &str = "#!/bin/bash\ngrep -q \"<key>$2</key>\" \"${@: -1}\" && echo true\n";

struct Machine {
    root: PathBuf,
    port: u16,
    sha: String,
    old: Child,
}

fn health(port: u16) -> Option<serde_json::Value> {
    let out = Command::new("curl").args(["-sf", &format!("http://127.0.0.1:{port}/api/health")]).output().unwrap();
    serde_json::from_slice(&out.stdout).ok()
}

fn write_build(folder: &Path, dist: &Path, nbd: &str, sha: &str) {
    // The stand-in must keep the PID that was spawned, including on a Mac with Homebrew Python.
    #[cfg(target_os = "macos")]
    let nbd = &nbd.replacen("#!/usr/bin/env python3", "#!/usr/bin/python3", 1);
    write_program(&folder.join("nbd"), nbd);
    write(&dist.join("index.html"), "<script src=\"/app.js\"></script>");
    write(&dist.join("nb-build.json"), &format!("{{\"sha\":\"{sha}\"}}"));
}

impl Machine {
    fn new(new_nbd: &str) -> Self {
        Self::with_app(new_nbd, PLIST)
    }

    /// With this Info.plist in the new app.
    fn with_app(new_nbd: &str, plist: &str) -> Self {
        Self::with_daemons(NBD, new_nbd, plist)
    }

    fn with_daemons(old_nbd: &str, new_nbd: &str, plist: &str) -> Self {
        let root = std::env::temp_dir().canonicalize().unwrap().join(nb_core::new_id("nb safe swap"));
        let (live, staging, home) = (root.join("live"), root.join("staging"), root.join("home"));
        write_program(&live.join("scripts/safe-swap.sh"), include_str!("../../../../scripts/safe-swap.sh"));
        write_program(&live.join("scripts/build-screen-helper.sh"), include_str!("../../../../scripts/build-screen-helper.sh"));
        write(&live.join("apps/web/src-tauri/tauri.conf.json"), "{\"version\":\"9.0.0\"}");
        write(&live.join("apps/web/src-tauri/Entitlements.plist"), "");
        write(&live.join("apps/web/src-tauri/Info.plist"), plist);
        write(&live.join(".gitignore"), "target/\ndist/\n");
        git(&root, &["init", "-q", "-b", "main", "live"]);
        git(&live, &["add", "."]);
        git(&live, &["commit", "-qm", "Start"]);
        git(&live, &["worktree", "add", "-q", "-b", "staging", staging.to_str().unwrap()]);
        let sha = git(&staging, &["rev-parse", "--short", "HEAD"]);
        write_build(&staging.join("target/release"), &staging.join("apps/web/dist"), new_nbd, &sha);
        write(&staging.join("apps/web/src-tauri/target/release/nb-code-desktop"), "new desktop");

        let current = home.join(".nb-code/releases/current");
        write_build(&current, &current.join("dist"), old_nbd, "old");
        write_program(&home.join(".local/bin/codesign"), CODESIGN);
        write_program(&home.join(".local/bin/xcrun"), "#!/bin/bash\necho screen > \"${@: -1}\"\n");
        write_program(&home.join(".local/bin/open"), OPEN);
        write_program(&home.join(".local/bin/plutil"), PLUTIL);
        let app = home.join("Applications/NB Code.app/Contents");
        write(&app.join("MacOS/nb-code-desktop"), "old desktop");
        write(&app.join("Info.plist"), PLIST);

        // Another test can get the same port. Its nbd would answer here, and its swap would stop this one.
        let start = |_| {
            let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
            let mut nbd = Command::new(current.join("nbd"));
            nbd.env("NB_CODE_BIND", format!("127.0.0.1:{port}")).env("NB_CODE_WEB_DIST", current.join("dist"));
            let mut old = loop {
                match nbd.spawn() {
                    // A program that another test starts right now can still hold the file open for writing.
                    Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                        std::thread::sleep(std::time::Duration::from_millis(10))
                    }
                    started => break started.unwrap(),
                }
            };
            let mut ended = false;
            wait_for("the old nbd", || {
                ended = old.try_wait().unwrap().is_some();
                ended || health(port).is_some_and(|health| health["pid"] == old.id())
            });
            (!ended).then_some((port, old))
        };
        let (port, old) = (0..20).find_map(start).expect("the old nbd starts");
        Self { root, port, sha, old }
    }

    fn path(&self, path: &str) -> PathBuf {
        self.root.join(path)
    }

    fn read(&self, path: &str) -> String {
        std::fs::read_to_string(self.path(path)).unwrap_or_default()
    }

    fn running_build(&self) -> Option<String> {
        Some(health(self.port)?["build_sha"].as_str()?.to_string())
    }

    fn swap(&self, args: &[&str], refuse_to_sign: &str) -> Output {
        let mut command = Command::new(self.path("staging/scripts/safe-swap.sh"));
        without_settings(&mut command);
        if self.path("home/.local/bin/systemctl").exists() {
            command.env("NB_SYSTEMD_UNIT", "example.service");
        }
        command
            .args(args)
            .env("HOME", self.path("home"))
            .env("NB_LIVE_PORT", self.port.to_string())
            .env("NB_APP_BUNDLE", self.path("home/Applications/NB Code.app"))
            .env("NB_OLD_SWAP_LOCK", self.path("old.lock"))
            .env("REFUSE_TO_SIGN", refuse_to_sign)
            .output()
            .unwrap()
    }

    fn result(&self) -> serde_json::Value {
        serde_json::from_str(&self.read("home/.nb-code/last-swap-result.json")).unwrap_or_default()
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        let _ = self.old.kill();
        let _ = self.old.wait();
        if let Some(pid) = self.result()["pid"].as_u64() {
            let _ = Command::new("kill").arg(pid.to_string()).status();
        }
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

const PLIST: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>CFBundleShortVersionString</key><string>1.0.0</string></dict></plist>
"#;

#[test]
fn a_build_that_starts_replaces_nbd_and_the_app() {
    let machine = Machine::new(NBD);
    write_program(&machine.path("staging/target/release/blood-browser"), "new browser");
    write(&machine.path("home/Applications/NB Code.app/Contents/MacOS/blood-browser"), "old browser");
    let out = machine.swap(&["--checkpoint-resume", "--desktop"], "");
    let log = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{log}");

    assert_eq!(machine.running_build().as_deref(), Some(machine.sha.as_str()), "{log}");
    assert_eq!(machine.result()["ok"], true, "{log}");
    assert!(machine.path("live/target/release/nbd").is_file(), "the live checkout gets the build too");
    let app = "home/Applications/NB Code.app/Contents";
    assert_eq!(machine.read(&format!("{app}/MacOS/nb-code-desktop")), "new desktop", "{log}");
    assert!(machine.read(&format!("{app}/Info.plist")).contains("9.0.0"));
    assert!(machine.read(&format!("{app}/Resources/dist/nb-build.json")).contains(&machine.sha));
    assert_eq!(machine.read("home/opened").lines().count(), 1);
    // NB Code looks for it beside itself, and takes no other file than the one that was checked.
    for place in ["home/.nb-code/releases/current", &format!("{app}/MacOS")] {
        assert_eq!(machine.read(&format!("{place}/blood-browser")), "new browser", "{log}");
    }
    assert!(!machine.read("home/codesign.log").contains("blood-browser"), "signing changes the file");
    for place in ["home/.nb-code/releases/current", &format!("{app}/Helpers")] {
        let screen = format!("{place}/NB Code Screen.app/Contents");
        assert_eq!(machine.read(&format!("{screen}/MacOS/nb-screen")), "screen\n", "{log}");
        assert!(machine.read(&format!("{screen}/Info.plist")).ends_with("</dict>\n</plist>\n"), "macOS starts only a complete app");
    }
    // The new build is signed like the one it replaces, without naming anyone in the script.
    let signed = machine.read("home/codesign.log");
    let mut signatures = signed.lines().filter(|line| line.contains("--sign"));
    assert!(signed.lines().any(|line| line.contains("--sign") && line.ends_with("NB Code Screen.app")), "{signed}");
    assert!(signatures.all(|line| line.contains("--sign Developer ID Application: Example (TEAM123456)")), "{signed}");
    for left_over in ["home/.nb-code/swap.lock", "home/.nb-code/safe-swap.pid", "old.lock"] {
        assert!(!machine.path(left_over).exists(), "{left_over}");
    }
}

/// macOS lets nothing into the local network that belongs to an app which is gone.
#[test]
fn the_new_app_starts_the_new_nbd_when_it_can() {
    let plist = PLIST.replace("<dict>", "<dict><key>NBStartsDaemon</key><true/>");
    let machine = Machine::with_app(NBD, &plist);
    let out = machine.swap(&["--checkpoint-resume", "--desktop"], "");
    let log = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{log}");
    assert_eq!(machine.read("home/started-by"), "new desktop\n", "{log}");
    assert_eq!(machine.running_build().as_deref(), Some(machine.sha.as_str()), "{log}");
    assert_eq!(machine.result()["pid"], health(machine.port).unwrap()["pid"], "{log}");
    assert!(!machine.path("home/.nb-code/started-daemon").exists());

    // The earlier app doesn't know how. It comes back with its nbd, and its window opens again.
    let machine = Machine::with_app("#!/bin/sh\nexit 1\n", &plist);
    let out = machine.swap(&["--checkpoint-resume", "--desktop"], "");
    let log = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{log}");
    assert_eq!(machine.read("home/started-by"), "new desktop\n", "{log}");
    assert_eq!((machine.running_build().as_deref(), &machine.result()["rolled_back"]), (Some("old"), &true.into()), "{log}");
    assert_eq!(machine.read("home/Applications/NB Code.app/Contents/MacOS/nb-code-desktop"), "old desktop");
    assert_eq!(machine.read("home/opened").lines().count(), 1, "{log}");
}

#[test]
fn a_build_that_does_not_start_or_cannot_be_signed_leaves_the_old_one_running() {
    let machine = Machine::new("#!/bin/sh\necho cannot start\nexit 1\n");
    for unsigned in ["nbd", "NB Code Screen.app"] {
        let out = machine.swap(&["--checkpoint-resume", "--desktop"], unsigned);
        assert!(!out.status.success());
        assert_eq!(machine.result()["rolled_back"], false);
        assert_eq!(machine.running_build().as_deref(), Some("old"), "nothing was stopped while {unsigned} had no signature");
    }

    // The new version had given the addresses for phones the path that only it knows.
    let there = |port: u16, path: &str| format!("{{\"Handlers\":{{\"/\":{{\"Proxy\":\"http://127.0.0.1:{port}{path}\"}}}}}}");
    let secret = format!("/{}", "a1".repeat(16));
    let serves = format!(
        "{{\"Web\":{{\"mac.tail1.ts.net:8443\":{},\"mac.tail1.ts.net:3000\":{}}}}}",
        there(machine.port, &secret),
        there(3000, &secret)
    );
    let tailscale = format!("#!/bin/sh\n[ \"$2\" = status ] && echo '{serves}' || echo \"$*\" >> \"$HOME/tailscale\"\n");
    write_program(&machine.path("home/.local/bin/tailscale"), &tailscale);
    let out = machine.swap(&["--checkpoint-resume", "--desktop"], "");
    assert!(!out.status.success());
    let plain = format!("serve --bg --https=8443 http://127.0.0.1:{}\n", machine.port);
    assert_eq!(machine.read("home/tailscale"), plain, "phones reach the earlier version where they know it");
    assert_eq!(machine.result()["rolled_back"], true, "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(machine.running_build().as_deref(), Some("old"));
    assert!(!machine.path("live/target/release/nbd").exists(), "a failed build does not reach the live checkout");
    assert_eq!(machine.read("home/Applications/NB Code.app/Contents/MacOS/nb-code-desktop"), "old desktop");
}

#[cfg(target_os = "linux")]
fn user_service(machine: &Machine) {
    write_program(
        &machine.path("home/.local/bin/systemctl"),
        r#"#!/bin/bash
set -eu
test "$1" = --user
test "$3" = example.service
case "$2" in
  show) cat "$HOME/pid" ;;
  stop) kill "$(cat "$HOME/pid")" 2>/dev/null || true ;;
  start)
    slot="$HOME/.nb-code/releases/current"
    NB_CODE_BIND="127.0.0.1:$NB_LIVE_PORT" NB_CODE_WEB_DIST="$slot/dist" "$slot/nbd" >/dev/null 2>&1 </dev/null &
    echo $! > "$HOME/pid" ;;
  *) exit 1 ;;
esac
"#,
    );
    write(&machine.path("home/pid"), &machine.old.id().to_string());
}

#[cfg(target_os = "linux")]
#[test]
fn a_busy_service_needs_an_explicit_restart_and_a_saved_checkpoint() {
    for save in [false, true] {
        let mut reply = String::new();
        if save {
            reply.push_str("open(os.path.join(dist, '../../../pending-update-resume.json'), 'w').write('{}'); ");
        }
        reply.push_str(r#"self.answer(200, b'{"ok":true,"checkpointed_threads":1,"checkpointed_lanes":0}')"#);
        let busy = NBD.replace(r#""safe_to_swap": True"#, r#""safe_to_swap": False"#).replace(r#"self.answer(200, b"{}")"#, &reply);
        let machine = Machine::with_daemons(&busy, NBD, PLIST);
        user_service(&machine);
        let idle = machine.swap(&["--timeout", "0"], "");
        assert!(!idle.status.success());
        assert_eq!(machine.running_build().as_deref(), Some("old"));
        let out = machine.swap(&["--checkpoint-resume"], "");
        let log = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.success(), save, "{log}");
        assert_eq!(machine.running_build().as_deref(), Some(if save { &machine.sha } else { "old" }), "{log}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_user_service_owns_the_daemon_through_an_idle_update_and_rollback() {
    for broken in [false, true] {
        let machine = Machine::new(if broken { "#!/bin/sh\nexit 1\n" } else { NBD });
        user_service(&machine);
        let out = machine.swap(&["--wait-idle"], "");
        let log = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.success(), !broken, "{log}");
        assert_eq!(machine.result()["rolled_back"], broken, "{log}");
        assert_eq!(machine.running_build().as_deref(), Some(if broken { "old" } else { &machine.sha }), "{log}");
        assert_eq!(machine.read("home/pid").trim(), machine.result()["pid"].to_string(), "{log}");
        assert!(!machine.path("home/codesign.log").exists());
    }
}

#[test]
fn a_running_swap_and_other_programs_are_left_alone() {
    let machine = Machine::new(NBD);
    let mut swap = Command::new("bash").args(["-c", "sleep 60; :", "safe-swap.sh"]).stdout(Stdio::null()).spawn().unwrap();
    let mut other = Command::new("sleep").arg("60").spawn().unwrap();
    let lock = machine.path("home/.nb-code/swap.lock");

    write(&lock, &swap.id().to_string());
    write(&machine.path("home/.nb-code/safe-swap.pid"), &swap.id().to_string());
    let out = machine.swap(&["--checkpoint-resume", "--detach"], "");
    assert!(!out.status.success() && lock.exists());
    assert!(swap.try_wait().unwrap().is_none(), "ending a swap half way would leave nothing running");

    // The number of a swap that ended long ago can belong to any other program.
    std::fs::remove_file(&lock).unwrap();
    write(&machine.path("home/.nb-code/safe-swap.pid"), &other.id().to_string());
    write(&machine.path("staging/not-committed.txt"), "");
    let out = machine.swap(&["--checkpoint-resume", "--detach"], "");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    wait_for("the refusal in the log", || machine.read("home/.nb-code/logs/safe-swap.log").contains("changes that are not committed"));
    assert!(other.try_wait().unwrap().is_none(), "another program was ended");
    assert_eq!(machine.running_build().as_deref(), Some("old"));

    for child in [&mut swap, &mut other] {
        child.kill().unwrap();
        child.wait().unwrap();
    }
}
