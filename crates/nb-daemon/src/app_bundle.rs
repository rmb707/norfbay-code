//! Installs a downloaded release of NB Code: download, checks, swap, and the way back.
//!
//! Everything that can fail happens while NB Code keeps running. Only then are running chats saved and
//! the swap handed to `apply-update.sh`, which outlives this process.

use crate::orchestrator::AppState;
use crate::updater::{AppInstallResult, run_cmd_capture};
use anyhow::{Context, Result, bail};
use nb_core::{current_app_version, is_version_newer, nb_home_dir};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

const MAX_DOWNLOAD: u64 = 1024 * 1024 * 1024;
const APPLY: &str = include_str!("apply-update.sh");

pub struct Release {
    pub version: String,
    pub url: String,
    pub sha256: String,
    /// GitHub only gives a private release to its owner.
    pub github_token: Option<String>,
}

/// `1.2.3` or `1.2.3-beta.1`. The version becomes part of folder names.
pub fn is_release_version(version: &str) -> bool {
    let (numbers, label) = version.split_once('-').map_or((version, None), |(n, l)| (n, Some(l)));
    let parts: Vec<&str> = numbers.split('.').collect();
    parts.len() == 3
        && parts.iter().all(|p| (1..=9).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()))
        && label
            .is_none_or(|l| (1..=30).contains(&l.len()) && !l.contains("..") && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.'))
}

/// Plain http is only for a feed on this computer.
pub fn is_safe_address(url: &str) -> bool {
    reqwest::Url::parse(url).is_ok_and(|url| match url.scheme() {
        "https" => true,
        "http" => matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]")),
        _ => false,
    })
}

pub fn is_sha256(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Whether a release file is made for this computer. Files without a processor in their name are for
/// Apple silicon.
pub fn fits_this_computer(file_name: &str) -> bool {
    let name = file_name.to_ascii_lowercase();
    let is_app = [".tar.gz", ".tgz", ".zip"].iter().any(|end| name.ends_with(end));
    let is_for_intel = ["x86_64", "x64", "intel"].iter().any(|cpu| name.contains(cpu));
    let fits_cpu = name.contains("universal") || is_for_intel == cfg!(target_arch = "x86_64");
    let is_for_others = ["linux", "windows", "win32"].iter().any(|system| name.contains(system));
    cfg!(target_os = "macos") && is_app && fits_cpu && !is_for_others
}

/// Downloads to `target` and checks the checksum. A file that is there already is used again when it is
/// the right one; one that broke off never gets the final name.
async fn download(release: &Release, target: &Path) -> Result<()> {
    if file_sha256(target).await.is_some_and(|sum| sum.eq_ignore_ascii_case(&release.sha256)) {
        return Ok(());
    }
    if !is_safe_address(&release.url) {
        bail!("The release has to be downloaded over https.");
    }
    let client = reqwest::Client::builder()
        .user_agent(format!("NB-Code/{}", current_app_version()))
        .connect_timeout(Duration::from_secs(15))
        // Between two pieces, so a slow connection may take as long as it needs.
        .read_timeout(Duration::from_secs(60))
        .https_only(release.url.starts_with("https:"))
        .build()?;
    let mut request = client.get(&release.url);
    if let Some(token) = &release.github_token {
        request = request.header("Accept", "application/octet-stream").bearer_auth(token);
    }
    let lost = "The download stopped before it was complete. Check your connection and try again.";
    let mut response = request.send().await.context(lost)?;
    if !response.status().is_success() {
        bail!("The download failed: the server answered {}.", response.status());
    }
    let too_big = "The download is larger than any release of NB Code, so it was stopped.";
    if response.content_length().is_some_and(|size| size > MAX_DOWNLOAD) {
        bail!(too_big);
    }
    let part = target.with_extension("part");
    let mut file = tokio::fs::File::create(&part).await.context("The download could not be saved")?;
    let (mut hash, mut size) = (Sha256::new(), 0);
    while let Some(piece) = response.chunk().await.context(lost)? {
        size += piece.len() as u64;
        if size > MAX_DOWNLOAD {
            bail!(too_big);
        }
        hash.update(&piece);
        file.write_all(&piece).await.context("The download could not be saved. Is the disk full?")?;
    }
    file.flush().await?;
    if !hex::encode(hash.finalize()).eq_ignore_ascii_case(&release.sha256) {
        tokio::fs::remove_file(&part).await?;
        bail!("The download does not match the release's checksum, so it was thrown away. Try again later.");
    }
    tokio::fs::rename(&part, target).await?;
    Ok(())
}

async fn file_sha256(path: &Path) -> Option<String> {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let mut hash = Sha256::new();
        std::io::copy(&mut std::fs::File::open(path).ok()?, &mut hash).ok()?;
        Some(hex::encode(hash.finalize()))
    })
    .await
    .ok()?
}

/// The Apple developer team in the output of `codesign -dv`. None for an unsigned or home-made app.
fn signing_team(codesign_output: &str) -> Option<&str> {
    let team = codesign_output.lines().find_map(|line| line.strip_prefix("TeamIdentifier="))?.trim();
    (team.len() == 10 && team.bytes().all(|b| b.is_ascii_alphanumeric())).then_some(team)
}

/// Runs a program and returns what it printed, or says that `purpose` failed.
async fn must(program: &str, args: &[&str], purpose: &str) -> Result<String> {
    let (ok, output) = run_cmd_capture(Path::new(program), args, &[], 180).await?;
    if !ok {
        bail!("{purpose}: {output}");
    }
    Ok(output)
}

/// The new app has to be signed, and by the developer who signed the installed one. A home-made app
/// has no developer to compare with; there the checksum has to do.
async fn check_signature(new_app: &str, installed_app: &Path) -> Result<()> {
    let purpose = "The new version's signature is not valid, so it was not installed";
    must("/usr/bin/codesign", &["--verify", "--deep", "--strict", new_app], purpose).await?;
    let installed = installed_app.display().to_string();
    let (_, details) = run_cmd_capture(Path::new("/usr/bin/codesign"), &["-dv", "--verbose=2", &installed], &[], 30).await?;
    if let Some(team) = signing_team(&details) {
        let rule = format!("=anchor apple generic and certificate leaf[subject.OU] = \"{team}\"");
        let purpose = "The new version is not signed by the developer of the installed one, so it was not installed";
        must("/usr/bin/codesign", &["--verify", "--deep", "--strict", "-R", &rule, new_app], purpose).await?;
    }
    Ok(())
}

/// Unpacks the download, checks it, and lays the new nbd and app out next to the ones in use.
async fn prepare(release: &Release, installed_app: &Path) -> Result<(PathBuf, PathBuf)> {
    let releases = nb_home_dir().join("releases");
    let updates = nb_home_dir().join("updates");
    std::fs::create_dir_all(&updates)?;
    std::fs::create_dir_all(&releases)?;
    let is_zip = release.url.ends_with(".zip");
    let archive = updates.join(format!("nb-code-{}.{}", release.version, if is_zip { "zip" } else { "tgz" }));
    download(release, &archive).await?;

    let unpacked = updates.join("unpacked");
    let _ = std::fs::remove_dir_all(&unpacked);
    std::fs::create_dir_all(&unpacked)?;
    let (from, to) = (archive.display().to_string(), unpacked.display().to_string());
    let purpose = "The download could not be unpacked";
    if is_zip {
        must("/usr/bin/ditto", &["-xk", &from, &to], purpose).await?;
    } else {
        must("/usr/bin/tar", &["-xzf", &from, "-C", &to], purpose).await?;
    }

    let app = unpacked.join("NB Code.app");
    let (nbd, dist) = (app.join("Contents/MacOS/nbd"), app.join("Contents/Resources/dist"));
    if !nbd.is_file() || !dist.join("index.html").is_file() {
        bail!("The download is not a complete NB Code app, so it was not installed.");
    }
    let app = app.display().to_string();
    check_signature(&app, installed_app).await?;
    let plist = format!("{app}/Contents/Info.plist");
    let print = ["-c", "Print :CFBundleShortVersionString", &plist];
    let version = must("/usr/libexec/PlistBuddy", &print, "The new app does not say which version it is").await?;
    if version != release.version {
        bail!("The download is NB Code {version}, not {}, so it was not installed.", release.version);
    }

    let slot = releases.join(format!("staging-v{}-{}", release.version, std::process::id()));
    let _ = std::fs::remove_dir_all(&slot);
    std::fs::create_dir_all(&slot)?;
    std::fs::copy(&nbd, slot.join("nbd"))?;
    let (dist, slot_dist) = (dist.display().to_string(), slot.join("dist").display().to_string());
    must("/usr/bin/ditto", &[&dist, &slot_dist], "The new version could not be copied").await?;

    // Next to the installed app, so the swap is a rename. This also shows whether the folder may be changed.
    let new_app = installed_app.with_file_name(".NB Code.new.app");
    let _ = std::fs::remove_dir_all(&new_app);
    let purpose = "NB Code may not change the folder it is installed in";
    if let Err(e) = must("/usr/bin/ditto", &[&app, &new_app.display().to_string()], purpose).await {
        let _ = std::fs::remove_dir_all(&slot);
        return Err(e);
    }
    Ok((slot, new_app))
}

fn installed_app() -> Result<PathBuf> {
    let home = std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Applications/NB Code.app"));
    [Some(PathBuf::from("/Applications/NB Code.app")), home]
        .into_iter()
        .flatten()
        .find(|app| app.is_dir())
        .context("NB Code is not in your Applications folder. Download the new version and put it there.")
}

pub async fn install(state: &Arc<AppState>, release: Release) -> Result<AppInstallResult> {
    if !cfg!(target_os = "macos") {
        bail!("NB Code can update itself only on a Mac. Build the new version and install it over this one.");
    }
    if !is_release_version(&release.version) || !is_sha256(&release.sha256) {
        bail!("The release has no proper version and checksum, so it was not installed.");
    }
    if !is_version_newer(&release.version, current_app_version()) {
        bail!("Version {} is not newer than the one you have.", release.version);
    }
    let app = installed_app()?;
    let (slot, new_app) = prepare(&release, &app).await?;

    let mut swap_cmd = Command::new("/bin/bash");
    swap_cmd
        .args(["-c", APPLY, "nb-code-update"])
        .env("NB_PID", std::process::id().to_string())
        .env("NB_BIND", std::env::var("NB_CODE_BIND").unwrap_or_else(|_| "127.0.0.1:7337".into()))
        .env("NB_HOME", nb_home_dir())
        .env("NB_VERSION", &release.version)
        .env("NB_OLD_VERSION", current_app_version())
        .env("NB_SLOT", slot)
        .env("NB_OLD_BIN", std::env::current_exe()?)
        .env("NB_OLD_DIST", &state.web_dist_dir)
        .env("NB_APP", app)
        .env("NB_NEW_APP", new_app)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // Ending this process must not end the swap.
    #[cfg(unix)]
    swap_cmd.process_group(0);
    let mut swap = swap_cmd.spawn().context("The update could not be started")?;
    let mut input = swap.stdin.take().context("The update could not be started")?;

    let saved = state.snapshot_and_pause_for_update(&release.version);
    input.write_all(b"go\n").await.context("The update stopped before it began")?;
    let waiting = saved.threads.len() + saved.lanes.len();
    Ok(AppInstallResult {
        ok: true,
        mode: "release_bundle".into(),
        target_version: release.version.clone(),
        restarting: true,
        message: match waiting {
            0 => format!("NB Code {} is downloaded and checked. Restarting now.", release.version),
            1 => format!("NB Code {} is downloaded and checked. Restarting now; the running task goes on afterwards.", release.version),
            n => format!("NB Code {} is downloaded and checked. Restarting now; {n} running tasks go on afterwards.", release.version),
        },
        log: format!("SHA-256: {}", release.sha256),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::body::Body;
    use axum::routing::get;

    #[test]
    fn versions_addresses_and_files_are_checked() {
        for good in ["0.9.0", "10.20.30", "1.0.0-beta.2"] {
            assert!(is_release_version(good), "{good}");
        }
        for bad in ["", "1.0", "1.0.0/../../x", "1.0.0-$(id)", "1.0.0\"", "1.0.0-..", "v1.0.0", "1..0", "1.0.0-a b"] {
            assert!(!is_release_version(bad), "{bad}");
        }
        assert!(is_safe_address("https://x.example/a.tgz") && is_safe_address("http://127.0.0.1:9/a"));
        for bad in ["http://x.example/a", "file:///etc/passwd", "http://127.0.0.1.x.example/", "ftp://x.example/a", "a"] {
            assert!(!is_safe_address(bad), "{bad}");
        }
        let mac = cfg!(target_os = "macos");
        let arm = cfg!(target_arch = "aarch64");
        assert_eq!(fits_this_computer("NB-Code-v0.9.0-macos-arm64.tar.gz"), mac && arm);
        assert_eq!(fits_this_computer("NB-Code-v0.9.0-macos-x64.tar.gz"), mac && !arm);
        assert_eq!(fits_this_computer("NB-Code-v0.9.0-macos-universal.zip"), mac);
        for other in ["NB-Code-v0.9.0-linux-arm64.tar.gz", "NB-Code-v0.9.0-macos-universal.tar.gz.sha256", "notes.md"] {
            assert!(!fits_this_computer(other), "{other}");
        }
    }

    #[test]
    fn reads_the_team_that_signed_an_app() {
        assert_eq!(signing_team("Identifier=a.b\nTeamIdentifier=AB12CD34EF\nSealed Resources"), Some("AB12CD34EF"));
        assert_eq!(signing_team("Signature=adhoc\nTeamIdentifier=not set\n"), None);
        assert_eq!(signing_team("NB Code.app: code object is not signed at all"), None);
    }

    #[tokio::test]
    async fn only_a_complete_and_matching_download_is_kept() {
        let dir = std::env::temp_dir().join(nb_core::new_id("nb-download-test"));
        std::fs::create_dir_all(&dir).unwrap();
        let body = vec![b'n'; 300_000];
        let sha256 = hex::encode(Sha256::digest(&body));
        let whole = body.clone();
        let app = Router::new().route("/app.tgz", get(move || async move { whole.clone() })).route(
            "/broken.tgz",
            get(move || async move {
                let pieces = [Ok(axum::body::Bytes::from(body[..90_000].to_vec())), Err(std::io::Error::other("gone"))];
                Body::from_stream(futures::stream::iter(pieces))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        let release = |file: &str, sha256: &str| Release {
            version: "9.0.0".into(),
            url: format!("{base}/{file}"),
            sha256: sha256.into(),
            github_token: None,
        };
        let target = dir.join("nb-code.tgz");

        let broken = download(&release("broken.tgz", &sha256), &target).await.unwrap_err().to_string();
        assert!(broken.contains("stopped before it was complete"), "{broken}");
        assert!(!target.exists());
        let wrong = download(&release("app.tgz", &"0".repeat(64)), &target).await.unwrap_err().to_string();
        assert!(wrong.contains("checksum"), "{wrong}");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "a wrong download is removed");
        let missing = download(&release("none.tgz", &sha256), &target).await.unwrap_err().to_string();
        assert!(missing.contains("404"), "{missing}");

        download(&release("app.tgz", &sha256.to_uppercase()), &target).await.unwrap();
        assert_eq!(std::fs::metadata(&target).unwrap().len(), 300_000);
        server.abort();
        let _ = server.await;
        download(&release("app.tgz", &sha256), &target).await.expect("the file is there already");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A stand-in for nbd: answers the health check with its version, or ends at once.
    #[cfg(unix)]
    fn write_nbd(folder: &Path, version: &str, works: bool) {
        std::fs::create_dir_all(folder.join("dist")).unwrap();
        let program = if works {
            format!(
                r#"#!/usr/bin/env python3
import http.server, os
class Health(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200); self.end_headers()
        self.wfile.write(b'{{"ok":true,"version":"{version}"}}')
    def log_message(self, *a): pass
host, port = os.environ["NB_CODE_BIND"].split(":")
http.server.HTTPServer((host, int(port)), Health).serve_forever()
"#
            )
        } else {
            "#!/bin/sh\necho cannot start; exit 1\n".to_string()
        };
        crate::stand_in::write_program(&folder.join("nbd"), &program);
    }

    /// Runs the swap on stand-ins and returns which version is in place, with the report.
    #[cfg(unix)]
    async fn swap(new_works: bool, word: &str) -> (String, String, serde_json::Value) {
        let (nbd, app, report, started_by) = swap_with(new_works, word, false).await;
        assert_eq!(started_by, "");
        (nbd, app, report)
    }

    /// With `app_starts` the new app knows how to start nbd. The last answer is the version of the apps that did.
    #[cfg(unix)]
    async fn swap_with(new_works: bool, word: &str, app_starts: bool) -> (String, String, serde_json::Value, String) {
        // A quote and a command in the path must stay a path.
        let home = std::env::temp_dir().join(format!("{} \"$(id)", nb_core::new_id("nb-swap-test")));
        let (releases, apps) = (home.join("releases"), home.join("Applications"));
        write_nbd(&releases.join("current"), "1.0.0", true);
        write_nbd(&releases.join("slot"), "2.0.0", new_works);
        for (app, version) in [("NB Code.app", "1.0.0"), (".NB Code.new.app", "2.0.0")] {
            std::fs::create_dir_all(apps.join(app)).unwrap();
            std::fs::write(apps.join(app).join("version"), version).unwrap();
        }
        // Stand-ins for the programs of macOS. This `open` starts nbd the way the app does.
        let tools = home.join("tools");
        std::fs::create_dir_all(&tools).unwrap();
        let knows = if app_starts { "2.0.0" } else { "none" };
        crate::stand_in::write_program(
            &tools.join("plutil"),
            &format!(
                "#!/bin/bash\nplist=\"${{@: -1}}\"; [ \"$(cat \"${{plist%/Contents/Info.plist}}/version\")\" = {knows} ] && echo true\n"
            ),
        );
        let open = r#"#!/bin/bash
for word; do case "$word" in NB_CODE_*=*) export "$word" ;; esac; done
cat "${@: -3:1}/version" >> "$NB_CODE_HOME/started-by"
NB_CODE_BIND="127.0.0.1:$NB_CODE_PORT" "$NB_CODE_HOME/releases/current/nbd" > /dev/null 2>&1 < /dev/null &
echo $! > "$NB_CODE_HOME/started-daemon"
"#;
        crate::stand_in::write_program(&tools.join("open"), open);
        let path = format!("{}:{}", tools.display(), std::env::var("PATH").unwrap());
        let bind = format!("127.0.0.1:{}", std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port());
        let mut old = Command::new(releases.join("current/nbd")).env("NB_CODE_BIND", &bind).spawn().unwrap();
        let mut script = Command::new("/bin/bash")
            .args(["-c", APPLY, "test"])
            .env("PATH", path)
            .env("NB_PID", old.id().unwrap().to_string())
            .env("NB_BIND", &bind)
            .env("NB_HOME", &home)
            .env("NB_VERSION", "2.0.0")
            .env("NB_OLD_VERSION", "1.0.0")
            .env("NB_SLOT", releases.join("slot"))
            .env("NB_OLD_BIN", releases.join("current/nbd"))
            .env("NB_OLD_DIST", releases.join("current/dist"))
            .env("NB_APP", apps.join("NB Code.app"))
            .env("NB_NEW_APP", apps.join(".NB Code.new.app"))
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        script.stdin.take().unwrap().write_all(word.as_bytes()).await.unwrap();
        assert!(script.wait().await.unwrap().success());

        let report: serde_json::Value =
            std::fs::read(home.join("last-swap-result.json")).map(|raw| serde_json::from_slice(&raw).unwrap()).unwrap_or_default();
        let nbd = std::fs::read_to_string(releases.join("current/nbd")).unwrap();
        let app = std::fs::read_to_string(apps.join("NB Code.app/version")).unwrap();
        let running = if nbd.contains("2.0.0") { "2.0.0" } else { "1.0.0" };
        assert!(!home.join("swap.lock").exists());
        assert_eq!(std::fs::read_dir(&apps).unwrap().count(), 1, "nothing is left next to the app");
        assert!(!releases.join("slot").exists());
        if let Some(pid) = report["pid"].as_u64() {
            let _ = Command::new("kill").arg(pid.to_string()).status().await;
        }
        let _ = old.kill().await;
        let started_by = std::fs::read_to_string(home.join("started-by")).unwrap_or_default();
        std::fs::remove_dir_all(&home).unwrap();
        (running.to_string(), app, report, started_by)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_new_version_that_starts_replaces_the_old_one() {
        let (nbd, app, report) = swap(true, "go\n").await;
        assert_eq!((nbd.as_str(), app.as_str()), ("2.0.0", "2.0.0"));
        assert_eq!((&report["ok"], &report["rolled_back"]), (&true.into(), &false.into()), "{report}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_new_version_that_does_not_start_is_taken_back() {
        let (nbd, app, report) = swap(false, "go\n").await;
        assert_eq!((nbd.as_str(), app.as_str()), ("1.0.0", "1.0.0"));
        assert_eq!((&report["ok"], &report["rolled_back"]), (&false.into(), &true.into()), "{report}");
    }

    /// macOS lets nothing into the local network that belongs to an app which is gone.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_new_app_starts_the_new_nbd_when_it_can() {
        let (nbd, app, report, started_by) = swap_with(true, "go\n", true).await;
        assert_eq!((nbd.as_str(), app.as_str(), started_by.as_str()), ("2.0.0", "2.0.0", "2.0.0"));
        assert_eq!((&report["ok"], &report["rolled_back"]), (&true.into(), &false.into()), "{report}");
        // The earlier app doesn't know how, so its nbd starts as before.
        let (nbd, app, report, started_by) = swap_with(false, "go\n", true).await;
        assert_eq!((nbd.as_str(), app.as_str(), started_by.as_str()), ("1.0.0", "1.0.0", "2.0.0"));
        assert_eq!((&report["ok"], &report["rolled_back"]), (&false.into(), &true.into()), "{report}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn nothing_changes_when_nb_code_stops_before_the_swap() {
        let (nbd, app, report) = swap(true, "").await;
        assert_eq!((nbd.as_str(), app.as_str(), report.is_null()), ("1.0.0", "1.0.0", true));
    }
}
