//! Tells the home network where a phone opens NB Code, so that the app finds this computer without a code.
//!
//! What is told is the address of `tailscale serve` and nothing else, for as long as there is one. It lets nobody in: only
//! devices of the owner's tailnet reach it, and `access` asks Tailscale about each of them. The app checks it as well.

use crate::phone;
use anyhow::Result;
use std::sync::LazyLock;
use std::time::Duration;
use tokio::sync::Notify;

/// The app looks for this name too: `apps/ios/NBCode/Nearby.swift` and `Info.plist`.
#[cfg(any(target_os = "linux", target_os = "macos", test))]
const KIND: &str = "_nbcode._tcp";
/// Somebody can turn the address on or off in a terminal as well.
const LOOK_EVERY: Duration = Duration::from_secs(60);

static CHANGED: LazyLock<Notify> = LazyLock::new(Notify::new);

/// The address was just made or closed.
pub fn changed() {
    CHANGED.notify_one();
}

/// Starts telling. Only the NB Code that a person uses does, not one that tests or tries something.
pub fn spawn() {
    let is_live = std::env::var("NB_CODE_ROLE").map_or(true, |role| role == "live");
    let is_off =
        std::env::var("NB_CODE_NEARBY").is_ok_and(|it| ["off", "0", "false", "no"].contains(&it.trim().to_ascii_lowercase().as_str()));
    if !is_live || is_off || cfg!(not(any(target_os = "linux", target_os = "macos"))) {
        return;
    }
    tokio::spawn(async {
        let mut told: Option<(phone::Shared, Announcement)> = None;
        loop {
            let now = phone::shared().await;
            let goes_on = match &mut told {
                Some((what, saying)) => now.as_ref() == Some(what) && saying.is_there().await,
                None => false,
            };
            if !goes_on {
                // The one before is told to end first, because both have the same name.
                drop(told.take());
                told = now.and_then(|what| match Announcement::new(&what) {
                    Ok(saying) => Some((what, saying)),
                    Err(e) => {
                        tracing::warn!("phones at home can't find this computer by themselves: {e:#}");
                        None
                    }
                });
            }
            let _ = tokio::time::timeout(LOOK_EVERY, CHANGED.notified()).await;
        }
    });
}

/// It ends when this is dropped.
#[cfg(target_os = "linux")]
struct Announcement(mdns_sd::ServiceDaemon);

#[cfg(target_os = "linux")]
impl Announcement {
    fn new(what: &phone::Shared) -> Result<Self> {
        let this = Self(mdns_sd::ServiceDaemon::new()?);
        // The network at home and not the tailnet, where nobody passes it on, nor the networks of containers.
        this.0.disable_interface(vec![mdns_sd::IfKind::Name("tailscale0".into()), mdns_sd::IfKind::Name("docker0".into())])?;
        this.0.register(service(what)?)?;
        Ok(this)
    }

    async fn is_there(&mut self) -> bool {
        // One that ended still answers, and says so.
        let Ok(answer) = self.0.status() else { return false };
        let said = tokio::time::timeout(Duration::from_secs(5), answer.recv_async()).await;
        matches!(said, Ok(Ok(mdns_sd::DaemonStatus::Running(_))))
    }
}

#[cfg(target_os = "linux")]
impl Drop for Announcement {
    fn drop(&mut self) {
        let _ = self.0.shutdown();
    }
}

#[cfg(target_os = "linux")]
fn service(what: &phone::Shared) -> Result<mdns_sd::ServiceInfo> {
    // Not the computer's own name, which its system tells already.
    let host = format!("nb-code-{}.local.", what.computer.to_lowercase().replace(|c: char| !c.is_ascii_alphanumeric(), "-"));
    let port = what.address.rsplit_once(':').and_then(|(_, port)| port.parse().ok()).unwrap_or(443);
    let about = [("url", what.address.as_str())];
    Ok(mdns_sd::ServiceInfo::new(&format!("{KIND}.local."), &what.computer, &host, "", port, &about[..])?.enable_addr_auto())
}

/// Starts a program that ends with this one, however that ends. A shell holds the other end of a pipe and sees it close.
#[cfg(any(target_os = "macos", all(test, unix)))]
fn as_long_as_we_run(command: &[&str]) -> std::io::Result<tokio::process::Child> {
    use std::process::Stdio;
    tokio::process::Command::new("/bin/sh")
        .args(["-c", r#"exec 3<&0; "$@" 3<&- & it=$!; (read _ <&3; kill $it) & watcher=$!; wait $it; kill $watcher"#, "sh"])
        .args(command)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
}

/// macOS answers for its programs itself. Its own `dns-sd` tells it for as long as that runs.
#[cfg(target_os = "macos")]
struct Announcement(tokio::process::Child);

#[cfg(target_os = "macos")]
impl Announcement {
    fn new(what: &phone::Shared) -> Result<Self> {
        let port = what.address.rsplit_once(':').and_then(|(_, port)| port.parse::<u16>().ok()).unwrap_or(443);
        let (port, about) = (port.to_string(), format!("url={}", what.address));
        Ok(Self(as_long_as_we_run(&["/usr/bin/dns-sd", "-R", &what.computer, KIND, "local", &port, &about])?))
    }

    async fn is_there(&mut self) -> bool {
        matches!(self.0.try_wait(), Ok(None))
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
struct Announcement;

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
impl Announcement {
    fn new(_: &phone::Shared) -> Result<Self> {
        anyhow::bail!("not on this system")
    }

    async fn is_there(&mut self) -> bool {
        false
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_announcement_that_ended_is_noticed() {
        let mut saying = Announcement(mdns_sd::ServiceDaemon::new().unwrap());
        assert!(saying.is_there().await);
        saying.0.shutdown().unwrap().recv_async().await.unwrap();
        assert!(!saying.is_there().await);
    }

    #[tokio::test]
    async fn what_was_started_ends_when_its_pipe_closes() {
        let note = std::env::temp_dir().join(nb_core::new_id("nearby-test"));
        let mut shell = as_long_as_we_run(&["/bin/sh", "-c", "echo $$ > \"$0\"; exec sleep 300", &note.to_string_lossy()]).unwrap();
        let wait = |until: &dyn Fn() -> bool| {
            let end = std::time::Instant::now() + Duration::from_secs(10);
            while !until() && std::time::Instant::now() < end {
                std::thread::sleep(Duration::from_millis(50));
            }
            until()
        };
        let pid = || std::fs::read_to_string(&note).ok().and_then(|text| text.trim().parse::<u32>().ok());
        assert!(wait(&|| pid().is_some()));
        let started = format!("/proc/{}", pid().unwrap());
        assert!(std::path::Path::new(&started).exists());
        // As when this program is gone: nobody kills the shell, only the pipe closes.
        drop(shell.stdin.take());
        assert!(wait(&|| std::fs::read_to_string(format!("{started}/stat")).map_or(true, |stat| stat.contains(") Z "))));
        std::fs::remove_file(note).unwrap();
    }

    #[test]
    fn only_the_name_and_the_address_are_told() {
        let what = phone::Shared { address: "https://studio.tail1234.ts.net:7337".into(), computer: "Studio PC".into() };
        let told = service(&what).unwrap();
        assert_eq!(told.get_fullname(), "Studio PC._nbcode._tcp.local.");
        assert_eq!((told.get_hostname(), told.get_port()), ("nb-code-studio-pc.local.", 7337));
        let about: Vec<_> = told.get_properties().iter().map(|one| one.to_string()).collect();
        assert_eq!(about, ["url=https://studio.tail1234.ts.net:7337"]);
    }
}
