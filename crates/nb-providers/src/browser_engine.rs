//! The programs that can show pages. NB Browser needs a fraction of Chrome's memory, but can't do all of it yet. Then
//! Chrome does it, and the answer says so. An account is only ever open in one of them, see `browser_account`.

use crate::browser::{CREDENTIAL_HOSTS, CdpClient};
use crate::browser_pipe::Chrome;
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use tokio::process::{Child, Command};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Engine {
    NbBrowser,
    Chrome,
}

impl Engine {
    pub(crate) fn of(program: &Path) -> Self {
        match program.file_stem().and_then(|name| name.to_str()) {
            Some("blood-browser" | "nb-browser-engine") => Self::NbBrowser,
            _ => Self::Chrome,
        }
    }

    /// A discovered program must also pass the checks when it only reads an offline copy of an account.
    pub(crate) async fn checked(bin: &Path) -> Result<Self> {
        let engine = Self::of(bin);
        if engine == Self::NbBrowser {
            let bin = bin.to_path_buf();
            nb_core::sign_ins::off_thread(move || was_checked(&bin, std::env::var("NB_BROWSER_TRIES").ok().as_deref())).await?;
        }
        Ok(engine)
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::NbBrowser => "NB Browser",
            Self::Chrome => "Chrome",
        }
    }

    /// Where it keeps what sites store. Neither can read what the other one wrote.
    pub(crate) fn folder(self, profile_dir: &Path) -> PathBuf {
        match self {
            Self::NbBrowser => profile_dir.join(nb_core::NB_BROWSER_FOLDER),
            Self::Chrome => profile_dir.to_path_buf(),
        }
    }
}

/// A command that the browser doesn't know, with what it said about it.
#[derive(Debug)]
pub(crate) struct NotYet(String);

impl std::fmt::Display for NotYet {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "CDP error: {}", self.0)
    }
}

impl std::error::Error for NotYet {}

/// What a browser answers to a command that it didn't do.
pub(crate) fn refusal(error: &Value) -> anyhow::Error {
    if error["code"] == -32601 { NotYet(error.to_string()).into() } else { anyhow::anyhow!("CDP error: {error}") }
}

/// The programs of NB Browser with which NB Code's own checks passed, by the SHA-256 of their file, one for each system.
/// What a program calls itself doesn't count: two different ones have had the same version. Signing changes the file.
const PASSED: &[(&str, &str)] = &[
    // Linux x64 engine dd7023f (engine/beat-chrome Pass 3: JS/Wasm turbo, SIMD/parallel raster + 60fps scroll screencast, third-party adblock + disk cache, 1080p HW video + CDP audio + HLS + blob/PDF toolbar)
    ("linux", "3688d1ad98c777b7d5827e6a9051c39a4dd5ec069d3405a1b61bd44d1794712c"),
    // Linux x64 engine 1acd5f6 (engine/beat-chrome Pass 2)
    ("linux", "d1fdde089c42d47932cfaf2c8d92b1acdaed025aba43d361ede25c05977734f5"),
    // Linux x64 engine 50c596ce2b3d, still installed on computers that update NB Code before their engine
    ("linux", "8c4f1822d294599f05da64967c47dbc5c49dfd450cd2608394cb3ff9755c8b53"),
    // Linux x64 engine 3effeaa88ebb, still installed on computers that update NB Code before their engine
    ("linux", "e9c94274aa62d7bc1a2b99ba3781de586db4ef95f7dae180af59fb040c85374d"),
    // Mac arm64 engine dd7023f (engine/beat-chrome Pass 3)
    ("macos", "64d44e6195537288a2bd49ce41ea53eff1c2bae300a5556403a23901ff5050c8"),
    // Mac arm64 engine 1acd5f6 (engine/beat-chrome Pass 2)
    ("macos", "590fbc99214556545dd80babf8b9c725bfc36058d7040ba781cad9b94b1c0f62"),
    // Mac arm64 engine 50c596ce2b3d, still installed on computers that update NB Code before their engine
    ("macos", "f1a2419d4f8d4ded950375596f7a97e08706f69121e9e6d22d623809c8150766"),
    // Mac arm64 engine 3effeaa88ebb, still installed on computers that update NB Code before their engine
    ("macos", "b502bc9a60e4838b03ec14e4f121733862e73b6bb07557adf61030586e70c2bb"),
    // Windows x64 engine dd7023f (engine/beat-chrome Pass 3)
    ("windows", "b6c8bac3c881e1a7931adfa42506d4e6c58f5f31cdb8b3196c0f92207531884c"),
    // Windows x64 engine 1acd5f6 (engine/beat-chrome Pass 2)
    ("windows", "fd5137fa62d3187104a2729432211a6fe8a85d594d4f5daf83b63bcff9826b0d"),
    // Windows x64 engine 50c596ce2b3d, still installed on computers that update NB Code before their engine
    ("windows", "8a8776d1248a74bf0ffd3782afda6852478cebb7a71852a7abe3178b62cd3b68"),
    // Windows x64 engine 3effeaa88ebb, still installed on computers that update NB Code before their engine
    ("windows", "bb3001611b8b6554fb4473b551d09a7a7e95e896e32743ad088dc8b1b4a144f7"),
];

/// The one that comes with this app on macOS. It was signed after the checks, so `scripts/release.sh` tells its checksum.
const SIGNED: Option<&str> = option_env!("NB_BROWSER_SIGNED");

/// Refuses a program that was not checked. `tries` is the one that is being checked.
fn was_checked(bin: &Path, tries: Option<&str>) -> Result<()> {
    let sum = checksum(bin)?;
    if !PASSED.contains(&(std::env::consts::OS, sum.as_str())) && ![SIGNED, tries].contains(&Some(&sum)) {
        bail!("NB Code's checks have not passed with this version yet: {}", &sum[..12]);
    }
    Ok(())
}

/// Reads the program only once while it stays the same, because this takes 70 ms on a Mac. Anyone can set back the time at
/// which a file was written, but not the one at which that was done. Windows doesn't tell that one, so there it is read each time.
fn checksum(bin: &Path) -> Result<String> {
    static KNOWN: Mutex<Option<([i128; 5], String)>> = Mutex::new(None);
    let mut program = std::fs::File::open(bin).with_context(|| format!("can't read {}", bin.display()))?;
    #[cfg(unix)]
    let now = {
        use std::os::unix::fs::MetadataExt;
        let about = program.metadata()?;
        Some([about.dev().into(), about.ino().into(), about.size().into(), about.ctime().into(), about.ctime_nsec().into()])
    };
    #[cfg(windows)]
    let now = None;
    let mut known = KNOWN.lock().expect("known checksum");
    if let Some((_, sum)) = known.as_ref().filter(|(before, _)| Some(*before) == now) {
        return Ok(sum.clone());
    }
    let mut sum = Sha256::new();
    std::io::copy(&mut program, &mut sum)?;
    let sum = hex::encode(sum.finalize());
    *known = now.map(|now| (now, sum.clone()));
    Ok(sum)
}

/// Optional capabilities that newer NB Browser engines report from `Browser.getVersion`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Capabilities {
    pub(crate) plays_video: bool,
    pub(crate) keeps_partitioned_storage: bool,
}

/// Refuses an engine in which a page could send what still waits for the person's yes. One that never does says so.
pub(crate) async fn keeps_held_requests(whole: &CdpClient) -> Result<Capabilities> {
    let about = whole.call("Browser.getVersion", json!({})).await?;
    if about["heldRequests"] != "kept" {
        bail!("this version can send a request before the person said yes to it");
    }
    Ok(Capabilities { plays_video: about["video"] == "played", keeps_partitioned_storage: about["partitionedStorage"] == "kept" })
}

/// Whether a page shows a video, which NB Browser doesn't play. A small one is decoration.
pub(crate) const SHOWS_VIDEO: &str = "[...document.querySelectorAll('video')].some((video) => { const { width, height } = video.getBoundingClientRect(); return width >= 240 && height >= 135; })";

/// What the page of an event has that NB Browser can't show yet. The page itself looks finished.
pub(crate) fn not_shown(event: &Value) -> Option<&'static str> {
    if event["method"] != "Runtime.exceptionThrown" {
        return None;
    }
    let error = event["params"]["exceptionDetails"]["exception"]["description"].as_str()?;
    if error.contains("Page memory limit exceeded") {
        Some("pages as large as this one")
    } else {
        error.contains("'Worker': Value could not be cloned").then_some("what a worker of this page draws")
    }
}

/// Whether an address led to a PDF file, which NB Browser saves instead of showing it.
pub(crate) fn is_pdf(event: &Value) -> bool {
    let answer = &event["params"]["response"];
    event["method"] == "Network.responseReceived" && event["params"]["type"] == "Document" && answer["mimeType"] == "application/pdf"
}

/// For the answer to whoever asked for a page.
pub(crate) fn why_chrome(problem: &anyhow::Error) -> String {
    match problem.downcast_ref::<NotYet>() {
        Some(NotYet(said)) => {
            let said: Value = serde_json::from_str(said).unwrap_or_default();
            format!("NB Browser can't do everything yet that this needs ({})", said["message"].as_str().unwrap_or("no reason given"))
        }
        None => format!("NB Browser can't take over here ({problem:#})"),
    }
}

/// Starts a browser that ends with its caller, however that ends. NB Browser has no window and opens no `url` by itself.
pub(crate) fn start(bin: &Path, folder: &Path, size: (u32, u32), headed: bool, url: &str) -> Result<(Arc<Chrome>, Child)> {
    run(
        bin,
        match Engine::of(bin) {
            Engine::NbBrowser => nb_browser_command(bin, folder, size),
            Engine::Chrome => chrome_command(bin, folder, size, headed, url),
        },
    )
}

#[cfg(unix)]
impl crate::browser::BrowserController {
    /// A preview must use its own proxy, even for loopback. Never switch browsers after a failed check.
    pub async fn private_preview_command(&self, folder: &Path, size: (u32, u32), port: u16) -> Result<std::process::Command> {
        let bin = self.executable_path().context("Private previews need NB Browser, Chrome or Chromium on this computer.")?;
        let engine = Engine::checked(bin).await?;
        let mut command = match engine {
            Engine::NbBrowser => nb_browser_command(bin, folder, size),
            Engine::Chrome => {
                let mut command = Command::new(bin);
                command
                    .arg("--headless=new")
                    .arg(format!("--user-data-dir={}", folder.display()))
                    .arg(format!("--window-size={},{}", size.0, size.1));
                command
            }
        };
        command.args([
            "--remote-debugging-pipe",
            &format!("--proxy-server=http://127.0.0.1:{port}"),
            "--proxy-bypass-list=<-loopback>",
            "--host-resolver-rules=MAP * ~NOTFOUND,EXCLUDE 127.0.0.1",
        ]);
        if engine == Engine::Chrome {
            command.args([
                "--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
                "--webrtc-ip-handling-policy=disable_non_proxied_udp",
                // It has no business with the owner's keychain, account or devices.
                "--use-mock-keychain",
                "--password-store=basic",
                "--disable-sync",
                "--disable-extensions",
                "--disable-background-networking",
                "--disable-component-update",
                "--disable-default-apps",
                "--deny-permission-prompts",
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-gpu",
                "--mute-audio",
                "about:blank",
            ]);
        }
        Ok(command.into_std())
    }
}

/// Starts it where nothing that a page does reaches the network, also when it holds no request for NB Code: all goes through
/// a proxy that has no address, and no name has one either.
pub(crate) fn start_offline(bin: &Path, folder: &Path) -> Result<(Arc<Chrome>, Child)> {
    run(bin, offline_command(bin, folder))
}

fn offline_command(bin: &Path, folder: &Path) -> Command {
    let size = (800, 600);
    let mut command = match Engine::of(bin) {
        Engine::NbBrowser => nb_browser_command(bin, folder, size),
        Engine::Chrome => {
            let mut command = chrome_command(bin, folder, size, false, "about:blank");
            command.args(["--webrtc-ip-handling-policy=disable_non_proxied_udp", "--disable-background-networking"]);
            command
        }
    };
    // Otherwise this computer's own addresses need no proxy. Of two rules for names the last one counts.
    command.args(["--proxy-server=http://nowhere.invalid:1", "--proxy-bypass-list=<-loopback>", "--host-resolver-rules=MAP * ~NOTFOUND"]);
    command
}

fn run(bin: &Path, mut command: Command) -> Result<(Arc<Chrome>, Child)> {
    command.kill_on_drop(true);
    Chrome::start(command).with_context(|| format!("failed spawning browser {}", bin.display()))
}

/// It ends when it is given anything else that Chrome takes.
fn nb_browser_command(bin: &Path, folder: &Path, (width, height): (u32, u32)) -> Command {
    let mut cmd = Command::new(bin);
    #[cfg(windows)]
    cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    // Without `--shared` each page is an account of its own. The other one makes a frame of another site a target of its
    // own, as in Chrome: only so can it be seen what is sent from there.
    cmd.args(["serve", "--cdp", "--shared", "--site-per-process"])
        .arg(format!("--user-data-dir={}", folder.display()))
        .arg(format!("--window-size={width},{height}"))
        .arg(no_credential_hosts())
        .arg(NO_PAGES_FROM_MEMORY)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd
}

/// Also stops links, redirects and scripts from getting there.
fn no_credential_hosts() -> String {
    format!("--host-resolver-rules={}", CREDENTIAL_HOSTS.map(|host| format!("MAP {host} ~NOTFOUND")).join(","))
}

/// A page that comes back as it was would bring back what was typed into it.
const NO_PAGES_FROM_MEMORY: &str = "--disable-features=BackForwardCache";

fn chrome_command(bin: &Path, profile_dir: &Path, (width, height): (u32, u32), headed: bool, initial_url: &str) -> Command {
    let is_shell = bin.file_name().and_then(|s| s.to_str()).is_some_and(|n| n.contains("headless-shell"));

    let mut cmd = Command::new(bin);
    if !headed && !is_shell {
        cmd.arg("--headless=new");
    }
    cmd.arg(format!("--user-data-dir={}", profile_dir.display()))
        .arg(format!("--window-size={width},{height}"))
        .arg(no_credential_hosts())
        .arg("--disable-blink-features=AutomationControlled")
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .arg(NO_PAGES_FROM_MEMORY)
        .arg("--disable-infobars")
        .arg("--disable-session-crashed-bubble")
        // See `keep_short_cookies`.
        .arg("--restore-last-session")
        // An agent also works in pages that no one looks at. On a busy computer Chrome leaves those without an answer for
        // many seconds.
        .arg("--disable-renderer-backgrounding")
        .arg("--disable-backgrounding-occluded-windows")
        .arg("--disable-background-timer-throttling");
    if !headed {
        cmd.arg("--disable-gpu").arg("--mute-audio");
    }
    // Without a keychain, as under another HOME, Chrome loads nothing until someone answers a dialog about it.
    if cfg!(target_os = "macos") && !std::env::home_dir().is_some_and(|home| home.join("Library/Keychains").is_dir()) {
        cmd.arg("--use-mock-keychain");
    }
    cmd.arg(initial_url).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser_pipe::test_chrome;

    #[test]
    fn each_program_is_known_by_its_name() {
        for name in ["/opt/bin/blood-browser", "nb-browser-engine", "blood-browser.exe"] {
            assert_eq!(Engine::of(Path::new(name)), Engine::NbBrowser, "{name}");
        }
        for name in ["/usr/bin/google-chrome", "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome", "/blood-browser/chrome", ""]
        {
            assert_eq!(Engine::of(Path::new(name)), Engine::Chrome, "{name}");
        }
    }

    #[test]
    fn nb_browser_gets_only_what_it_takes() {
        for (program, handles) in [("blood-browser", None), ("blood-browser.exe", Some([101, 202]))] {
            let mut command = nb_browser_command(Path::new(program), Path::new("/account/nb-browser"), (1280, 800));
            crate::browser_pipe::debugging_pipe(&mut command, handles);
            assert_eq!(command.as_std().get_program(), program);
            let given: Vec<_> = command.as_std().get_args().map(|arg| arg.to_str().unwrap()).collect();
            assert_eq!(given[..4], ["serve", "--cdp", "--shared", "--site-per-process"]);
            assert_eq!(given[4..6], ["--user-data-dir=/account/nb-browser", "--window-size=1280,800"]);
            assert!(given[6].starts_with("--host-resolver-rules=MAP ") && given[6].contains("metadata.google.internal"), "{}", given[6]);
            assert_eq!(given[7..9], ["--disable-features=BackForwardCache", "--remote-debugging-pipe"]);
            if handles.is_some() {
                assert_eq!(given[9..], ["--remote-debugging-io-pipes=101,202"]);
            } else {
                assert_eq!(given.len(), 9);
            }
        }
    }

    #[test]
    fn a_browser_without_a_network_has_no_way_around_the_proxy() {
        for name in ["blood-browser", "chrome"] {
            let command = offline_command(Path::new(name), Path::new("/copy"));
            let given: Vec<_> = command.as_std().get_args().map(|arg| arg.to_str().unwrap()).collect();
            let rules = given.iter().rfind(|arg| arg.starts_with("--host-resolver-rules="));
            assert_eq!(rules, Some(&"--host-resolver-rules=MAP * ~NOTFOUND"), "{name}: the last one counts");
            assert!(
                given.contains(&"--proxy-server=http://nowhere.invalid:1") && given.contains(&"--proxy-bypass-list=<-loopback>"),
                "{name}"
            );
        }
    }

    #[test]
    fn a_command_it_does_not_know_is_told_from_one_that_failed() {
        let unknown = refusal(&json!({ "code": -32601, "message": "'Fetch.enable' wasn't found" })).context("the watcher did not start");
        assert_eq!(why_chrome(&unknown), "NB Browser can't do everything yet that this needs ('Fetch.enable' wasn't found)");
        let failed = refusal(&json!({ "code": -32000, "message": "No page" }));
        assert!(failed.downcast_ref::<NotYet>().is_none() && failed.to_string().starts_with("CDP error: {"), "{failed}");
        assert!(why_chrome(&failed).starts_with("NB Browser can't take over here (CDP error"));
    }

    #[test]
    fn what_it_can_not_show_is_known_from_what_it_says() {
        let threw = |text: &str| {
            let error = json!({ "exceptionDetails": { "exception": { "description": text } } });
            not_shown(&json!({ "method": "Runtime.exceptionThrown", "params": error }))
        };
        assert!(threw("RangeError: Page memory limit exceeded\n    at https://editor.example/app.js:1:86").is_some());
        assert!(threw("DataCloneError: Failed to execute 'postMessage' on 'Worker': Value could not be cloned.").is_some());
        assert!(
            threw("DataCloneError: Failed to execute 'postMessage' on 'Worker': () => 1 could not be cloned.").is_none(),
            "Chrome's words"
        );
        assert!(threw("TypeError: x is not a function").is_none());
        let answer = |kind: &str, mime: &str| json!({ "method": "Network.responseReceived", "params": { "type": kind, "response": { "mimeType": mime } } });
        assert!(is_pdf(&answer("Document", "application/pdf")));
        assert!(!is_pdf(&answer("Fetch", "application/pdf")) && !is_pdf(&answer("Document", "text/html")));
    }

    #[test]
    fn only_a_program_that_was_checked_is_taken() {
        let bin = std::env::temp_dir().join(nb_core::new_id("engine"));
        std::fs::write(&bin, "one").unwrap();
        let sum = hex::encode(Sha256::digest("one"));
        assert!(was_checked(&bin, Some(&sum)).is_ok());
        let problem = was_checked(&bin, None).unwrap_err().to_string();
        assert_eq!(problem, format!("NB Code's checks have not passed with this version yet: {}", &sum[..12]));
        assert!(was_checked(&bin, Some(&sum[..12])).is_err() && was_checked(&bin, Some("")).is_err());
        let written = bin.metadata().unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20)); // Linux counts these times in steps of a few milliseconds.
        std::fs::write(&bin, "two").unwrap();
        std::fs::File::options().write(true).open(&bin).unwrap().set_modified(written).unwrap();
        assert!(was_checked(&bin, Some(&sum)).is_err(), "neither its size nor its time says that it changed");
        std::fs::remove_file(&bin).unwrap();
        assert!(was_checked(&bin, Some(&sum)).is_err());
    }

    #[tokio::test]
    async fn only_an_engine_that_says_it_keeps_held_requests_is_taken() {
        for (version, expected) in [
            (json!({ "product": "Chrome/151", "heldRequests": "kept" }), Some(Capabilities::default())),
            (
                json!({ "product": "Chrome/151", "heldRequests": "kept", "video": "played", "partitionedStorage": "kept" }),
                Some(Capabilities { plays_video: true, keeps_partitioned_storage: true }),
            ),
            (
                json!({ "product": "Chrome/151", "heldRequests": "kept", "video": true, "partitionedStorage": "partial" }),
                Some(Capabilities::default()),
            ),
            (json!({ "product": "Chrome/151" }), None),
            (json!({ "product": "Chrome/151", "heldRequests": true }), None),
            (json!({ "product": "Chrome/151", "heldRequests": "kept for 500 ms" }), None),
        ] {
            let about = version.clone();
            let engine = test_chrome(move |_| json!({ "result": about }));
            let whole = CdpClient::open(&engine.whole()).await.unwrap();
            assert_eq!(keeps_held_requests(&whole).await.ok(), expected, "{version}");
        }
        let silent = test_chrome(|_| json!({ "error": { "code": -32601, "message": "'Browser.getVersion' wasn't found" } }));
        assert!(keeps_held_requests(&CdpClient::open(&silent.whole()).await.unwrap()).await.is_err());
    }
}
