use crate::desk::{DeskClient, DeskWindow, is_missing};
use anyhow::{Context, Result, bail};
use base64::Engine;
use chrono::{DateTime, Utc};
use nb_core::files::Temporary;
use nb_core::{Fleet, fleet};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::PoisonError;
use std::time::{Duration, Instant};
use tokio::process::Command;
use tokio::sync::{Mutex, broadcast, mpsc, oneshot};
use tokio::task::JoinSet;

const STATE_TTL_SECS: i64 = 45;
const PROBE_CACHE_TTL_SECS: u64 = 20;
const MAX_WINDOWS_ELEMENTS: usize = 80;
const DEFAULT_APP_BUNDLE_PATH: &str = "/Applications/NB Code.app";
const SCREEN_HELPER_BUNDLE_NAME: &str = "NB Code Screen.app";
const SCREEN_HELPER_EXEC_REL: &str = "Contents/MacOS/nb-screen";
const ACCESSIBILITY_SETTINGS_URL: &str = "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility";
const SCREEN_RECORDING_SETTINGS_URL: &str = "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture";

const NO_SCREEN_TOOL: &str = if cfg!(target_os = "macos") {
    "NB Code can't see or control this Mac, because NB Code Screen is missing from this copy. Install NB Code again. For websites, use the browser instead."
} else {
    "NB Code can't see or control this computer's own screen. That works on a Mac only. For websites, use the browser instead."
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClusterTarget {
    pub id: String, // "mac" or an SSH alias
    pub label: String,
    pub os: String,        // "macos" | "windows"
    pub transport: String, // "nb-screen" | "macuse" | "ssh" (shell only, no screen)
    pub available: bool,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub status_note: String,
    #[serde(default)]
    pub latency_ms: Option<u64>,
    /// Whether the screen can be seen and controlled right now.
    #[serde(default)]
    pub permissions_ok: Option<bool>,
    /// What the owner should do about NB Code Screen on a Windows PC: "install" or "update" it.
    #[serde(default)]
    pub screen_setup: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MacPermissionsStatus {
    pub accessibility: bool,
    pub post_event: bool,
    pub screen_recording: bool,
    pub all_granted: bool,
    pub macuse_found: bool,
    pub macuse_path: Option<String>,
    pub daemon_pid: u32,
    pub daemon_ppid: u32,
    pub launched_by_app_bundle: bool,
    pub signing_identity: Option<String>,
    pub app_bundle_path: Option<String>,
    pub guidance: String,
    /// What to do when macOS may not know that NB Code's app is what asks. The permissions can then seem to be on and
    /// not work, mostly after an update.
    pub launch_guidance: Option<String>,
    pub accessibility_settings_url: String,
    pub screen_recording_settings_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DesktopWindow {
    pub host: String,
    pub window_id: String, // Mac window_id or Windows HWND
    pub pid: Option<u64>,
    pub app: String,
    pub title: String,
    pub bounds: String,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccessibilityElement {
    pub index: usize,
    pub role: String,
    pub label: String,
    pub center_x: Option<f64>,
    pub center_y: Option<f64>,
    pub raw: String,
}

/// Alias matching the UIA / Accessibility element naming used across NB Code v0.7.0+.
pub type AxElement = AccessibilityElement;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComputerObservation {
    pub state_id: String,
    pub target_host: String,
    pub app: String,
    pub window_id: Option<String>,
    pub pid: Option<u64>,
    pub window_title: Option<String>,
    /// Element centres are pixels of the returned picture, like every `x`/`y` in `computer_act`.
    pub elements: Vec<AccessibilityElement>,
    pub screenshot_jpeg_base64: Option<String>,
    #[serde(default)]
    pub image_w: Option<u32>,
    #[serde(default)]
    pub image_h: Option<u32>,
    /// Anything that limits this observation, e.g. a locked PC.
    #[serde(default)]
    pub note: Option<String>,
    pub captured_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    #[serde(skip)]
    view: ScreenView,
}

/// Maps pixels of the returned picture to screen coordinates.
#[derive(Debug, Clone, PartialEq)]
struct ScreenView {
    origin: (f64, f64),
    scale: f64,
    desk_view_id: Option<String>,
    hwnd: Option<i64>,
}

impl Default for ScreenView {
    fn default() -> Self {
        Self { origin: (0.0, 0.0), scale: 1.0, desk_view_id: None, hwnd: None }
    }
}

impl ScreenView {
    fn to_screen(&self, x: f64, y: f64) -> (i64, i64) {
        ((self.origin.0 + x * self.scale).round() as i64, (self.origin.1 + y * self.scale).round() as i64)
    }

    fn to_image(&self, x: f64, y: f64) -> (f64, f64) {
        (((x - self.origin.0) / self.scale).round(), ((y - self.origin.1) / self.scale).round())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ComputerActionReq {
    #[serde(default)]
    pub state_id: String,
    pub action: String, // "ax_press" | "ax_setvalue" | "set_value" | "click" | "double_click" | "right_click" | "drag" | "move" | "type" | "key" | "scroll" | "activate" | "focus_window"
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub value: Option<String>,
    #[serde(default)]
    pub x: Option<f64>,
    #[serde(default)]
    pub y: Option<f64>,
    #[serde(default)]
    pub x2: Option<f64>,
    #[serde(default)]
    pub y2: Option<f64>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub dy: Option<i64>,
    #[serde(default)]
    pub dx: Option<i64>,
    #[serde(default)]
    pub app: Option<String>,
    #[serde(default)]
    pub host: Option<String>,
    #[serde(default)]
    pub window_id: Option<String>,
}

/// Talks to `NB Code Screen.app` over a mode-0600 Unix socket so macOS attributes Screen Recording and Accessibility
/// to that single signed app bundle (launched by LaunchServices), never to `nbd`.
#[cfg_attr(not(unix), allow(dead_code))]
struct MacScreenClient {
    app_bundle: PathBuf,
    socket_path: PathBuf,
    token_path: PathBuf,
    /// Held while starting the helper so concurrent calls don't launch two copies.
    starting: Mutex<()>,
}

struct MacToolOutput {
    success: bool,
    stdout: String,
    stderr: String,
}

#[cfg_attr(not(unix), allow(dead_code))]
#[derive(Serialize)]
struct ScreenHelperReq<'a> {
    token: &'a str,
    args: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    window: Option<&'a str>,
}

#[cfg_attr(not(unix), allow(dead_code))]
#[derive(Deserialize)]
struct ScreenHelperResp {
    ok: bool,
    #[serde(default)]
    stdout: String,
    #[serde(default)]
    stderr: String,
}

impl MacScreenClient {
    fn discover() -> Option<Self> {
        let nbd = std::env::current_exe().ok()?;
        let app_bundle = screen_helper_beside(&nbd)?;
        let socket_path = nb_core::nb_home_dir().join("mac-screen.sock");
        let token_path = socket_path.with_extension("token");
        Some(Self { app_bundle, socket_path, token_path, starting: Mutex::new(()) })
    }

    #[cfg(unix)]
    async fn run(&self, args: &[String], window_title: Option<&str>, limit: Duration) -> Result<MacToolOutput> {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let ask = async {
            // An older helper can still answer that knows another token. It did nothing, so a new one can be asked.
            for retry in [true, false] {
                let (stream, token) = self.connect().await?;
                let line = serde_json::to_string(&ScreenHelperReq { token: &token, args, window: window_title })? + "\n";
                let mut stream = BufReader::new(stream);
                // From here on it can have clicked or typed, so a failure never sends the same thing again.
                stream.write_all(line.as_bytes()).await?;
                let mut reply = String::new();
                stream.read_line(&mut reply).await?;
                if reply.trim().is_empty() {
                    bail!("NB Code Screen closed the connection without answering");
                }
                let parsed: ScreenHelperResp = serde_json::from_str(reply.trim()).context("invalid answer from NB Code Screen")?;
                if retry && !parsed.ok && parsed.stderr == "unauthorized" {
                    let _ = std::fs::remove_file(&self.socket_path);
                    continue;
                }
                return Ok(MacToolOutput { success: parsed.ok, stdout: parsed.stdout, stderr: parsed.stderr });
            }
            unreachable!("the second answer is always returned")
        };
        tokio::time::timeout(limit, ask).await.context("NB Code Screen timed out")?
    }

    #[cfg(not(unix))]
    async fn run(&self, _args: &[String], _window_title: Option<&str>, _limit: Duration) -> Result<MacToolOutput> {
        bail!(NO_SCREEN_TOOL)
    }

    /// The helper that runs, or a new one, and the token it knows.
    #[cfg(unix)]
    async fn connect(&self) -> Result<(tokio::net::UnixStream, String)> {
        use std::os::unix::fs::PermissionsExt;
        use tokio::net::UnixStream;

        let _guard = self.starting.lock().await;
        if let Ok(token) = std::fs::read_to_string(&self.token_path)
            && !token.trim().is_empty()
            && let Ok(stream) = UnixStream::connect(&self.socket_path).await
        {
            return Ok((stream, token.trim().to_string()));
        }

        if let Some(parent) = self.socket_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let _ = std::fs::remove_file(&self.socket_path);
        let token = format!("{}{}", nb_core::new_id("scr"), nb_core::new_id("tok"));
        std::fs::write(&self.token_path, format!("{token}\n"))?;
        std::fs::set_permissions(&self.token_path, std::fs::Permissions::from_mode(0o600))?;

        let sock_str = self.socket_path.display().to_string();
        let tok_str = self.token_path.display().to_string();
        self.start(&["--serve", &sock_str, "--token-file", &tok_str]).await?;

        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline {
            if let Ok(stream) = UnixStream::connect(&self.socket_path).await {
                return Ok((stream, token));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        bail!("NB Code Screen did not start in time")
    }

    /// Started this way it belongs to `launchd`, so macOS asks for its permission and not for that of whatever
    /// started `nbd`. With `-g -j` it takes no focus.
    async fn start(&self, args: &[&str]) -> Result<()> {
        let out = Command::new("/usr/bin/open")
            .args(["-g", "-j", "-n", "-a"])
            .arg(&self.app_bundle)
            .arg("--args")
            .args(args)
            .kill_on_drop(true)
            .output()
            .await
            .context("could not start NB Code Screen")?;
        if !out.status.success() {
            bail!("could not start NB Code Screen: {}", String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(())
    }
}

/// What an agent is about to do with the mouse or keyboard of this Mac.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pointed {
    pub thread_id: String,
    /// In points of the whole desktop from its top left, as `CGEvent` has them. `None` is where it was before.
    pub at: Option<(i64, i64)>,
    pub does: &'static str,
}

/// An agent is about to use the mouse or the keyboard, over which the chat of "Show and tell" can lie.
pub struct Way {
    pub keys: bool,
    /// Where it clicks, as in `Pointed`. Without keys and points it scrolls where the mouse is.
    pub points: Vec<(i64, i64)>,
    /// `Err` says why it can't be now.
    pub answer: oneshot::Sender<Result<(), String>>,
}

/// The chat answers within 5 seconds. One that hangs doesn't hold up agents.
const WAY_WITHIN: Duration = Duration::from_millis(6500);

/// It comes with each build: next to `nbd`, or in the app that `nbd` is part of.
fn screen_helper_beside(nbd: &Path) -> Option<PathBuf> {
    let folder = nbd.parent()?;
    let places = [folder.join(SCREEN_HELPER_BUNDLE_NAME), folder.join("../Helpers").join(SCREEN_HELPER_BUNDLE_NAME)];
    places.into_iter().find(|app| app.join(SCREEN_HELPER_EXEC_REL).is_file())?.canonicalize().ok()
}

async fn run_macuse(bin: &Path, args: &[String], window_title: Option<&str>, limit: Duration) -> Result<MacToolOutput> {
    let mut cmd = Command::new(bin);
    cmd.args(args).kill_on_drop(true);
    if let Some(title) = window_title.map(str::trim).filter(|t| !t.is_empty()) {
        cmd.env("MACUSE_WINDOW", title);
    }
    let out = tokio::time::timeout(limit, cmd.output()).await.context("the Mac screen command timed out")??;
    Ok(MacToolOutput {
        success: out.status.success(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    })
}

fn may_do_everything(checked: Result<MacToolOutput>) -> bool {
    checked.is_ok_and(|out| parse_macuse_check_output(&out.stdout) == (true, true, true))
}

/// Sees and controls the Mac (`NB Code Screen.app` or `macuse`) and every Windows PC with NB Code Screen.
/// Every input action needs a `state_id` from an observation made in the last 45 seconds.
pub struct ComputerController {
    screen_helper: Option<MacScreenClient>,
    macuse_bin: Option<PathBuf>,
    desk: DeskClient,
    retained_states: Mutex<HashMap<String, ComputerObservation>>,
    /// Agents the owner let use a computer, until NB Code restarts: `(agent, host)`.
    allowed: Mutex<HashSet<(String, String)>>,
    probe_cache: Mutex<Option<(Instant, Vec<ClusterTarget>)>>,
    /// Whether `macuse` stands in for the helper, and since when that is known.
    stands_in: Mutex<Option<(Instant, bool)>>,
    pointed: broadcast::Sender<Pointed>,
    /// The chat of "Show and tell", while it is open.
    chat: std::sync::Mutex<Option<mpsc::UnboundedSender<Way>>>,
}

impl Default for ComputerController {
    fn default() -> Self {
        Self::new()
    }
}

impl ComputerController {
    pub fn new() -> Self {
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
        let macuse_bin = [
            PathBuf::from(format!("{home}/.local/bin/macuse")),
            PathBuf::from("/usr/local/bin/macuse"),
            PathBuf::from("/opt/homebrew/bin/macuse"),
        ]
        .into_iter()
        .find(|p| p.is_file());

        Self {
            screen_helper: MacScreenClient::discover(),
            macuse_bin,
            desk: DeskClient::default(),
            retained_states: Mutex::new(HashMap::new()),
            allowed: Mutex::new(HashSet::new()),
            probe_cache: Mutex::new(None),
            stands_in: Mutex::new(None),
            pointed: broadcast::channel(64).0,
            chat: std::sync::Mutex::default(),
        }
    }

    pub fn is_available(&self) -> bool {
        self.screen_helper.is_some() || self.macuse_bin.is_some() || !fleet().computers.is_empty()
    }

    /// Whether `NB Code Screen.app` came with this copy.
    pub fn has_screen_helper(&self) -> bool {
        self.screen_helper.is_some()
    }

    /// Starts a second copy of the helper for "Show and tell". It connects to `daemon` with the key in `key_file`, and
    /// ends with that connection.
    pub async fn start_show(&self, daemon: &str, key_file: &Path) -> Result<()> {
        let helper = self.screen_helper.as_ref().context(NO_SCREEN_TOOL)?;
        helper.start(&["--show", "--daemon", daemon, "--key-file", &key_file.display().to_string()]).await
    }

    /// Hears where agents point on this Mac, just before they click there.
    pub fn watch_pointer(&self) -> broadcast::Receiver<Pointed> {
        self.pointed.subscribe()
    }

    /// Sending never waits, and nothing is written down while nobody listens.
    pub fn point(&self, thread_id: Option<&str>, at: Option<(i64, i64)>, does: &'static str) {
        if let Some(thread_id) = thread_id.filter(|_| self.pointed.receiver_count() > 0) {
            let _ = self.pointed.send(Pointed { thread_id: thread_id.into(), at, does });
        }
    }

    /// The chat is open and hears what agents are about to do, until the receiver is dropped.
    pub fn chat_opens(&self) -> mpsc::UnboundedReceiver<Way> {
        let (chat, asked) = mpsc::unbounded_channel();
        *self.chat.lock().unwrap_or_else(PoisonError::into_inner) = Some(chat);
        asked
    }

    /// Asks the chat to move out of the way. While it is closed there is nobody to ask, and no wait.
    pub async fn make_way(&self, keys: bool, points: &[(i64, i64)]) -> Result<()> {
        let chat = self.chat.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let (answer, heard) = oneshot::channel();
        if chat.is_some_and(|chat| chat.send(Way { keys, points: points.into(), answer }).is_ok())
            && let Ok(Ok(Err(why))) = tokio::time::timeout(WAY_WITHIN, heard).await
        {
            bail!(why);
        }
        Ok(())
    }

    fn has_mac_screen_tool(&self) -> bool {
        self.screen_helper.is_some() || self.macuse_bin.is_some()
    }

    /// The helper, once it has its permissions. Until then `macuse` goes on if it has them, so that an update never
    /// takes the screen away from agents.
    async fn helper(&self) -> Option<&MacScreenClient> {
        let helper = self.screen_helper.as_ref()?;
        let Some(macuse) = &self.macuse_bin else { return Some(helper) };
        let mut known = self.stands_in.lock().await;
        let stands_in = match *known {
            Some((since, stands_in)) if since.elapsed() < Duration::from_secs(PROBE_CACHE_TTL_SECS) => stands_in,
            _ => {
                let (check, limit) = (["check".to_string()], Duration::from_secs(10));
                let stands_in = !may_do_everything(helper.run(&check, None, limit).await)
                    && may_do_everything(run_macuse(macuse, &check, None, limit).await);
                *known = Some((Instant::now(), stands_in));
                stands_in
            }
        };
        (!stands_in).then_some(helper)
    }

    async fn run_mac_tool(&self, args: &[String], window_title: Option<&str>, limit: Duration) -> Result<MacToolOutput> {
        if let Some(helper) = self.helper().await {
            return helper.run(args, window_title, limit).await;
        }
        run_macuse(self.macuse_bin.as_ref().context(NO_SCREEN_TOOL)?, args, window_title, limit).await
    }

    /// This computer and the PCs in `fleet.json`. Other hosts in `~/.ssh/config` are left alone: a
    /// probe signs in over SSH, which nobody expects of an app on their production servers.
    pub fn list_targets(&self) -> Vec<ClusterTarget> {
        let mut out = vec![ClusterTarget {
            id: "mac".into(),
            label: if cfg!(target_os = "macos") { "Mac (Local)" } else { "This computer" }.into(),
            os: std::env::consts::OS.into(),
            transport: if self.screen_helper.is_some() { "nb-screen" } else { "macuse" }.into(),
            available: self.has_mac_screen_tool(),
            role: String::new(),
            status_note: if self.has_mac_screen_tool() { "Not checked yet" } else { NO_SCREEN_TOOL }.into(),
            latency_ms: None,
            permissions_ok: None,
            screen_setup: None,
        }];

        for pc in &fleet().computers {
            out.push(windows_target(&pc.id, pc.label.clone(), &pc.role, "Listed in fleet.json"));
        }
        out
    }

    /// Clears the cached 20-second `probe_targets` snapshot so the next call re-probes live.
    pub async fn invalidate_probe_cache(&self) {
        let mut cache = self.probe_cache.lock().await;
        *cache = None;
    }

    /// Live-probes Mac permissions and all configured SSH cluster hosts in parallel.
    /// Results are cached for 20 seconds inside `ComputerController`.
    pub async fn probe_targets(&self) -> Vec<ClusterTarget> {
        {
            let cache = self.probe_cache.lock().await;
            if let Some((ts, ref cached)) = *cache
                && ts.elapsed() < Duration::from_secs(PROBE_CACHE_TTL_SECS)
            {
                return cached.clone();
            }
        }

        let base_targets = self.list_targets();
        let mut probed: Vec<Option<ClusterTarget>> = vec![None; base_targets.len()];
        let mut join_set: JoinSet<(usize, ClusterTarget)> = JoinSet::new();

        // Kick off SSH probes concurrently while probing local Mac permissions in parallel
        let mut mac_slot: Option<(usize, ClusterTarget)> = None;
        for (idx, target) in base_targets.into_iter().enumerate() {
            if target.id == "mac" {
                mac_slot = Some((idx, target));
            } else {
                join_set.spawn(async move { (idx, probe_windows_target(target).await) });
            }
        }

        if let Some((idx, mut mac_target)) = mac_slot {
            let started = Instant::now();
            let perms = self.check_mac_permissions().await;
            let elapsed_ms = started.elapsed().as_millis() as u64;
            mac_target.available = perms.macuse_found;
            mac_target.latency_ms = Some(elapsed_ms);
            mac_target.permissions_ok = Some(perms.all_granted);
            mac_target.status_note = if perms.all_granted { "Screen ready".into() } else { perms.guidance };
            probed[idx] = Some(mac_target);
        }

        while let Some(res) = join_set.join_next().await {
            if let Ok((idx, updated)) = res
                && idx < probed.len()
            {
                probed[idx] = Some(updated);
            }
        }

        let final_targets: Vec<ClusterTarget> = probed.into_iter().flatten().collect();
        {
            let mut cache = self.probe_cache.lock().await;
            *cache = Some((Instant::now(), final_targets.clone()));
        }
        final_targets
    }

    /// Diagnoses macOS permissions (`macuse check`), parent process bundle context
    /// (`ps -o comm= -p <ppid>`), and code signing identity (`codesign -dvv`), returning
    /// clear actionable guidance and System Settings deep-links.
    pub async fn check_mac_permissions(&self) -> MacPermissionsStatus {
        let daemon_pid = std::process::id();
        let daemon_ppid = read_parent_pid(daemon_pid).await;
        let parent_comm = if daemon_ppid > 0 { read_process_comm(daemon_ppid).await } else { None };
        let current_exe = std::env::current_exe().ok().map(|p| p.display().to_string());

        let parent_bundle = parent_comm.as_deref().and_then(extract_app_bundle_path);
        let self_bundle = current_exe.as_deref().and_then(extract_app_bundle_path);
        let helper_bundle = self.helper().await.map(|h| h.app_bundle.display().to_string());
        let launched_by_app_bundle = helper_bundle.is_some() || parent_bundle.is_some() || self_bundle.is_some();

        let app_bundle_path = helper_bundle
            .clone()
            .or(parent_bundle)
            .or(self_bundle)
            .or_else(|| Path::new(DEFAULT_APP_BUNDLE_PATH).exists().then(|| DEFAULT_APP_BUNDLE_PATH.to_string()));

        let signing_identity = if let Some(ref bundle) = app_bundle_path { inspect_codesign_identity(bundle).await } else { None };

        let macuse_found = self.has_mac_screen_tool();
        let macuse_path = helper_bundle.clone().or_else(|| self.macuse_bin.as_ref().map(|p| p.display().to_string()));

        let (accessibility, post_event, screen_recording) = if macuse_found {
            match self.run_mac_tool(&["check".into()], None, Duration::from_secs(5)).await {
                Ok(out) => {
                    let combined = format!("{}\n{}", out.stdout, out.stderr);
                    parse_macuse_check_output(&combined)
                }
                _ => (false, false, false),
            }
        } else {
            (false, false, false)
        };

        let all_granted = macuse_found && accessibility && post_event && screen_recording;

        // With `NB Code Screen.app`, LaunchServices owns the helper's macOS identity regardless of who started `nbd`.
        let launch_guidance = if helper_bundle.is_some() { None } else { launch_guidance(launched_by_app_bundle, daemon_ppid) };
        let guidance = if macuse_found {
            // Whatever has lost its parent belongs to `launchd`, which is no app to give a permission to.
            let parent = parent_comm.as_deref().filter(|_| daemon_ppid > 1);
            let starter = helper_bundle
                .as_deref()
                .or_else(|| app_bundle_path.as_deref().filter(|_| launched_by_app_bundle))
                .or(parent)
                .unwrap_or("NB Code");
            let is_unsigned = signing_identity.as_deref().is_some_and(|name| name.eq_ignore_ascii_case("adhoc"));
            mac_permission_guidance(accessibility && post_event, screen_recording, starter, is_unsigned)
        } else {
            NO_SCREEN_TOOL.into()
        };

        MacPermissionsStatus {
            accessibility,
            post_event,
            screen_recording,
            all_granted,
            macuse_found,
            macuse_path,
            daemon_pid,
            daemon_ppid,
            launched_by_app_bundle,
            signing_identity,
            app_bundle_path,
            guidance,
            launch_guidance,
            accessibility_settings_url: ACCESSIBILITY_SETTINGS_URL.into(),
            screen_recording_settings_url: SCREEN_RECORDING_SETTINGS_URL.into(),
        }
    }

    /// Opens the requested macOS System Settings Privacy & Security pane directly.
    /// Accepts `"accessibility"` or `"screen_recording"` (and common aliases).
    pub async fn open_mac_privacy_settings(&self, pane: &str) -> Result<String> {
        let url = match pane.trim().to_ascii_lowercase().as_str() {
            "accessibility" | "ax" | "post_event" | "postevent" => ACCESSIBILITY_SETTINGS_URL,
            "screen_recording" | "screenrecording" | "screen" | "screen_capture" | "screencapture" => SCREEN_RECORDING_SETTINGS_URL,
            other => {
                bail!("unsupported macOS privacy pane `{other}` (expected `accessibility` or `screen_recording`)")
            }
        };

        if !cfg!(target_os = "macos") {
            bail!("open_mac_privacy_settings is only supported on macOS");
        }

        // macOS lists an app there only after it asked.
        if let Some(helper) = &self.screen_helper {
            let pane = if url == ACCESSIBILITY_SETTINGS_URL { "accessibility" } else { "screen_recording" };
            helper.run(&["request".into(), pane.into()], None, Duration::from_secs(10)).await?;
        }

        let out =
            tokio::time::timeout(Duration::from_secs(5), Command::new("/usr/bin/open").arg(url).kill_on_drop(true).output()).await??;

        if !out.status.success() {
            bail!("failed to open macOS privacy settings ({}): {}", url, String::from_utf8_lossy(&out.stderr).trim());
        }

        self.invalidate_probe_cache().await;
        *self.stands_in.lock().await = None;
        Ok(format!("Opened macOS Privacy Settings: {url}"))
    }

    /// Lists the open windows on `mac` or a PC from `fleet.json` without stealing focus.
    pub async fn list_windows(&self, host: Option<&str>) -> Result<Vec<DesktopWindow>> {
        let target = normalize_host(host, fleet());
        if target == "mac" {
            return self.list_mac_windows().await;
        }
        self.list_windows_pc(&target).await
    }

    async fn list_mac_windows(&self) -> Result<Vec<DesktopWindow>> {
        let out = self.run_mac_tool(&["windows".into()], None, Duration::from_secs(6)).await?;
        let mut windows = Vec::new();
        for line in out.stdout.lines() {
            let parts: Vec<&str> = line.split('\t').collect();
            if parts.len() >= 3 {
                windows.push(DesktopWindow {
                    host: "mac".into(),
                    window_id: parts[0].trim().to_string(),
                    pid: None,
                    app: parts[1].trim().to_string(),
                    title: parts[2].trim().to_string(),
                    bounds: parts.get(3).map(|s| s.trim().to_string()).unwrap_or_default(),
                    status: "ready".into(),
                });
            }
        }
        Ok(windows)
    }

    /// Only for the PCs in `fleet.json`: agents choose the name, and `ssh` would connect to any computer.
    fn desk(&self, host: &str) -> Result<&DeskClient> {
        if !fleet().computers.iter().any(|pc| pc.id == host) {
            bail!("`{host}` isn't one of the computers in fleet.json. Call computer_targets to see them.");
        }
        Ok(&self.desk)
    }

    /// Puts NB Code Screen on a Windows PC, updates it, or takes it off again.
    pub async fn set_up_screen(&self, host: &str, remove: bool) -> Result<()> {
        let host = normalize_host(Some(host), fleet());
        let done = self.desk(&host)?.set_up(&host, remove).await;
        self.invalidate_probe_cache().await;
        done
    }

    async fn list_windows_pc(&self, host: &str) -> Result<Vec<DesktopWindow>> {
        let mut out = vec![DesktopWindow {
            host: host.to_string(),
            window_id: "desktop".into(),
            pid: None,
            app: "Desktop".into(),
            title: format!("{host} desktop"),
            bounds: "fullscreen".into(),
            status: "ready".into(),
        }];
        out.extend(self.desk(host)?.windows(host).await?.into_iter().filter(|w| !w.title.is_empty()).map(|w| DesktopWindow {
            host: host.to_string(),
            window_id: w.hwnd.to_string(),
            pid: w.pid,
            app: app_name(&w.exe),
            bounds: format!("{},{} {}x{}", w.rect[0], w.rect[1], w.rect[2], w.rect[3]),
            status: if w.minimized { "minimized" } else { "ready" }.into(),
            title: w.title,
        }));
        Ok(out)
    }

    /// Captures the screen (or one window) plus its accessibility elements on the Mac or a Windows PC.
    pub async fn observe(
        &self,
        host: Option<&str>,
        app: &str,
        window_id: Option<&str>,
        pid: Option<u64>,
        window_title: Option<&str>,
        with_screenshot: bool,
    ) -> Result<ComputerObservation> {
        let target = normalize_host(host, fleet());
        let obs = if target == "mac" {
            self.observe_mac(app, window_id, window_title, with_screenshot).await?
        } else {
            self.observe_windows_pc(&target, app, window_id, pid, window_title, with_screenshot).await?
        };

        let now = Utc::now();
        let mut map = self.retained_states.lock().await;
        map.retain(|_, v| v.expires_at > now);
        map.insert(obs.state_id.clone(), obs.clone());
        Ok(obs)
    }

    async fn observe_mac(
        &self,
        app: &str,
        window_id: Option<&str>,
        window_title: Option<&str>,
        with_screenshot: bool,
    ) -> Result<ComputerObservation> {
        if !self.has_mac_screen_tool() {
            bail!(NO_SCREEN_TOOL);
        }
        let windows = self.list_mac_windows().await?;
        let window = if is_whole_desktop(app, window_id) { None } else { find_mac_window(&windows, app, window_id, window_title).cloned() };

        let shot = if with_screenshot { Some(self.capture_mac_screen(window.as_ref()).await?) } else { None };
        let view = shot.as_ref().map(|s| s.view.clone()).unwrap_or_default();

        let ax_args = vec!["ax".into(), app.into(), "--depth".into(), "4".into()];
        let mut elements = Vec::new();
        let mut notes = Vec::new();
        let listed = self.run_mac_tool(&ax_args, window_title, Duration::from_secs(8)).await;
        if !matches!(&listed, Ok(out) if out.success) {
            notes.push(
                "No element list: the app did not answer, or NB Code has no Accessibility permission. Use the picture and click by x/y."
                    .to_string(),
            );
        }
        if let Ok(out) = listed {
            for line in out.stdout.lines().map(str::trim).filter(|l| !l.is_empty()).take(100) {
                let (cx, cy) = parse_coords(line);
                let role = line.split_whitespace().next().unwrap_or("element");
                let label = match (cx, line.rfind(" @").or_else(|| line.rfind('('))) {
                    (Some(_), Some(at)) => line[..at].trim(),
                    _ => line,
                };
                elements.push(element(elements.len() + 1, role, label, cx.zip(cy), &view));
            }
        }

        if window.is_none() {
            if !is_whole_desktop(app, window_id) {
                notes.push(format!("No open window belongs to `{app}`, so this shows the main display."));
            }
            notes.extend(shot.as_ref().and_then(|s| on_other_displays(&windows, s.points)));
        }
        Ok(new_observation(
            "mac",
            app,
            window.as_ref().map(|w| w.window_id.clone()),
            None,
            window_title.map(String::from).or_else(|| window.map(|w| w.title)),
            elements,
            shot.map(|s| (s.jpeg, s.width, s.height)),
            (!notes.is_empty()).then(|| notes.join(" ")),
            view,
        ))
    }

    async fn observe_windows_pc(
        &self,
        host: &str,
        app: &str,
        window_id: Option<&str>,
        pid: Option<u64>,
        window_title: Option<&str>,
        with_screenshot: bool,
    ) -> Result<ComputerObservation> {
        let desk = self.desk(host)?;
        let window = if is_whole_desktop(app, window_id) {
            None
        } else {
            let windows = desk.windows(host).await?;
            let found =
                find_desk_window(&windows, app, window_id, pid, window_title).with_context(|| no_window_message(host, app, &windows))?;
            if found.minimized {
                bail!("`{}` on {host} is minimized. Call computer_act with action `focus_window` first.", found.title);
            }
            Some(found.clone())
        };

        let hwnd = window.as_ref().map(|w| w.hwnd);
        let shot = async {
            match with_screenshot {
                true => desk.shot(host, hwnd).await.map(Some),
                false => Ok(None),
            }
        };
        let (shot, found_elements) = tokio::join!(shot, desk.elements(host, hwnd, MAX_WINDOWS_ELEMENTS));
        let shot = shot?;

        let view = ScreenView {
            origin: shot.as_ref().map(|s| s.origin).unwrap_or_default(),
            scale: shot.as_ref().map(|s| s.scale).unwrap_or(1.0),
            desk_view_id: shot.as_ref().map(|s| s.view_id.clone()),
            hwnd,
        };
        let mut notes = Vec::new();
        if shot.as_ref().is_some_and(|s| s.locked) {
            notes.push(format!("{host} is locked: you can look, but input is refused until someone signs in."));
        } else if shot.is_some() && window.as_ref().is_some_and(|w| !w.foreground) {
            notes.push("This window isn't in front, so the picture may show what covers it. Use the action `focus_window` to bring it to the front.".into());
        }
        let elements = match found_elements {
            Ok(found) => found.iter().enumerate().map(|(i, e)| element(i + 1, &e.role, &e.label, Some(e.center), &view)).collect(),
            Err(e) => {
                notes.push(format!("No element list ({e}). Use the picture and click by x/y."));
                Vec::new()
            }
        };

        Ok(new_observation(
            host,
            app,
            hwnd.map(|id| id.to_string()),
            window.as_ref().and_then(|w| w.pid).or(pid),
            window.map(|w| w.title),
            elements,
            shot.map(|s| (s.jpeg, s.width, s.height)),
            (!notes.is_empty()).then(|| notes.join(" ")),
            view,
        ))
    }

    /// The computer an action would reach, if its observation still stands.
    pub async fn host_of(&self, req: &ComputerActionReq) -> Option<String> {
        match self.retained_states.lock().await.get(req.state_id.trim()) {
            Some(obs) => Some(obs.target_host.clone()),
            None => req.host.as_deref().map(|host| host.trim().to_lowercase()),
        }
    }

    pub async fn is_allowed(&self, agent: &str, host: &str) -> bool {
        self.allowed.lock().await.contains(&(agent.into(), host.into()))
    }

    pub async fn allow(&self, agent: &str, host: &str) {
        self.allowed.lock().await.insert((agent.into(), host.into()));
    }

    /// Executes an observation-bound desktop action on `mac` OR the retained Windows PC!
    /// NOCA Control #2 rejects unknown or expired `state_id` deterministically.
    /// `activate` / `focus_window` is also allowed directly without a `state_id` when `host` + `app` are given.
    /// `thread_id` is the chat of the agent that acts, if one does.
    pub async fn act(&self, thread_id: Option<&str>, req: ComputerActionReq) -> Result<String> {
        let action_norm = req.action.trim().to_ascii_lowercase();
        let trimmed_sid = req.state_id.trim();

        let obs = if trimmed_sid.is_empty() && matches!(action_norm.as_str(), "activate" | "focus_window") {
            let host_opt = req.host.as_deref().map(str::trim).filter(|s| !s.is_empty());
            let app_opt = req.app.as_deref().map(str::trim).filter(|s| !s.is_empty());
            let (Some(host_raw), Some(app_name)) = (host_opt, app_opt) else {
                bail!("`{}` needs a `state_id`, or both `host` and `app`.", req.action);
            };
            new_observation(
                &normalize_host(Some(host_raw), fleet()),
                app_name,
                req.window_id.clone(),
                None,
                req.label.clone(),
                Vec::new(),
                None,
                None,
                ScreenView::default(),
            )
        } else {
            let state = {
                let map = self.retained_states.lock().await;
                map.get(trimmed_sid).cloned()
            };
            state.filter(|obs| obs.expires_at >= Utc::now()).with_context(|| {
                format!(
                    "There is no observation `{trimmed_sid}` from the last {STATE_TTL_SECS} seconds. Call computer_observe, then act on the new picture."
                )
            })?
        };

        if obs.target_host == "mac" { self.act_mac(thread_id, &obs, &req).await } else { self.act_windows_pc(&obs, &req).await }
    }

    async fn capture_mac_screen(&self, window: Option<&DesktopWindow>) -> Result<MacShot> {
        let stamp = format!("nb-cu-{}-{}", std::process::id(), Utc::now().timestamp_micros());
        // A picture of the screen must not stay when the agent is stopped meanwhile.
        let jpg = Temporary::at(std::env::temp_dir().join(format!("{stamp}.jpg")));
        if let Some(helper) = self.helper().await {
            let mut args = vec!["shot".into(), jpg.display().to_string(), "--jpeg".into(), MAC_SHOT_LONGEST.into()];
            if let Some(w) = window {
                args.extend(["--window".into(), w.window_id.clone()]);
            }
            let out = helper.run(&args, None, Duration::from_secs(8)).await.context("the Mac screenshot timed out")?;
            if !out.success {
                bail!("the Mac screenshot failed: {}", out.stderr.trim());
            }
            let points = out.stdout.trim().split_once('x').and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)));
            return mac_shot(&jpg, points.context("NB Code Screen did not say how large the screenshot is")?, window).await;
        }
        let png = Temporary::at(std::env::temp_dir().join(format!("{stamp}.png")));
        let mut args = vec!["shot".into(), png.display().to_string()];
        if let Some(w) = window {
            args.push("--window".into());
            args.push(w.window_id.clone());
        }
        let out = self.run_mac_tool(&args, None, Duration::from_secs(8)).await.context("the Mac screenshot timed out")?;
        let png_bytes = tokio::fs::read(&*png)
            .await
            .with_context(|| format!("the Mac screenshot failed: {} (check Screen Recording permission)", out.stderr.trim()))?;
        let points = png_size(&png_bytes).context("the Mac screenshot is not a PNG")?;
        compress_mac_shot(&png, &jpg, points, window).await
    }

    async fn act_mac(&self, thread_id: Option<&str>, obs: &ComputerObservation, req: &ComputerActionReq) -> Result<String> {
        if !self.has_mac_screen_tool() {
            bail!(NO_SCREEN_TOOL);
        }
        let action = req.action.trim().to_ascii_lowercase();
        let target_app = req.app.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(&obs.app);
        let window_title = obs.window_title.as_deref().map(str::trim).filter(|t| !t.is_empty());

        let mut args: Vec<String> = Vec::new();
        let mut dragged_to = None;
        match action.as_str() {
            "ax_press" => {
                let lbl = req.label.as_deref().unwrap_or("").trim();
                if lbl.is_empty() {
                    bail!("ax_press requires `label`");
                }
                if let Some(at) = element_on_screen(obs, req) {
                    self.point(thread_id, Some(at), "click");
                }
                args.extend(["press".into(), target_app.into(), lbl.into()]);
            }
            "ax_setvalue" | "set_value" => {
                let lbl = req.label.as_deref().unwrap_or("").trim();
                let val = req.value.as_deref().or(req.text.as_deref()).unwrap_or("");
                if lbl.is_empty() {
                    bail!("{} requires `label`", req.action);
                }
                if let Some(at) = element_on_screen(obs, req) {
                    self.point(thread_id, Some(at), "type");
                }
                args.extend(["setvalue".into(), target_app.into(), lbl.into(), val.into()]);
            }
            "click" => {
                let (x, y) = screen_xy(obs, req, "click")?;
                self.make_way(false, &[(x, y)]).await?;
                self.point(thread_id, Some((x, y)), "click");
                args.extend(["click".into(), x.to_string(), y.to_string()]);
            }
            "double_click" => {
                let (x, y) = screen_xy(obs, req, "double_click")?;
                self.make_way(false, &[(x, y)]).await?;
                self.point(thread_id, Some((x, y)), "click");
                args.extend(["click".into(), x.to_string(), y.to_string(), "--double".into()]);
            }
            "right_click" => {
                let (x, y) = screen_xy(obs, req, "right_click")?;
                self.make_way(false, &[(x, y)]).await?;
                self.point(thread_id, Some((x, y)), "click");
                args.extend(["click".into(), x.to_string(), y.to_string(), "--right".into()]);
            }
            "move" => {
                let (x, y) = screen_xy(obs, req, "move")?;
                self.make_way(false, &[(x, y)]).await?;
                self.point(thread_id, Some((x, y)), "move");
                args.extend(["move".into(), x.to_string(), y.to_string()]);
            }
            "drag" => {
                let (x1, y1) = screen_xy(obs, req, "drag")?;
                let (Some(x2), Some(y2)) = (req.x2, req.y2) else {
                    bail!("drag requires `x`, `y`, `x2`, and `y2`");
                };
                let (x2, y2) = obs.view.to_screen(x2, y2);
                self.make_way(false, &[(x1, y1), (x2, y2)]).await?;
                self.point(thread_id, Some((x1, y1)), "drag");
                dragged_to = Some((x2, y2));
                args.extend(["drag".into(), x1.to_string(), y1.to_string(), x2.to_string(), y2.to_string()]);
            }
            "type" => {
                let text = req.text.as_deref().or(req.value.as_deref()).unwrap_or("");
                if text.is_empty() {
                    bail!("type action requires non-empty `text`");
                }
                self.make_way(true, &[]).await?;
                self.point(thread_id, None, "type");
                args.extend(["type".into(), text.into()]);
            }
            "key" => {
                let combo = req.key.as_deref().unwrap_or("").trim();
                if combo.is_empty() {
                    bail!("key action requires `key`");
                }
                self.make_way(true, &[]).await?;
                self.point(thread_id, None, "type");
                args.extend(["key".into(), combo.into()]);
            }
            "scroll" => {
                if req.x.is_some() && req.y.is_some() {
                    let (x, y) = screen_xy(obs, req, "scroll")?;
                    self.make_way(false, &[(x, y)]).await?;
                    self.point(thread_id, Some((x, y)), "scroll");
                    self.run_mac_tool(&["move".into(), x.to_string(), y.to_string()], None, Duration::from_secs(5)).await?;
                } else {
                    self.make_way(false, &[]).await?;
                    self.point(thread_id, None, "scroll");
                }
                args.extend(["scroll".into(), wheel_pixels(req.dy.unwrap_or(-3)).to_string()]);
                if let Some(dx) = req.dx
                    && dx != 0
                {
                    args.push(wheel_pixels(dx).to_string());
                }
            }
            "activate" | "focus_window" => {
                if target_app.is_empty() {
                    bail!("{} requires `app`", req.action);
                }
                args.extend(["activate".into(), target_app.into()]);
            }
            other => bail!("unsupported macOS computer action `{other}`"),
        }

        let out = self.run_mac_tool(&args, window_title, Duration::from_secs(10)).await?;
        let stdout = out.stdout.trim().to_string();
        let stderr = out.stderr.trim().to_string();
        if !out.success {
            bail!("Mac screen {} failed: {} {}", req.action, stdout, stderr);
        }
        if dragged_to.is_some() {
            self.point(thread_id, dragged_to, "drag");
        }
        Ok(if stdout.is_empty() { format!("OK: {} on mac/{} ({})", req.action, target_app, obs.state_id) } else { stdout })
    }

    async fn act_windows_pc(&self, obs: &ComputerObservation, req: &ComputerActionReq) -> Result<String> {
        let host = obs.target_host.as_str();
        let desk = self.desk(host)?;
        let action = req.action.trim().to_ascii_lowercase();
        if matches!(action.as_str(), "ax_setvalue" | "set_value") {
            let element = labelled_element(obs, req)?;
            let value = req.value.as_deref().or(req.text.as_deref()).unwrap_or("");
            desk.act(host, "click", pointer(obs, element)).await?;
            // Some fields don't know Ctrl+A.
            desk.act(host, "key", keyboard(obs, "combo", "ctrl+home ctrl+shift+end")).await?;
            match value {
                "" => desk.act(host, "key", keyboard(obs, "combo", "delete")).await?,
                text => desk.act(host, "type", keyboard(obs, "text", text)).await?,
            };
            return Ok(format!("OK: set the field on {host} ({})", obs.state_id));
        }

        let (op, args) = match action.as_str() {
            "ax_press" => ("click", pointer(obs, labelled_element(obs, req)?)),
            "click" => ("click", pointer(obs, image_xy(obs, req, "click")?)),
            "double_click" => ("click", with(pointer(obs, image_xy(obs, req, "double_click")?), json!({ "count": 2 }))),
            "right_click" => ("click", with(pointer(obs, image_xy(obs, req, "right_click")?), json!({ "button": "right" }))),
            "move" => ("move", pointer(obs, image_xy(obs, req, "move")?)),
            "drag" => {
                let from = image_xy(obs, req, "drag")?;
                let (Some(x2), Some(y2)) = (req.x2, req.y2) else {
                    bail!("drag requires `x`, `y`, `x2`, and `y2`");
                };
                let (from, to) = (pointer(obs, from), pointer(obs, (x2, y2)));
                let ends = json!({ "x1": from["x"], "y1": from["y"], "x2": to["x"], "y2": to["y"] });
                ("drag", with(from, ends))
            }
            "scroll" => {
                let middle = (obs.image_w.unwrap_or(0) as f64 / 2.0, obs.image_h.unwrap_or(0) as f64 / 2.0);
                let at = if req.x.is_some() { image_xy(obs, req, "scroll")? } else { middle };
                let wheel = json!({ "dy": wheel_notches(req.dy.unwrap_or(-3)), "dx": wheel_notches(req.dx.unwrap_or(0)) });
                ("scroll", with(pointer(obs, at), wheel))
            }
            "type" => {
                let text = req.text.as_deref().or(req.value.as_deref()).unwrap_or("");
                if text.is_empty() {
                    bail!("type action requires non-empty `text`");
                }
                ("type", keyboard(obs, "text", text))
            }
            "key" => {
                let combo = req.key.as_deref().unwrap_or("").trim();
                if combo.is_empty() {
                    bail!("key action requires `key`");
                }
                ("key", keyboard(obs, "combo", combo))
            }
            "focus_window" | "activate" => {
                let app = req.app.as_deref().unwrap_or(&obs.app);
                let window_id = req.window_id.as_deref().or(obs.window_id.as_deref());
                let title = req.label.as_deref().or(obs.window_title.as_deref());
                let windows = desk.windows(host).await?;
                let window =
                    find_desk_window(&windows, app, window_id, obs.pid, title).with_context(|| no_window_message(host, app, &windows))?;
                ("focus", json!({ "hwnd": window.hwnd }))
            }
            other => bail!(
                "`{other}` is not a computer action (use click, double_click, right_click, move, drag, scroll, type, key, focus_window, ax_press or set_value)"
            ),
        };
        let done = desk.act(host, op, args).await?;
        let landed = done["window"]
            .as_str()
            .or_else(|| done["foreground"]["title"].as_str())
            .or_else(|| done["title"].as_str())
            .filter(|t| !t.is_empty());
        Ok(match landed {
            Some(window) => format!("OK: {action} on {host} in \"{window}\" ({})", obs.state_id),
            None => format!("OK: {action} on {host} ({})", obs.state_id),
        })
    }
}

fn is_whole_desktop(app: &str, window_id: Option<&str>) -> bool {
    match window_id.map(str::trim).filter(|w| !w.is_empty()) {
        Some(id) => id.eq_ignore_ascii_case("desktop"),
        None => app.trim().is_empty() || app.trim().eq_ignore_ascii_case("desktop"),
    }
}

fn app_name(exe: &str) -> String {
    exe.strip_suffix(".exe").or_else(|| exe.strip_suffix(".EXE")).unwrap_or(exe).to_string()
}

fn contains_ci(haystack: &str, needle: &str) -> bool {
    haystack.to_lowercase().contains(&needle.to_lowercase())
}

fn find_mac_window<'a>(windows: &'a [DesktopWindow], app: &str, window_id: Option<&str>, title: Option<&str>) -> Option<&'a DesktopWindow> {
    if let Some(id) = window_id.map(str::trim).filter(|w| !w.is_empty()) {
        return windows.iter().find(|w| w.window_id == id);
    }
    let of_app = || windows.iter().filter(|w| contains_ci(&w.app, app.trim()));
    if let Some(title) = title.map(str::trim).filter(|t| !t.is_empty()) {
        return of_app().find(|w| contains_ci(&w.title, title));
    }
    of_app().find(|w| !w.title.is_empty()).or_else(|| of_app().next())
}

fn find_desk_window<'a>(
    windows: &'a [DeskWindow],
    app: &str,
    window_id: Option<&str>,
    pid: Option<u64>,
    title: Option<&str>,
) -> Option<&'a DeskWindow> {
    if let Some(id) = window_id.map(str::trim).filter(|w| !w.is_empty()) {
        return windows.iter().find(|w| w.hwnd.to_string() == id);
    }
    let app = app.trim();
    let title = title.map(str::trim).filter(|t| !t.is_empty());
    let matches = |w: &&DeskWindow| {
        pid.is_none_or(|p| w.pid == Some(p))
            && title.is_none_or(|t| contains_ci(&w.title, t))
            && (contains_ci(&w.exe, app) || contains_ci(&w.title, app))
            && !w.title.is_empty()
    };
    let hits: Vec<&DeskWindow> = windows.iter().filter(matches).collect();
    hits.iter().find(|w| w.foreground).or_else(|| hits.iter().find(|w| !w.minimized)).or_else(|| hits.first()).copied()
}

fn no_window_message(host: &str, app: &str, windows: &[DeskWindow]) -> String {
    let open: Vec<String> = windows
        .iter()
        .filter(|w| !w.title.is_empty())
        .take(12)
        .map(|w| format!("{} ({})", app_name(&w.exe), w.title.chars().take(40).collect::<String>()))
        .collect();
    format!("No window on {host} matches `{app}`. Open windows: {}", open.join(", "))
}

fn element(index: usize, role: &str, label: &str, screen_center: Option<(f64, f64)>, view: &ScreenView) -> AccessibilityElement {
    let center = screen_center.map(|(x, y)| view.to_image(x, y));
    let raw = match center {
        Some((x, y)) => format!("{role} \"{label}\" ({x}, {y})"),
        None => label.to_string(),
    };
    AccessibilityElement {
        index,
        role: role.to_string(),
        label: label.chars().take(120).collect(),
        center_x: center.map(|c| c.0),
        center_y: center.map(|c| c.1),
        raw: raw.chars().take(160).collect(),
    }
}

#[allow(clippy::too_many_arguments)]
fn new_observation(
    host: &str,
    app: &str,
    window_id: Option<String>,
    pid: Option<u64>,
    window_title: Option<String>,
    elements: Vec<AccessibilityElement>,
    picture: Option<(Vec<u8>, u32, u32)>,
    note: Option<String>,
    view: ScreenView,
) -> ComputerObservation {
    let now = Utc::now();
    let size = picture.as_ref().map(|p| (p.1, p.2));
    ComputerObservation {
        state_id: make_state_id(host, app, window_id.as_deref().unwrap_or("desktop"), now),
        target_host: host.to_string(),
        app: app.to_string(),
        window_id,
        pid,
        window_title,
        elements,
        screenshot_jpeg_base64: picture.map(|(jpeg, _, _)| base64::engine::general_purpose::STANDARD.encode(jpeg)),
        image_w: size.map(|s| s.0),
        image_h: size.map(|s| s.1),
        note,
        captured_at: now,
        expires_at: now + chrono::Duration::seconds(STATE_TTL_SECS),
        view,
    }
}

/// Names windows that a picture of the main display doesn't show.
fn on_other_displays(windows: &[DesktopWindow], (width, height): (u32, u32)) -> Option<String> {
    let elsewhere: Vec<String> = windows
        .iter()
        .filter(|w| !w.title.is_empty())
        .filter(|w| {
            parse_bounds(&w.bounds)
                .is_some_and(|(x, y, w, h)| !(0.0..width as f64).contains(&(x + w / 2.0)) || !(0.0..height as f64).contains(&(y + h / 2.0)))
        })
        .take(6)
        .map(|w| format!("{} \"{}\" ({})", w.app, w.title, w.window_id))
        .collect();
    (!elsewhere.is_empty()).then(|| {
        format!(
            "This picture shows the main display only. Windows on other displays: {}. Observe one by its window_id.",
            elsewhere.join(", ")
        )
    })
}

struct MacShot {
    jpeg: Vec<u8>,
    /// Size of what was captured, in screen points.
    points: (u32, u32),
    width: u32,
    height: u32,
    view: ScreenView,
}

/// The longer side of the JPEG that an agent gets.
const MAC_SHOT_LONGEST: &str = "1280";

/// For `macuse`, which saves a PNG with one pixel for each point.
async fn compress_mac_shot(png: &Path, jpg: &Path, points: (u32, u32), window: Option<&DesktopWindow>) -> Result<MacShot> {
    Command::new("/usr/bin/sips")
        .args(["-Z", MAC_SHOT_LONGEST, "-s", "format", "jpeg", "-s", "formatOptions", "72"])
        .arg(png)
        .arg("--out")
        .arg(jpg)
        .kill_on_drop(true)
        .output()
        .await?;
    mac_shot(jpg, points, window).await
}

/// The JPEG is smaller than what it shows, so the view has to carry that factor and the window's position.
async fn mac_shot(jpg: &Path, points: (u32, u32), window: Option<&DesktopWindow>) -> Result<MacShot> {
    let jpeg = tokio::fs::read(jpg).await.context("could not read the Mac screenshot")?;
    let (width, height) = jpeg_size(&jpeg).context("could not read the compressed screenshot")?;

    let bounds = window.and_then(|w| parse_bounds(&w.bounds));
    let view = ScreenView {
        origin: bounds.map(|b| (b.0, b.1)).unwrap_or_default(),
        scale: bounds.map(|b| b.2).unwrap_or(points.0 as f64) / width as f64,
        ..ScreenView::default()
    };
    Ok(MacShot { jpeg, points, width, height, view })
}

fn png_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let field = |at: usize| Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
    bytes.starts_with(b"\x89PNG").then_some(())?;
    Some((field(16)?, field(20)?)).filter(|(w, h)| *w > 0 && *h > 0)
}

/// Reads the size from the first start-of-frame marker.
fn jpeg_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut at = 2;
    while *bytes.get(at)? == 0xFF {
        let marker = *bytes.get(at + 1)?;
        if matches!(marker, 0xC0..=0xCF) && !matches!(marker, 0xC4 | 0xC8 | 0xCC) {
            let word = |i: usize| Some(u16::from_be_bytes([*bytes.get(i)?, *bytes.get(i + 1)?]) as u32);
            return Some((word(at + 7)?, word(at + 5)?));
        }
        at += 2 + u16::from_be_bytes([*bytes.get(at + 2)?, *bytes.get(at + 3)?]) as usize;
    }
    None
}

/// Parses `macuse windows` bounds, `x,y WxH`, into `(x, y, width, height)`.
fn parse_bounds(raw: &str) -> Option<(f64, f64, f64, f64)> {
    let (position, size) = raw.trim().split_once(' ')?;
    let (x, y) = position.split_once(',')?;
    let (w, h) = size.split_once('x')?;
    let bounds = (x.parse().ok()?, y.parse().ok()?, w.parse().ok()?, h.parse().ok()?);
    (bounds.2 > 0.0 && bounds.3 > 0.0).then_some(bounds)
}

fn image_xy(obs: &ComputerObservation, req: &ComputerActionReq, action: &str) -> Result<(f64, f64)> {
    let (Some(x), Some(y)) = (req.x, req.y) else {
        bail!("{action} requires `x` and `y` in pixels of the last picture");
    };
    if let (Some(w), Some(h)) = (obs.image_w, obs.image_h)
        && !((0.0..w as f64).contains(&x) && (0.0..h as f64).contains(&y))
    {
        bail!("({x}, {y}) is outside the {w}x{h} picture. Use pixels of the picture from computer_observe.");
    }
    Ok((x, y))
}

fn screen_xy(obs: &ComputerObservation, req: &ComputerActionReq, action: &str) -> Result<(i64, i64)> {
    let (x, y) = image_xy(obs, req, action)?;
    Ok(obs.view.to_screen(x, y))
}

fn labelled_element(obs: &ComputerObservation, req: &ComputerActionReq) -> Result<(f64, f64)> {
    let label = req.label.as_deref().unwrap_or("").trim();
    if label.is_empty() {
        bail!("{} requires `label`", req.action);
    }
    find_matching_element(&obs.elements, label).and_then(|e| e.center_x.zip(e.center_y)).with_context(|| {
        format!(
            "nothing labelled `{label}` among the {} elements seen on {}. Observe again, or click by x/y.",
            obs.elements.len(),
            obs.target_host
        )
    })
}

/// Where a labelled element is on the desktop. The helper finds it by its label, so not knowing this is no failure.
fn element_on_screen(obs: &ComputerObservation, req: &ComputerActionReq) -> Option<(i64, i64)> {
    let (x, y) = labelled_element(obs, req).ok()?;
    Some(obs.view.to_screen(x, y))
}

/// A place for the Windows worker: in pixels of the picture it sent, else of the screen. It refuses one
/// where another window covers the observed one.
fn pointer(obs: &ComputerObservation, (x, y): (f64, f64)) -> Value {
    match &obs.view.desk_view_id {
        Some(id) => json!({ "view_id": id, "x": x, "y": y, "hwnd": obs.view.hwnd }),
        None => {
            let (x, y) = obs.view.to_screen(x, y);
            json!({ "abs": true, "x": x, "y": y, "hwnd": obs.view.hwnd })
        }
    }
}

/// Text or keys for the Windows worker, which brings the observed window to the front first or refuses them.
fn keyboard(obs: &ComputerObservation, name: &str, value: &str) -> Value {
    json!({ name: value, "hwnd": obs.view.hwnd })
}

fn with(mut args: Value, more: Value) -> Value {
    if let (Some(args), Value::Object(more)) = (args.as_object_mut(), more) {
        args.extend(more);
    }
    args
}

/// Accepts wheel notches (`-3`) or pixel-style deltas (`-360`).
fn wheel_notches(delta: i64) -> i64 {
    if delta.abs() <= 10 {
        return delta;
    }
    let notches = (delta as f64 / 120.0).round() as i64;
    if notches == 0 { delta.signum() } else { notches.clamp(-20, 20) }
}

/// The same input for the Mac, which scrolls by pixels.
fn wheel_pixels(delta: i64) -> i64 {
    if delta.abs() <= 10 { delta * 100 } else { delta }
}

fn windows_target(alias: &str, label: String, role: &str, note: &str) -> ClusterTarget {
    ClusterTarget {
        id: alias.into(),
        label,
        os: "windows".into(),
        transport: "nb-screen".into(),
        available: true,
        role: role.into(),
        status_note: note.into(),
        latency_ms: None,
        permissions_ok: None,
        screen_setup: None,
    }
}

/// Reachability over SSH, plus whether the signed-in desktop can be seen and controlled.
async fn probe_windows_target(target: ClusterTarget) -> ClusterTarget {
    let host = target.id.clone();
    let desk = DeskClient::default();
    let (mut target, desktop) = tokio::join!(probe_ssh_target(target), desk.status(&host));
    if !target.available {
        return target;
    }
    match desktop {
        Ok(status) => {
            target.permissions_ok = Some(!status.locked);
            target.screen_setup = (!status.up_to_date).then(|| "update".into());
            target.status_note = match status.locked {
                true => "Locked: can be seen, not controlled".into(),
                false => format!("Screen ready ({}x{})", status.screen.0, status.screen.1),
            };
        }
        Err(e) if is_missing(&e) => {
            target.permissions_ok = Some(false);
            target.transport = "ssh".into();
            target.screen_setup = Some("install".into());
            target.status_note = "Shell only. To use its screen, the owner sets it up in the Browser panel, under Computers.".into();
        }
        Err(e) => {
            target.permissions_ok = Some(false);
            target.transport = "ssh".into();
            target.status_note = format!("Shell only: {e}").chars().take(160).collect();
        }
    }
    target
}

async fn probe_ssh_target(mut target: ClusterTarget) -> ClusterTarget {
    let started = Instant::now();
    let res = tokio::time::timeout(
        Duration::from_secs(4),
        Command::new("ssh").args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=2", &target.id, "echo OK"]).kill_on_drop(true).output(),
    )
    .await;

    match res {
        Ok(Ok(out)) if out.status.success() => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let ms = started.elapsed().as_millis() as u64;
            if stdout.contains("OK") {
                target.available = true;
                target.latency_ms = Some(ms);
                target.status_note = format!("Online ({ms}ms)");
            } else {
                target.available = true;
                target.latency_ms = Some(ms);
                target.status_note = format!("SSH connected ({ms}ms)");
            }
        }
        Ok(Ok(out)) => {
            target.available = false;
            target.latency_ms = None;
            let stderr = String::from_utf8_lossy(&out.stderr);
            let first_err = stderr.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("SSH probe failed");
            target.status_note = format!("Offline: {}", first_err.chars().take(90).collect::<String>());
        }
        Ok(Err(e)) => {
            target.available = false;
            target.latency_ms = None;
            target.status_note = format!("SSH error: {e}");
        }
        Err(_) => {
            target.available = false;
            target.latency_ms = None;
            target.status_note = "Timed out (>4s)".into();
        }
    }
    target
}

async fn read_parent_pid(pid: u32) -> u32 {
    let Ok(Ok(out)) = tokio::time::timeout(
        Duration::from_secs(2),
        Command::new("ps").args(["-o", "ppid=", "-p", &pid.to_string()]).kill_on_drop(true).output(),
    )
    .await
    else {
        return 0;
    };
    String::from_utf8_lossy(&out.stdout).trim().parse::<u32>().unwrap_or(0)
}

async fn read_process_comm(pid: u32) -> Option<String> {
    let Ok(Ok(out)) = tokio::time::timeout(
        Duration::from_secs(2),
        Command::new("ps").args(["-o", "comm=", "-p", &pid.to_string()]).kill_on_drop(true).output(),
    )
    .await
    else {
        return None;
    };
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!s.is_empty()).then_some(s)
}

async fn inspect_codesign_identity(bundle_path: &str) -> Option<String> {
    if !Path::new(bundle_path).exists() {
        return None;
    }
    let Ok(Ok(out)) =
        tokio::time::timeout(Duration::from_secs(4), Command::new("codesign").args(["-dvv", bundle_path]).kill_on_drop(true).output())
            .await
    else {
        return None;
    };
    let combined = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    parse_codesign_identity(&combined)
}

fn parse_codesign_identity(raw: &str) -> Option<String> {
    let mut team_id: Option<String> = None;
    let mut signature_kind: Option<String> = None;

    for line in raw.lines() {
        let trimmed = line.trim();
        if let Some(auth) = trimmed.strip_prefix("Authority=") {
            let auth = auth.trim();
            if !auth.is_empty() {
                return Some(auth.to_string());
            }
        } else if let Some(sig) = trimmed.strip_prefix("Signature=") {
            let sig = sig.trim();
            if !sig.is_empty() {
                signature_kind = Some(sig.to_string());
            }
        } else if let Some(tid) = trimmed.strip_prefix("TeamIdentifier=") {
            let tid = tid.trim();
            if !tid.is_empty() && !tid.eq_ignore_ascii_case("not set") {
                team_id = Some(tid.to_string());
            }
        }
    }

    if let Some(sig) = signature_kind
        && sig.eq_ignore_ascii_case("adhoc")
    {
        return Some("adhoc".into());
    }
    team_id.map(|t| format!("TeamIdentifier={t}"))
}

fn extract_app_bundle_path(path: &str) -> Option<String> {
    let trimmed = path.trim();
    if let Some(idx) = trimmed.find(".app/") {
        return Some(trimmed[..idx + 4].to_string());
    }
    if trimmed.ends_with(".app") {
        return Some(trimmed.to_string());
    }
    None
}

fn launch_guidance(launched_by_app_bundle: bool, ppid: u32) -> Option<String> {
    let why = match (launched_by_app_bundle, ppid) {
        (_, 1) => "The program that started NB Code's background process has ended",
        (false, _) => "NB Code's background process was not started by the NB Code app",
        (true, _) => return None,
    };
    Some(format!(
        "{why}, so macOS may not count the app's permissions for it, mostly after an update. If seeing or controlling this Mac fails: 1. Wait until no agent works, then restart the Mac or end the process `nbd`, and open NB Code from the Applications folder. 2. In System Settings, Privacy & Security, remove NB Code from {CONTROL_LIST} and Screen Recording and add it again. 3. If NB Code is listed in System Settings, General, Login Items & Extensions, turn it on there."
    ))
}

/// macOS 27 gave the list another name, and "Accessibility" there now only holds screen readers and the like.
const CONTROL_LIST: &str = "Accessibility (macOS 27 calls it System & App Protection Override)";

/// The steps that are left, in the words of System Settings. `starter` is the program or app that started NB Code, which
/// can be its own app: macOS gives the permission to that one.
fn mac_permission_guidance(can_control: bool, can_see: bool, starter: &str, is_unsigned: bool) -> String {
    let both = format!("{CONTROL_LIST} and in Screen Recording");
    let (not_yet, lists) = match (can_control, can_see) {
        (true, true) => return "Agents can see and control this Mac.".into(),
        (false, true) => ("Agents can see this Mac, but can't click or type in its apps yet.", CONTROL_LIST),
        (true, false) => ("Agents can click and type on this Mac, but can't see its screen yet.", "Screen Recording"),
        (false, false) => ("Agents can't see this Mac or use its apps yet. Websites work without this.", both.as_str()),
    };
    let app = Path::new(starter).file_stem().map_or(starter.into(), |name| name.to_string_lossy());
    let mut steps = format!("{not_yet} Open System Settings, Privacy & Security, turn on {app} in {lists}");
    // It starts for each use by itself.
    steps.push_str(&if app == "NB Code Screen" { ".".into() } else { format!(", and start {app} again.") });
    if app != "NB Code" && app != "NB Code Screen" {
        steps.push_str(&format!(" NB Code was started by {app}, so macOS asks for its permission."));
    } else if is_unsigned {
        steps.push_str(" If it is on already, remove it from the list and add it again: this copy of NB Code isn't signed, and macOS forgets it after each update.");
    }
    steps
}

/// Parses `macuse check` output into `(accessibility, post_event, screen_recording)`.
/// Supports single-line (`accessibility: false postEvent: false screenRecording: false`),
/// multi-line `key: value` / `key=value`, and JSON outputs.
pub fn parse_macuse_check_output(raw: &str) -> (bool, bool, bool) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return (false, false, false);
    }

    // 1. JSON output support (if macuse ever emits JSON)
    if trimmed.starts_with('{')
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed)
        && let Some(obj) = val.as_object()
    {
        let mut acc = false;
        let mut post = false;
        let mut screen = false;
        for (k, v) in obj {
            let b = v.as_bool().unwrap_or_else(|| v.as_str().map(parse_bool_token).unwrap_or_else(|| v.as_i64().is_some_and(|n| n != 0)));
            match normalize_perm_key(k).as_str() {
                "accessibility" => acc = b,
                "postevent" => post = b,
                "screenrecording" => screen = b,
                _ => {}
            }
        }
        return (acc, post, screen);
    }

    // 2. Tokenize key:value / key=value pairs safely (handles single-line & multi-line)
    let mut tokens: Vec<String> = Vec::new();
    let mut cur = String::new();
    for ch in trimmed.chars() {
        if ch == ':' || ch == '=' {
            if !cur.is_empty() {
                tokens.push(std::mem::take(&mut cur));
            }
            tokens.push(":".into());
        } else if ch.is_whitespace() || ch == ',' || ch == ';' || ch == '{' || ch == '}' {
            if !cur.is_empty() {
                tokens.push(std::mem::take(&mut cur));
            }
        } else if ch != '"' && ch != '\'' {
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }

    let mut accessibility = false;
    let mut post_event = false;
    let mut screen_recording = false;

    for win in tokens.windows(3) {
        if win[1] != ":" {
            continue;
        }
        let val = parse_bool_token(&win[2]);
        match normalize_perm_key(&win[0]).as_str() {
            "accessibility" => accessibility = val,
            "postevent" => post_event = val,
            "screenrecording" => screen_recording = val,
            _ => {}
        }
    }

    (accessibility, post_event, screen_recording)
}

fn normalize_perm_key(k: &str) -> String {
    k.chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_lowercase()).collect()
}

fn parse_bool_token(tok: &str) -> bool {
    matches!(tok.trim().to_ascii_lowercase().as_str(), "true" | "1" | "yes" | "granted" | "ok")
}

fn find_matching_element<'a>(elements: &'a [AccessibilityElement], query: &str) -> Option<&'a AccessibilityElement> {
    let q = query.trim();
    if q.is_empty() {
        return None;
    }
    let with_coords = |e: &&AccessibilityElement| e.center_x.is_some() && e.center_y.is_some();

    // 1. Exact label match
    if let Some(el) = elements.iter().filter(with_coords).find(|e| e.label == q) {
        return Some(el);
    }
    // 2. Case-insensitive exact label match
    let q_lower = q.to_ascii_lowercase();
    if let Some(el) = elements.iter().filter(with_coords).find(|e| e.label.to_ascii_lowercase() == q_lower) {
        return Some(el);
    }
    // 3. Case-insensitive substring match on label
    if let Some(el) = elements.iter().filter(with_coords).find(|e| e.label.to_ascii_lowercase().contains(&q_lower)) {
        return Some(el);
    }
    // 4. Case-insensitive substring match on raw description
    if let Some(el) = elements.iter().filter(with_coords).find(|e| e.raw.to_ascii_lowercase().contains(&q_lower)) {
        return Some(el);
    }
    // 5. Explicit `#index` lookup (e.g. "#3")
    if let Some(num_str) = q.strip_prefix('#')
        && let Ok(idx) = num_str.trim().parse::<usize>()
    {
        return elements.iter().filter(with_coords).find(|e| e.index == idx);
    }
    None
}

fn normalize_host(host: Option<&str>, fleet: &Fleet) -> String {
    let h = host.unwrap_or("mac").trim().to_lowercase();
    match h.as_str() {
        "" | "local" | "macos" => "mac".into(),
        other => fleet.computer_id(other).unwrap_or(other).to_string(),
    }
}

fn make_state_id(host: &str, app: &str, wid: &str, now: DateTime<Utc>) -> String {
    let mut hasher = Sha256::new();
    hasher.update(host.as_bytes());
    hasher.update(app.as_bytes());
    hasher.update(wid.as_bytes());
    hasher.update(now.timestamp_millis().to_string().as_bytes());
    format!("cst_{}", &hex::encode(hasher.finalize())[..14])
}

fn parse_coords(line: &str) -> (Option<f64>, Option<f64>) {
    // Handles both `... (x, y)` and macuse/nb-screen `... @x,y WxH`.
    if let Some(at) = line.rfind(" @") {
        let token = line[at + 2..].split_whitespace().next().unwrap_or("");
        let mut parts = token.split(',');
        if let (Some(xs), Some(ys)) = (parts.next(), parts.next())
            && let (Ok(x), Ok(y)) = (xs.trim().parse::<f64>(), ys.trim().parse::<f64>())
        {
            return (Some(x), Some(y));
        }
    }
    if let Some(start) = line.rfind('(')
        && let Some(end) = line[start..].find(')')
    {
        let inner = &line[start + 1..start + end];
        let mut parts = inner.split(',');
        if let (Some(xs), Some(ys)) = (parts.next(), parts.next())
            && let (Ok(x), Ok(y)) = (xs.trim().parse::<f64>(), ys.trim().parse::<f64>())
        {
            return (Some(x), Some(y));
        }
    }
    (None, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn missing_mac_permissions_are_explained_in_the_words_of_the_settings() {
        const APP: &str = "/Applications/NB Code.app";
        assert_eq!(mac_permission_guidance(true, true, APP, false), "Agents can see and control this Mac.");
        assert_eq!(
            mac_permission_guidance(false, false, APP, false),
            "Agents can't see this Mac or use its apps yet. Websites work without this. Open System Settings, Privacy & Security, turn on NB Code in Accessibility (macOS 27 calls it System & App Protection Override) and in Screen Recording, and start NB Code again."
        );
        assert_eq!(
            mac_permission_guidance(true, false, "/Applications/NB Code.app/Contents/Helpers/NB Code Screen.app", false),
            "Agents can click and type on this Mac, but can't see its screen yet. Open System Settings, Privacy & Security, turn on NB Code Screen in Screen Recording."
        );
        assert!(mac_permission_guidance(false, true, APP, true).contains("remove it from the list"));
        for starter in ["/System/Applications/Utilities/Terminal.app", "/opt/homebrew/bin/tmux"] {
            let steps = mac_permission_guidance(true, false, starter, true);
            assert!(steps.contains("was started by T") || steps.contains("turn on tmux in Screen Recording"), "{steps}");
            assert!(!steps.contains("signed"), "{steps}");
        }
    }

    #[test]
    fn a_process_the_app_did_not_start_says_what_to_do() {
        assert_eq!(launch_guidance(true, 812), None);
        for (by_app, ppid, why) in [(false, 1, "has ended"), (true, 1, "has ended"), (false, 812, "not started by the NB Code app")] {
            let steps = launch_guidance(by_app, ppid).unwrap();
            for part in [why, "open NB Code from the Applications folder", "Privacy & Security", "Login Items"] {
                assert!(steps.contains(part), "{part}: {steps}");
            }
        }
    }

    #[test]
    fn parse_macuse_check_output_handles_standard_and_variant_formats() {
        // Real macuse check single-line output
        assert_eq!(parse_macuse_check_output("accessibility: false postEvent: false screenRecording: false"), (false, false, false));
        assert_eq!(parse_macuse_check_output("accessibility: true postEvent: true screenRecording: true"), (true, true, true));
        assert_eq!(parse_macuse_check_output("accessibility: true postEvent: false screenRecording: true"), (true, false, true));

        // Multi-line mixed separators and case variants
        let multiline = "\
            Warning: diagnostic\n\
            Accessibility: YES\n\
            post_event=1\n\
            screen-recording : denied\n\
        ";
        assert_eq!(parse_macuse_check_output(multiline), (true, true, false));

        // JSON format support
        let json_out = r#"{"accessibility": true, "postEvent": false, "screenRecording": true}"#;
        assert_eq!(parse_macuse_check_output(json_out), (true, false, true));

        // Empty / malformed output defaults safely to false
        assert_eq!(parse_macuse_check_output(""), (false, false, false));
        assert_eq!(parse_macuse_check_output("Warning: accessibility check failed"), (false, false, false));
    }

    #[test]
    fn codesign_and_bundle_helpers_parse_real_macos_formats() {
        let dev_id = "\
            Identifier=com.example.nbcode\n\
            Authority=Developer ID Application: Example LLC (ABCDE12345)\n\
            Authority=Developer ID Certification Authority\n\
            TeamIdentifier=ABCDE12345\n\
        ";
        assert_eq!(parse_codesign_identity(dev_id).as_deref(), Some("Developer ID Application: Example LLC (ABCDE12345)"));

        let adhoc = "Signature=adhoc\nTeamIdentifier=not set\n";
        assert_eq!(parse_codesign_identity(adhoc).as_deref(), Some("adhoc"));

        assert_eq!(
            extract_app_bundle_path("/Applications/NB Code.app/Contents/MacOS/nb-code-desktop").as_deref(),
            Some("/Applications/NB Code.app")
        );
        assert_eq!(extract_app_bundle_path("/bin/zsh"), None);
    }

    fn observed(view: ScreenView, picture: Option<(u32, u32)>) -> ComputerObservation {
        let elements = vec![
            element(1, "Button", "Save As...", Some((440.0, 210.0)), &view),
            element(2, "Button", "Save", Some((420.0, 180.0)), &view),
        ];
        new_observation("studio-pc", "Editor", None, None, None, elements, picture.map(|(w, h)| (vec![0xFF], w, h)), None, view)
    }

    fn at(action: &str, x: f64, y: f64) -> ComputerActionReq {
        ComputerActionReq { action: action.into(), x: Some(x), y: Some(y), ..Default::default() }
    }

    #[test]
    fn mac_clicks_map_from_picture_pixels_to_screen_points() {
        // A 1710-point-wide display shown to the agent as a 1280-pixel picture.
        let screen = observed(ScreenView { scale: 1710.0 / 1280.0, ..Default::default() }, Some((1280, 829)));
        assert_eq!(screen_xy(&screen, &at("click", 640.0, 400.0), "click").unwrap(), (855, 534));

        // A window sitting on another display, partly at negative coordinates.
        let view = ScreenView { origin: (-430.0, -4030.0), scale: 3360.0 / 1280.0, ..Default::default() };
        let window = observed(view, Some((1280, 686)));
        assert_eq!(screen_xy(&window, &at("click", 0.0, 0.0), "click").unwrap(), (-430, -4030));
        assert_eq!(screen_xy(&window, &at("click", 640.0, 100.0), "click").unwrap(), (1250, -3768));

        let err = screen_xy(&screen, &at("click", 1500.0, 10.0), "click").unwrap_err().to_string();
        assert!(err.contains("outside the 1280x829 picture"), "{err}");
    }

    #[test]
    fn elements_share_the_picture_coordinate_space() {
        let view = ScreenView { scale: 2.0, desk_view_id: Some("v1".into()), ..Default::default() };
        let obs = observed(view, Some((1600, 900)));
        assert_eq!(obs.elements[1].raw, "Button \"Save\" (210, 90)");
        // An exact label wins over a longer label seen first.
        let press = ComputerActionReq { action: "ax_press".into(), label: Some("save".into()), ..Default::default() };
        assert_eq!(labelled_element(&obs, &press).unwrap(), (210.0, 90.0));
        let twice = with(pointer(&obs, (210.0, 90.0)), json!({ "count": 2 }));
        assert_eq!(twice, json!({ "view_id": "v1", "x": 210.0, "y": 90.0, "hwnd": null, "count": 2 }));
    }

    #[test]
    fn windows_input_without_a_picture_uses_absolute_pixels_and_the_observed_window() {
        let view = ScreenView { hwnd: Some(77), ..Default::default() };
        let obs = observed(view, None);
        assert_eq!(pointer(&obs, (5.0, 6.0)), json!({ "abs": true, "x": 5, "y": 6, "hwnd": 77 }));
        assert_eq!(keyboard(&obs, "text", "-rf"), json!({ "text": "-rf", "hwnd": 77 }));
    }

    #[tokio::test]
    async fn only_listed_computers_are_connected_to() {
        let computers = ComputerController::new();
        for name in ["-oProxyCommand=touch /tmp/nb-owned", "someone@production.example.com"] {
            let err = computers.list_windows(Some(name)).await.unwrap_err().to_string();
            assert!(err.contains("isn't one of the computers"), "{err}");
            assert!(computers.set_up_screen(name, false).await.is_err());
        }
    }

    #[test]
    fn wheel_accepts_notches_and_pixels() {
        assert_eq!([-3, 0, -360].map(wheel_pixels), [-300, 0, -360]);
        assert_eq!([-3, 0, -360, 30, 9999].map(wheel_notches), [-3, 0, -3, 1, 20]);
    }

    #[test]
    fn windows_resolve_by_id_then_foreground_then_visible() {
        let window = |hwnd, exe: &str, title: &str, minimized, foreground| DeskWindow {
            hwnd,
            pid: Some(hwnd as u64),
            title: title.into(),
            exe: exe.into(),
            rect: [0, 0, 1, 1],
            minimized,
            foreground,
        };
        let open = [
            window(1, "chrome.exe", "Mail", true, false),
            window(2, "chrome.exe", "Docs", false, false),
            window(3, "chrome.exe", "Maps", false, true),
            window(4, "RobloxStudioBeta.exe", "Place.rbxl", false, false),
        ];
        let hwnd = |app: &str, id: Option<&str>, title: Option<&str>| find_desk_window(&open, app, id, None, title).map(|w| w.hwnd);
        assert_eq!(hwnd("chrome", None, None), Some(3));
        assert_eq!(hwnd("chrome", None, Some("docs")), Some(2));
        assert_eq!(hwnd("chrome", Some("1"), None), Some(1));
        assert_eq!(hwnd("roblox", None, None), Some(4));
        assert_eq!(hwnd("blender", None, None), None);
        assert!(no_window_message("studio-pc", "blender", &open).contains("RobloxStudioBeta (Place.rbxl)"));
    }

    #[test]
    fn image_headers_and_window_bounds_parse() {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend(1710u32.to_be_bytes());
        png.extend(1107u32.to_be_bytes());
        assert_eq!(png_size(&png), Some((1710, 1107)));
        let jpeg = [0xFF, 0xD8, 0xFF, 0xE0, 0, 4, 0, 0, 0xFF, 0xC0, 0, 11, 8, 0x03, 0x3D, 0x05, 0x00, 3];
        assert_eq!(jpeg_size(&jpeg), Some((1280, 829)));
        assert_eq!(jpeg_size(&[0xFF, 0xD8]), None);
        assert_eq!(parse_bounds("-430,-4030 3360x1802"), Some((-430.0, -4030.0, 3360.0, 1802.0)));
        assert_eq!(parse_bounds("fullscreen"), None);
    }

    #[test]
    fn host_aliases_reach_the_ssh_name() {
        let fleet: Fleet = serde_json::from_value(json!({ "computers": [{ "id": "studio-pc", "aliases": ["gaming"] }] })).unwrap();
        for (given, ssh) in [("Gaming", "studio-pc"), ("STUDIO-PC", "studio-pc"), ("", "mac"), ("other", "other")] {
            assert_eq!(normalize_host(Some(given), &fleet), ssh);
        }
    }

    #[test]
    fn a_picture_of_the_main_display_names_what_it_leaves_out() {
        let window = |id: &str, title: &str, bounds: &str| DesktopWindow {
            host: "mac".into(),
            window_id: id.into(),
            pid: None,
            app: "Notes".into(),
            title: title.into(),
            bounds: bounds.into(),
            status: "ready".into(),
        };
        let here = window("1", "Here", "100,100 800x600");
        assert_eq!(on_other_displays(std::slice::from_ref(&here), (1710, 1107)), None);
        let note = on_other_displays(&[here, window("2", "There", "-1900,40 1800x900")], (1710, 1107)).unwrap();
        assert!(note.contains("\"There\" (2)") && !note.contains("Here"), "{note}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_mac_without_permission_says_so_and_a_stopped_action_ends() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(nb_core::new_id("macuse"));
        std::fs::create_dir_all(&dir).unwrap();
        let tool = dir.join("macuse");
        let script = "#!/bin/sh\ncase $1 in windows) ;; type) echo $$ > \"$2\"; exec sleep 30 ;; *) exit 1 ;; esac\n";
        std::fs::write(&tool, script).unwrap();
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o700)).unwrap();
        let screen = ComputerController { screen_helper: None, macuse_bin: Some(tool), ..ComputerController::new() };
        let seen = screen.observe(None, "Desktop", None, None, None, false).await.unwrap();
        assert!(seen.note.unwrap().contains("Accessibility permission"));

        let pid_file = dir.join("pid");
        let typing = ComputerActionReq {
            state_id: seen.state_id,
            action: "type".into(),
            text: Some(pid_file.display().to_string()),
            ..Default::default()
        };
        let stopped = tokio::time::timeout(Duration::from_millis(700), screen.act(None, typing)).await;
        assert!(stopped.is_err(), "the turn was stopped while the action ran");
        let pid = std::fs::read_to_string(&pid_file).unwrap();
        for _ in 0..400 {
            tokio::time::sleep(Duration::from_millis(40)).await;
            if !std::process::Command::new("kill").args(["-0", pid.trim()]).stderr(std::process::Stdio::null()).status().unwrap().success()
            {
                break;
            }
        }
        let still_there =
            std::process::Command::new("kill").args(["-0", pid.trim()]).stderr(std::process::Stdio::null()).status().unwrap().success();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(!still_there, "the action goes on after the turn was stopped");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn no_picture_of_the_screen_stays_when_the_agent_is_stopped() {
        use std::os::unix::fs::PermissionsExt;
        let dir = Temporary::at(std::env::temp_dir().join(nb_core::new_id("macuse")));
        std::fs::create_dir_all(&*dir).unwrap();
        let (tool, taken) = (dir.join("macuse"), dir.join("taken"));
        std::fs::write(&tool, format!("#!/bin/sh\necho picture > \"$2\"; echo \"$2\" > {}; exec sleep 30\n", taken.display())).unwrap();
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o700)).unwrap();
        let screen = ComputerController { screen_helper: None, macuse_bin: Some(tool), ..ComputerController::new() };
        tokio::select! {
            _ = screen.capture_mac_screen(None) => panic!("the picture was finished"),
            _ = async { while std::fs::read_to_string(&taken).unwrap_or_default().is_empty() { tokio::time::sleep(Duration::from_millis(5)).await } } => {}
        }
        let picture = std::fs::read_to_string(&taken).unwrap();
        assert!(!Path::new(picture.trim()).exists(), "{picture}");
    }

    #[tokio::test]
    async fn act_rejects_unknown_state_and_requires_host_app_for_direct_focus() {
        let ctrl = ComputerController::new();

        let err = ctrl
            .act(
                None,
                ComputerActionReq {
                    state_id: "cst_missing".into(),
                    action: "click".into(),
                    x: Some(10.0),
                    y: Some(20.0),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("Call computer_observe"));

        // Direct focus without host/app -> rejected
        let err_focus = ctrl
            .act(None, ComputerActionReq { state_id: String::new(), action: "activate".into(), ..Default::default() })
            .await
            .unwrap_err();
        assert!(err_focus.to_string().contains("host"));
    }

    #[test]
    fn parse_coords_reads_both_parenthesized_and_at_notation() {
        assert_eq!(parse_coords("AXButton \"Save\" @120,340 80x28"), (Some(120.0), Some(340.0)));
        assert_eq!(parse_coords("Button \"Save\" (120, 340)"), (Some(120.0), Some(340.0)));
        assert_eq!(parse_coords("AXStaticText \"Hello\""), (None, None));
    }

    /// The address of a socket has room for about 100 letters, and the folder for temporary files can take up most of them.
    fn short_folder() -> Temporary {
        Temporary::at(std::env::temp_dir().join(&nb_core::new_id("nbs")[..12]))
    }

    /// A helper that knows `good-token` and has the permissions, or not. It notes what it was asked to do.
    #[cfg(unix)]
    fn stand_in_helper(dir: &Path, granted: bool) -> (MacScreenClient, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let (socket_path, token_path) = (dir.join("mac-screen.sock"), dir.join("mac-screen.token"));
        std::fs::write(&token_path, "good-token\n").unwrap();
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let (listener, notes) = (tokio::net::UnixListener::bind(&socket_path).unwrap(), asked.clone());
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let mut stream = BufReader::new(stream);
                let mut line = String::new();
                stream.read_line(&mut line).await.unwrap();
                let req: serde_json::Value = serde_json::from_str(&line).unwrap();
                let what = req["args"][0].as_str().unwrap();
                let (ok, stdout, stderr) = match what {
                    _ if req["token"] != "good-token" => (false, String::new(), "unauthorized"),
                    "check" => (true, format!("accessibility: {granted} postEvent: {granted} screenRecording: {granted}\n"), ""),
                    "windows" => (true, "101\tNotes\tDraft\t0,0 800x600\n".into(), ""),
                    "shot" if req["args"][5] == "404" => (false, String::new(), "macOS gave no picture of window 404"),
                    "shot" => {
                        assert_eq!((&req["args"][2], &req["args"][3]), (&json!("--jpeg"), &json!("1280")));
                        // The header of one with 1280x829 pixels.
                        let jpeg = [0xFF, 0xD8, 0xFF, 0xC0, 0, 11, 8, 0x03, 0x3D, 0x05, 0x00, 3];
                        std::fs::write(req["args"][1].as_str().unwrap(), jpeg).unwrap();
                        (true, "1710x1107\n".into(), "")
                    }
                    _ => (true, String::new(), ""),
                };
                notes.lock().unwrap().push(what.to_string());
                if what == "type" {
                    continue; // It hangs up after it typed.
                }
                let reply = json!({ "ok": ok, "stdout": stdout, "stderr": stderr });
                stream.write_all(format!("{reply}\n").as_bytes()).await.unwrap();
            }
        });
        (MacScreenClient { app_bundle: dir.join(SCREEN_HELPER_BUNDLE_NAME), socket_path, token_path, starting: Mutex::new(()) }, asked)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_helper_makes_the_whole_screenshot() {
        let dir = short_folder();
        std::fs::create_dir_all(&*dir).unwrap();
        let (helper, _) = stand_in_helper(&dir, true);
        let screen = ComputerController { screen_helper: Some(helper), macuse_bin: None, ..ComputerController::new() };
        let desktop = screen.capture_mac_screen(None).await.unwrap();
        assert_eq!((desktop.width, desktop.height, desktop.points), (1280, 829, (1710, 1107)));
        assert_eq!(desktop.view.to_screen(1280.0, 829.0), (1710, 1107), "a click at the corner is at the corner of the screen");

        let mut window = screen.list_mac_windows().await.unwrap().remove(0);
        window.bounds = "-430,30 640x415".into();
        let shot = screen.capture_mac_screen(Some(&window)).await.unwrap();
        assert_eq!(shot.view.to_screen(1280.0, 0.0), (210, 30));
        window.window_id = "404".into();
        let gone = screen.capture_mac_screen(Some(&window)).await.err().unwrap().to_string();
        assert!(gone.contains("no picture of window 404"), "{gone}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_agent_shows_where_it_points_before_it_clicks() {
        let dir = short_folder();
        std::fs::create_dir_all(&*dir).unwrap();
        let (helper, asked) = stand_in_helper(&dir, true);
        let screen = ComputerController { screen_helper: Some(helper), macuse_bin: None, ..ComputerController::new() };
        let element = |label: &str, at: Option<(f64, f64)>| AccessibilityElement {
            index: 0,
            role: "AXButton".into(),
            label: label.into(),
            raw: label.into(),
            center_x: at.map(|at| at.0),
            center_y: at.map(|at| at.1),
        };
        // A window on a second display, left of the first, in a picture of half its size.
        let view = ScreenView { origin: (-1000.0, 50.0), scale: 2.0, ..ScreenView::default() };
        let elements = vec![element("Save", Some((100.0, 20.0))), element("Hidden", None)];
        let seen = new_observation("mac", "Notes", None, None, None, elements, Some((vec![], 400, 300)), None, view);
        let state_id = seen.state_id.clone();
        let mut pc = seen.clone();
        (pc.state_id, pc.target_host) = ("cst_pc".into(), "some-pc".into());
        screen.retained_states.lock().await.extend([(state_id.clone(), seen), (pc.state_id.clone(), pc)]);
        let req = |action: &str| ComputerActionReq { state_id: state_id.clone(), action: action.into(), ..Default::default() };
        let at = |action: &str| ComputerActionReq { x: Some(10.0), y: Some(30.0), ..req(action) };
        let labelled = |action: &str, label: &str| ComputerActionReq { label: Some(label.into()), value: Some("x".into()), ..req(action) };

        screen.act(Some("thr_1"), at("click")).await.unwrap();
        let mut pointer = screen.watch_pointer();
        assert!(pointer.try_recv().is_err(), "nothing was kept for later");
        screen.act(None, at("click")).await.unwrap();
        assert!(pointer.try_recv().is_err(), "a person who clicks sees their own mouse");
        let _ = screen.act(Some("thr_1"), ComputerActionReq { state_id: "cst_pc".into(), ..at("click") }).await;
        assert!(pointer.try_recv().is_err(), "that was another computer's desktop");

        let drag = ComputerActionReq { x2: Some(20.0), y2: Some(40.0), ..at("drag") };
        let key = ComputerActionReq { key: Some("cmd+s".into()), ..req("key") };
        for (req, shown) in [
            (at("double_click"), vec![(Some((-980, 110)), "click")]),
            (at("move"), vec![(Some((-980, 110)), "move")]),
            (at("scroll"), vec![(Some((-980, 110)), "scroll")]),
            (req("scroll"), vec![(None, "scroll")]),
            (drag, vec![(Some((-980, 110)), "drag"), (Some((-960, 130)), "drag")]),
            (key, vec![(None, "type")]),
            (labelled("ax_press", "Save"), vec![(Some((-800, 90)), "click")]),
            (labelled("set_value", "Save"), vec![(Some((-800, 90)), "type")]),
            (labelled("ax_press", "Hidden"), vec![]),
            (ComputerActionReq { x: Some(900.0), ..at("click") }, vec![]),
        ] {
            let action = req.action.clone();
            let _ = screen.act(Some("thr_1"), req).await;
            let mut heard = Vec::new();
            while let Ok(pointed) = pointer.try_recv() {
                assert_eq!(pointed.thread_id, "thr_1");
                heard.push((pointed.at, pointed.does));
            }
            assert_eq!(heard, shown, "{action}");
        }

        // Someone who listens but never reads can't hold up a click.
        let clicks = asked.lock().unwrap().len();
        for _ in 0..100 {
            screen.act(Some("thr_1"), at("click")).await.unwrap();
        }
        assert_eq!(asked.lock().unwrap().iter().skip(clicks).filter(|what| *what == "click").count(), 100);
        drop(dir);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_agent_asks_an_open_chat_before_it_uses_mouse_or_keyboard() {
        let dir = short_folder();
        std::fs::create_dir_all(&*dir).unwrap();
        let (helper, asked) = stand_in_helper(&dir, true);
        let screen = ComputerController { screen_helper: Some(helper), macuse_bin: None, ..ComputerController::new() };
        let seen = new_observation("mac", "Notes", None, None, None, vec![], Some((vec![], 400, 300)), None, ScreenView::default());
        let req = |action: &str| ComputerActionReq { state_id: seen.state_id.clone(), action: action.into(), ..Default::default() };
        let at = |action: &str| ComputerActionReq { x: Some(10.0), y: Some(30.0), ..req(action) };
        screen.retained_states.lock().await.insert(seen.state_id.clone(), seen.clone());

        let mut chat = screen.chat_opens();
        let actions = [
            (at("click"), false, vec![(10, 30)]),
            (at("double_click"), false, vec![(10, 30)]),
            (at("right_click"), false, vec![(10, 30)]),
            (at("move"), false, vec![(10, 30)]),
            (at("scroll"), false, vec![(10, 30)]),
            (req("scroll"), false, vec![]),
            (ComputerActionReq { x2: Some(20.0), y2: Some(40.0), ..at("drag") }, false, vec![(10, 30), (20, 40)]),
            (ComputerActionReq { text: Some("Hi".into()), ..req("type") }, true, vec![]),
            (ComputerActionReq { key: Some("cmd+s".into()), ..req("key") }, true, vec![]),
        ];
        for (req, keys, points) in actions {
            let action = req.action.clone();
            let (done, ()) = tokio::join!(screen.act(None, req), async {
                let way = tokio::time::timeout(Duration::from_secs(20), chat.recv()).await;
                let way = way.unwrap_or_else(|_| panic!("{action} does not ask")).unwrap();
                assert_eq!((way.keys, way.points), (keys, points), "{action}");
                way.answer.send(Err("The person is writing.".into())).unwrap();
            });
            assert_eq!(done.unwrap_err().to_string(), "The person is writing.");
        }
        assert!(asked.lock().unwrap().is_empty(), "nothing was clicked or typed");

        let (done, ()) = tokio::join!(screen.act(None, at("click")), async {
            chat.recv().await.unwrap().answer.send(Ok(())).unwrap();
        });
        done.unwrap();
        screen.act(None, ComputerActionReq { label: Some("Save".into()), ..req("ax_press") }).await.unwrap();
        assert!(chat.try_recv().is_err(), "that needs neither mouse nor keyboard");
        drop(chat);
        screen.act(None, at("click")).await.unwrap();
        assert_eq!(*asked.lock().unwrap(), ["click", "press", "click"]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_helper_is_used_under_its_own_name_and_nothing_is_done_twice() {
        let dir = short_folder();
        std::fs::create_dir_all(&*dir).unwrap();
        let (helper, asked) = stand_in_helper(&dir, true);
        let screen = ComputerController { screen_helper: Some(helper), macuse_bin: None, ..ComputerController::new() };
        let perms = screen.check_mac_permissions().await;
        assert!(perms.all_granted && perms.launched_by_app_bundle && perms.launch_guidance.is_none());
        assert!(perms.app_bundle_path.unwrap().ends_with(SCREEN_HELPER_BUNDLE_NAME));
        let windows = screen.list_windows(Some("mac")).await.unwrap();
        assert_eq!((windows.len(), windows[0].app.as_str(), windows[0].title.as_str()), (1, "Notes", "Draft"));

        asked.lock().unwrap().clear();
        assert!(screen.run_mac_tool(&["type".into(), "hello".into()], None, Duration::from_secs(5)).await.is_err());
        assert_eq!(*asked.lock().unwrap(), ["type"], "what was typed must not be typed again");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn macuse_goes_on_until_the_helper_has_its_permissions() {
        use std::os::unix::fs::PermissionsExt;
        for (helper_may, macuse_may, uses_helper) in [(true, true, true), (false, true, false), (false, false, true)] {
            let dir = short_folder();
            std::fs::create_dir_all(&*dir).unwrap();
            let macuse = dir.join("macuse");
            let says = format!("accessibility: {macuse_may} postEvent: {macuse_may} screenRecording: {macuse_may}");
            std::fs::write(&macuse, format!("#!/bin/sh\necho '{says}'\n")).unwrap();
            std::fs::set_permissions(&macuse, std::fs::Permissions::from_mode(0o700)).unwrap();
            let (helper, _) = stand_in_helper(&dir, helper_may);
            let screen = ComputerController { screen_helper: Some(helper), macuse_bin: Some(macuse), ..ComputerController::new() };
            assert_eq!(screen.helper().await.is_some(), uses_helper, "helper {helper_may}, macuse {macuse_may}");
            let perms = screen.check_mac_permissions().await;
            assert_eq!(perms.all_granted, helper_may || macuse_may);
            // What is left to turn on is the helper, which keeps its permission.
            assert_eq!(perms.guidance.contains("NB Code Screen"), !helper_may && !macuse_may, "{}", perms.guidance);
        }
    }

    #[test]
    fn the_helper_is_found_beside_nbd_and_inside_the_app_only() {
        let dir = short_folder();
        let at = |app: &str| {
            let program = dir.join(app).join(SCREEN_HELPER_BUNDLE_NAME).join(SCREEN_HELPER_EXEC_REL);
            std::fs::create_dir_all(program.parent().unwrap()).unwrap();
            std::fs::write(program, "").unwrap();
        };
        at("release");
        at("NB Code.app/Contents/Helpers");
        std::fs::create_dir_all(dir.join("NB Code.app/Contents/MacOS")).unwrap();
        assert!(screen_helper_beside(&dir.join("release/nbd")).is_some());
        assert!(screen_helper_beside(&dir.join("NB Code.app/Contents/MacOS/nbd")).is_some());
        assert!(screen_helper_beside(&dir.join("elsewhere/nbd")).is_none());
    }
}
