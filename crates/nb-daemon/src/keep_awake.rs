//! Keeps this computer awake while agents work.
//!
//! On macOS and Linux, a small system program holds it awake for as long as its stdin pipe stays
//! open, so the OS lets the computer sleep again however NB Code ends. On Windows, a dedicated
//! worker thread holds `SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED)`.

use crate::orchestrator::AppState;
use axum::{Json, Router, routing::get};
use nb_core::KeepAwake;
use serde::Serialize;
#[cfg(not(target_os = "windows"))]
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
#[cfg(not(target_os = "windows"))]
use tokio::process::{Child, ChildStdin, Command};

const TICK: Duration = Duration::from_secs(5);
/// Between two replies of the same work the computer shouldn't start to fall asleep.
const GRACE: Duration = Duration::from_secs(60);
/// A program that refuses says so at once.
#[cfg(not(target_os = "windows"))]
const REFUSES_WITHIN: Duration = Duration::from_millis(700);
const TRY_AGAIN: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
struct Status {
    awake: bool,
    /// Why the computer may sleep although it shouldn't.
    problem: Option<String>,
}

static STATUS: Mutex<Status> = Mutex::new(Status { awake: false, problem: None });

fn set_status(next: Status) {
    *STATUS.lock().unwrap_or_else(|e| e.into_inner()) = next;
}

/// Ends when its input closes, which also ends the program that started it and holds the computer awake.
#[cfg(not(target_os = "windows"))]
fn holder(mode: KeepAwake) -> Command {
    let mut command;
    if cfg!(target_os = "macos") {
        command = Command::new("/usr/bin/caffeinate");
        // `-s` only counts while the Mac is plugged in. The system looks after that itself.
        command.args([if mode == KeepAwake::OnPower { "-s" } else { "-i" }, "/bin/cat"]);
    } else {
        command = Command::new("systemd-inhibit");
        command.args(["--what=sleep:idle", "--who=NB Code", "--why=Agents are working", "--mode=block", "cat"]);
    }
    command
}

/// Whether the computer is plugged in, where that has to be found out here. One without a battery always is.
#[cfg(any(target_os = "linux", test))]
fn on_power(supplies: &std::path::Path) -> bool {
    let read = |path: std::path::PathBuf| std::fs::read_to_string(path).unwrap_or_default().trim().to_string();
    let all: Vec<_> = std::fs::read_dir(supplies).into_iter().flatten().flatten().map(|entry| entry.path()).collect();
    let is_plugged_in = all.iter().any(|supply| read(supply.join("type")) != "Battery" && read(supply.join("online")) == "1");
    let has_battery = all.iter().any(|supply| read(supply.join("type")) == "Battery" && read(supply.join("scope")) != "Device");
    is_plugged_in || !has_battery
}

fn system_on_power() -> bool {
    #[cfg(target_os = "macos")]
    {
        true
    }
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
        // SAFETY: `status` is zero-initialized POD struct passed to Win32 API.
        unsafe {
            let mut status: SYSTEM_POWER_STATUS = std::mem::zeroed();
            if GetSystemPowerStatus(&mut status) == 0 {
                return true;
            }
            // ACLineStatus == 1 means AC online; BatteryFlag & 128 means no system battery (desktop).
            status.ACLineStatus != 0 || (status.BatteryFlag & 128) != 0
        }
    }
    #[cfg(target_os = "linux")]
    {
        on_power("/sys/class/power_supply".as_ref())
    }
}

fn wanted(mode: KeepAwake, plugged_in: bool, since_work: Option<Duration>) -> bool {
    let allowed = match mode {
        KeepAwake::Off => false,
        KeepAwake::OnPower => plugged_in,
        KeepAwake::Always => true,
    };
    allowed && since_work.is_some_and(|since| since < GRACE)
}

#[cfg(not(target_os = "windows"))]
struct Hold {
    child: Child,
    /// Kept apart from the child, which closes its own input as soon as anyone waits for it.
    input: ChildStdin,
    mode: KeepAwake,
}

#[cfg(not(target_os = "windows"))]
impl Hold {
    async fn start_system(mode: KeepAwake) -> Result<Self, String> {
        Self::start(mode, holder(mode)).await
    }

    async fn start(mode: KeepAwake, mut command: Command) -> Result<Self, String> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| format!("This computer has no way to be kept awake: {e}"))?;
        let input = child.stdin.take().expect("piped");
        let Ok(_) = tokio::time::timeout(REFUSES_WITHIN, child.wait()).await else {
            return Ok(Self { child, input, mode });
        };
        let mut said = String::new();
        if let Some(mut err) = child.stderr.take() {
            let _ = tokio::io::AsyncReadExt::read_to_string(&mut err, &mut said).await;
        }
        let reason = said.lines().map(str::trim).find(|line| !line.is_empty()).map_or_else(|| "it ended at once".to_string(), String::from);
        Err(format!("The system doesn't let NB Code keep it awake: {reason}"))
    }

    fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    async fn release(mut self) {
        drop(self.input);
        if tokio::time::timeout(Duration::from_secs(2), self.child.wait()).await.is_err() {
            let _ = self.child.kill().await;
        }
    }
}

#[cfg(target_os = "windows")]
struct Hold {
    stop: Option<std::sync::mpsc::Sender<()>>,
    worker: Option<std::thread::JoinHandle<()>>,
    mode: KeepAwake,
}

#[cfg(target_os = "windows")]
impl Hold {
    async fn start_system(mode: KeepAwake) -> Result<Self, String> {
        use windows_sys::Win32::System::Power::{ES_CONTINUOUS, ES_SYSTEM_REQUIRED, SetThreadExecutionState};
        let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
        let worker = std::thread::Builder::new()
            .name("nb-keep-awake".into())
            .spawn(move || {
                // SAFETY: `SetThreadExecutionState` affects only this dedicated thread.
                let prev = unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) };
                if prev == 0 {
                    let _ = ready_tx.send(Err("Windows refused to keep this computer awake.".into()));
                    return;
                }
                let _ = ready_tx.send(Ok(()));
                let _ = stop_rx.recv();
                unsafe {
                    SetThreadExecutionState(ES_CONTINUOUS);
                }
            })
            .map_err(|e| format!("This computer has no way to be kept awake: {e}"))?;
        match ready_rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Ok(())) => Ok(Self { stop: Some(stop_tx), worker: Some(worker), mode }),
            Ok(Err(err)) => {
                let _ = worker.join();
                Err(err)
            }
            Err(_) => {
                drop(stop_tx);
                let _ = worker.join();
                Err("Windows keep-awake thread did not start in time.".into())
            }
        }
    }

    fn is_alive(&mut self) -> bool {
        self.worker.as_ref().is_some_and(|w| !w.is_finished())
    }

    async fn release(mut self) {
        drop(self.stop.take());
        if let Some(worker) = self.worker.take() {
            let _ = tokio::task::spawn_blocking(move || worker.join()).await;
        }
    }
}

#[cfg(target_os = "windows")]
impl Drop for Hold {
    fn drop(&mut self) {
        drop(self.stop.take());
    }
}

/// A reply that waits for an answer counts: the computer has to be there when it comes from a phone.
fn is_working(state: &AppState) -> bool {
    !state.active_runs.read().expect("active_runs lock").is_empty() || !state.running_lanes.read().expect("running_lanes lock").is_empty()
}

pub fn spawn(state: Arc<AppState>) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(TICK);
        let (mut worked_at, mut hold, mut refused) = (None::<Instant>, None::<Hold>, None::<(Instant, KeepAwake)>);
        loop {
            tick.tick().await;
            if is_working(&state) {
                worked_at = Some(Instant::now());
            }
            let since_work = worked_at.map(|at| at.elapsed()).filter(|since| *since < GRACE);
            if since_work.is_none() && hold.is_none() {
                continue;
            }
            let mode = nb_core::load_user_settings().harness.keep_awake;
            let plugged_in = system_on_power();
            let wants = wanted(mode, plugged_in, since_work);
            if let Some(mut held) = hold.take() {
                let is_alive = held.is_alive();
                if wants && held.mode == mode && is_alive {
                    hold = Some(held);
                    continue;
                }
                held.release().await;
                set_status(Status::default());
            }
            if !wants || refused.is_some_and(|(at, with)| with == mode && at.elapsed() < TRY_AGAIN) {
                continue;
            }
            match Hold::start_system(mode).await {
                Ok(held) => {
                    (hold, refused) = (Some(held), None);
                    set_status(Status { awake: true, problem: None });
                }
                Err(problem) => {
                    tracing::warn!("{problem}");
                    refused = Some((Instant::now(), mode));
                    set_status(Status { awake: false, problem: Some(problem) });
                }
            }
        }
    });
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new().route("/api/keep-awake", get(async || Json(STATUS.lock().unwrap_or_else(|e| e.into_inner()).clone())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_work_keeps_it_awake_and_only_as_chosen() {
        let secs = |secs| Some(Duration::from_secs(secs));
        assert!(wanted(KeepAwake::Always, false, secs(0)));
        assert!(wanted(KeepAwake::Always, false, secs(59)), "the next reply may follow");
        assert!(!wanted(KeepAwake::Always, true, secs(60)));
        assert!(!wanted(KeepAwake::Always, true, None));
        assert!(wanted(KeepAwake::OnPower, true, secs(0)) && !wanted(KeepAwake::OnPower, false, secs(0)));
        assert!(!wanted(KeepAwake::Off, true, secs(0)));
    }

    #[test]
    fn knows_whether_the_computer_is_plugged_in() {
        let dir = std::env::temp_dir().join(nb_core::new_id("nb-power"));
        let supply = |name: &str, files: &[(&str, &str)]| {
            std::fs::create_dir_all(dir.join(name)).unwrap();
            files.iter().for_each(|(file, text)| std::fs::write(dir.join(name).join(file), format!("{text}\n")).unwrap());
        };
        assert!(on_power(&dir), "nothing to run out of");
        supply("mouse", &[("type", "Battery"), ("scope", "Device")]);
        assert!(on_power(&dir), "a mouse has a battery, the computer doesn't");
        supply("BAT0", &[("type", "Battery")]);
        supply("AC", &[("type", "Mains"), ("online", "0")]);
        assert!(!on_power(&dir));
        supply("AC", &[("online", "1")]);
        assert!(on_power(&dir));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn it_lets_go_when_told_and_says_when_it_was_refused() {
        let held = Hold::start(KeepAwake::Always, Command::new("cat")).await.unwrap();
        let pid = held.child.id().unwrap().to_string();
        let is_there = || std::process::Command::new("ps").args(["-p", &pid]).stdout(Stdio::null()).status().unwrap().success();
        assert!(is_there(), "it stays until it is told");
        held.release().await;
        assert!(!is_there());

        let mut refuses = Command::new("sh");
        refuses.args(["-c", "echo 'Failed to inhibit: Access denied' >&2; exit 1"]);
        let problem = Hold::start(KeepAwake::Always, refuses).await.err().unwrap();
        assert!(problem.ends_with("Failed to inhibit: Access denied"), "{problem}");
        assert!(Hold::start(KeepAwake::Always, Command::new("/nowhere/caffeinate")).await.is_err());
    }

    /// The real program of this system, wherever it may be used.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_system_program_ends_with_its_input() {
        let mut command = holder(KeepAwake::Always);
        let Ok(mut child) = command.stdin(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true).spawn() else {
            return;
        };
        drop(child.stdin.take());
        tokio::time::timeout(Duration::from_secs(60), child.wait()).await.expect("it ends").unwrap();
    }

    #[cfg(target_os = "windows")]
    #[tokio::test]
    async fn windows_keep_awake_holds_and_releases_cleanly() {
        let mut held = Hold::start_system(KeepAwake::Always).await.unwrap();
        assert!(held.is_alive());
        held.release().await;
    }
}
