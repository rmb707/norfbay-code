//! Files that come from a page or go to one: downloads, a page saved as a PDF, and what someone chose for a page that
//! asked.

use crate::browser::{BrowserController, CdpClient, ConsoleEntry, Desks, message, note};
use crate::browser_desk::opened_by;
use crate::browser_look::PageLook;
use crate::browser_pipe::{Chrome, Message};
use anyhow::{Context, Result};
use base64::Engine as _;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot, watch};

/// How long Chrome holds a new window for NB Code. After that it opens all the same.
pub(crate) const GUARDED_WITHIN: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Download {
    pub name: String,
    pub path: Option<String>,
    pub state: DownloadState,
}

impl Download {
    pub(crate) fn done(path: PathBuf) -> Self {
        Self {
            name: path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
            path: Some(path.display().to_string()),
            state: DownloadState::Done,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DownloadState {
    Running,
    Done,
    Failed,
}

/// Where a hidden browser puts files under a number, until the session they belong to takes them. It has one such place
/// for all sessions, and what was left there goes at the next start.
pub(crate) fn arriving() -> PathBuf {
    nb_core::nb_home_dir().join("browser-sessions").join("arriving")
}

/// The files that the pages of a session saved.
#[derive(Default)]
pub(crate) struct Downloads {
    /// Newest last.
    pub(crate) all: watch::Sender<Vec<Download>>,
    /// Which of them each running one is, by Chrome's number for it. `None` once it ended.
    known: Mutex<HashMap<String, Option<usize>>>,
    /// Where they go. A real window saves where the owner's browser always does.
    folder: Option<PathBuf>,
}

impl Downloads {
    pub(crate) fn to(folder: Option<PathBuf>) -> Arc<Self> {
        Arc::new(Self { folder, ..Self::default() })
    }

    /// More than one connection can hear of the same download, and one of them when it is already over.
    pub(crate) fn begins(&self, about: &Value) {
        let mut known = self.known.lock().expect("downloads lock");
        self.all.send_if_modified(|all| {
            let number = about["guid"].as_str().unwrap_or("");
            if known.contains_key(number) {
                return false;
            }
            known.insert(number.into(), Some(all.len()));
            all.push(Download {
                name: file_name(about["suggestedFilename"].as_str().unwrap_or("")),
                path: None,
                state: DownloadState::Running,
            });
            true
        });
    }

    /// Notes how a download ended, if it did.
    pub(crate) async fn goes_on(&self, about: &Value, console: &tokio::sync::Mutex<VecDeque<ConsoleEntry>>) {
        let done = about["state"] == "completed";
        // Only the browser's own connection says where a file went.
        let at = about["filePath"].as_str().filter(|path| !path.is_empty()).map(PathBuf::from);
        if !(done || about["state"] == "canceled") || (done && at.is_none() && self.folder.is_none()) {
            return;
        }
        let number = about["guid"].as_str().unwrap_or("");
        let Some(which) = self.known.lock().expect("downloads lock").get_mut(number).and_then(Option::take) else { return };
        let mut text = String::new();
        self.all.send_modify(|all| {
            let Some(download) = all.get_mut(which) else { return };
            let path = match (&self.folder, done) {
                (_, false) => Err(anyhow::anyhow!("it was stopped")),
                (Some(folder), true) => take(&at.unwrap_or_else(|| arriving().join(number)), folder, &download.name),
                (None, true) => at.context("Chrome didn't say where it is"),
            };
            text = match &path {
                Ok(path) => format!("Downloaded {} to {}", download.name, path.display()),
                Err(why) => format!("The download of {} did not finish: {why:#}", download.name),
            };
            *download = match path {
                Ok(path) => Download::done(path),
                Err(_) => Download { state: DownloadState::Failed, ..download.clone() },
            };
        });
        note(console, "download", &text).await;
    }
}

/// Tells a browser where downloads go, for as long as the returned connection is open. Chrome forgets what a page's
/// connection says when that closes, and then all other pages save to the owner's folder.
pub(crate) async fn catch_downloads(chrome: &Arc<Chrome>, headed: bool, desks: Desks) -> Result<CdpClient> {
    let line = CdpClient::open(&chrome.whole()).await?;
    tokio::spawn(find_owners(line.events(), line.weak(), desks));
    line.call("Target.setDiscoverTargets", json!({ "discover": true })).await?;
    if headed {
        let pages = json!([{ "type": "page" }]);
        line.call("Target.setAutoAttach", json!({ "autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true, "filter": pages }))
            .await?;
    }
    let how = if headed {
        json!({ "behavior": "default", "eventsEnabled": true })
    } else {
        json!({ "behavior": "allowAndName", "downloadPath": arriving(), "eventsEnabled": true })
    };
    line.call("Browser.setDownloadBehavior", how).await?;
    Ok(line)
}

/// A page tells about its own downloads. One in a new tab closes that tab again before anyone connects to it, so this
/// one tells the page that opened it.
async fn find_owners(mut events: mpsc::UnboundedReceiver<Value>, line: mpsc::WeakUnboundedSender<Message>, desks: Desks) {
    let mut openers: HashMap<String, String> = HashMap::new();
    while let Some(event) = events.recv().await {
        let about = &event["params"];
        let pages = || desks.lock().expect("desks lock").values().map(|desk| desk.page.borrow().cdp.clone()).collect::<Vec<_>>();
        match event["method"].as_str().unwrap_or("") {
            "Target.targetCreated" => {
                if let (Some(page), Some(opener)) = (about["targetInfo"]["targetId"].as_str(), about["targetInfo"]["openerId"].as_str()) {
                    openers.insert(page.into(), opener.into());
                }
            }
            "Target.attachedToTarget" => {
                let Some(line) = line.upgrade() else { return };
                watch_over(about, line, &desks);
            }
            "Browser.downloadWillBegin" => {
                let pages = pages();
                let mut from = about["frameId"].as_str();
                while let Some(page) = from {
                    if let Some(cdp) = pages.iter().find(|cdp| cdp.target() == page) {
                        cdp.downloads.begins(about);
                        break;
                    }
                    from = openers.get(page).map(String::as_str);
                }
            }
            "Browser.downloadProgress" => {
                for cdp in pages() {
                    cdp.downloads.goes_on(about, &cdp.console).await;
                }
            }
            _ => {}
        }
    }
}

/// Chrome holds a new page until it is watched, because its owner can type a password in a window before anyone looks, and a
/// script can send something from it. One that no page of a session opened goes on at once.
fn watch_over(attached: &Value, line: mpsc::UnboundedSender<Message>, desks: &Desks) {
    let text = |value: &Value| value.as_str().unwrap_or("").to_string();
    let (session, page, opener) =
        (text(&attached["sessionId"]), text(&attached["targetInfo"]["targetId"]), text(&attached["targetInfo"]["openerId"]));
    let desk = opened_by(desks, &opener);
    tokio::spawn(async move {
        if let Some(desk) = desk {
            let watched = desk.page.borrow().cdp.gate.clone();
            let guards = async {
                watched.until_watched(&page).await;
                if desk.asker.windowless {
                    return;
                }
                let (guarded, is_guarded) = oneshot::channel();
                let id = page.clone();
                // The page itself answers only when it goes on.
                tokio::spawn(async move { desk.connection_to(&id, true, &PageLook::new((0, 0), false, false), Some(guarded)).await });
                let _ = is_guarded.await;
            };
            let _ = tokio::time::timeout(GUARDED_WITHIN, guards).await;
        }
        let _ = line.send(message(Some(&session), "Runtime.runIfWaitingForDebugger", json!({})));
        let _ = line.send(message(None, "Target.detachFromTarget", json!({ "sessionId": session })));
    });
}

/// A name for a file that a website suggested one for. Some characters turn a name around, so that "fdp.exe" looks like
/// "exe.pdf", and a message puts names between backticks.
fn file_name(suggested: &str) -> String {
    let turns = |c: char| matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    let name: String =
        suggested.chars().filter(|c| !c.is_control() && !turns(*c)).map(|c| if "/\\:`".contains(c) { '_' } else { c }).collect();
    let name = name.trim_start_matches(['.', ' ']).trim_end();
    let (stem, ending) = name
        .rsplit_once('.')
        .map_or((name, String::new()), |(stem, ending)| (stem, format!(".{}", ending.chars().take(20).collect::<String>())));
    let stem = stem.chars().take(60).collect::<String>();
    if stem.is_empty() { format!("Download{ending}") } else { format!("{stem}{ending}") }
}

/// Moves a file that arrived into a folder, under its name.
fn take(from: &Path, folder: &Path, name: &str) -> Result<PathBuf> {
    let (stem, ending) = name.rsplit_once('.').map_or((name, String::new()), |(stem, ending)| (stem, format!(".{ending}")));
    let path = free_place(folder, stem, &ending)?;
    std::fs::rename(from, &path).with_context(|| format!("{} could not be written", path.display()))?;
    Ok(path)
}

/// A path in a folder that nothing has yet.
fn free_place(folder: &Path, stem: &str, ending: &str) -> Result<PathBuf> {
    std::fs::create_dir_all(folder).with_context(|| format!("{} can't be made", folder.display()))?;
    Ok((1..)
        .map(|n| folder.join(if n == 1 { format!("{stem}{ending}") } else { format!("{stem} {n}{ending}") }))
        .find(|path| path.symlink_metadata().is_err())
        .expect("a free name"))
}

impl BrowserController {
    /// Where to put a file for the pages of this session. Its name stays as it is, because the page shows it.
    pub fn place_for(&self, session_id: &str, name: &str) -> Result<PathBuf> {
        let name = Path::new(name).file_name().context("The file has no name")?;
        let folder = self.desk(session_id)?.given.join(nb_core::new_id("up"));
        std::fs::create_dir_all(&folder).with_context(|| format!("{} can't be made", folder.display()))?;
        Ok(folder.join(name))
    }
}

pub(crate) async fn pdf(cdp: &CdpClient) -> Result<Vec<u8>> {
    // Background colours belong to a page. Browsers leave them out to save ink.
    let printed = cdp.call("Page.printToPDF", json!({ "printBackground": true, "preferCSSPageSize": true })).await?;
    Ok(base64::engine::general_purpose::STANDARD.decode(printed["data"].as_str().context("Chrome returned no PDF")?)?)
}

/// Writes a file under a name made from the page's title, and never over another one.
pub(crate) fn keep(folder: &Path, title: &str, ending: &str, content: &[u8]) -> Result<PathBuf> {
    let name: String = title.chars().map(|c| if c.is_alphanumeric() || " -_".contains(c) { c } else { ' ' }).collect();
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(60).collect::<String>();
    let name = if name.trim().is_empty() { "Page".to_string() } else { name.trim().to_string() };
    let path = free_place(folder, &name, &format!(".{ending}"))?;
    std::fs::write(&path, content).with_context(|| format!("{} could not be written", path.display()))?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_makes_a_safe_name_and_nothing_is_written_over() {
        let folder = std::env::temp_dir().join(format!("nb-save-{}", std::process::id()));
        let save = |title: &str| keep(&folder, title, "pdf", b"x").unwrap().file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(save("Lumen – Prices: 12 €/month"), "Lumen Prices 12 month.pdf");
        assert_eq!(save("../../etc/passwd"), "etc passwd.pdf");
        assert_eq!(save("  "), "Page.pdf");
        assert_eq!(save(""), "Page 2.pdf");
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_website_can_not_choose_where_a_download_goes_or_what_it_seems_to_be() {
        assert_eq!(file_name("report.v2.csv"), "report.v2.csv");
        assert_eq!(file_name("../../.ssh/authorized_keys"), "_.._.ssh_authorized_keys");
        assert_eq!(file_name(".bashrc"), "bashrc");
        assert_eq!(file_name("invoice\u{202e}fdp.exe\n"), "invoicefdp.exe");
        assert_eq!(file_name("a` and more.csv"), "a_ and more.csv");
        assert_eq!(file_name(""), "Download");
        assert!(file_name(&format!("{}.pdf", "a".repeat(500))).len() < 80);
    }

    #[tokio::test]
    async fn a_download_goes_to_its_session_once_and_can_not_run_for_ever() {
        let root = std::env::temp_dir().join(format!("nb-downloads-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let (mine, other) = (Downloads::to(Some(root.join("mine"))), Downloads::to(Some(root.join("other"))));
        let console = tokio::sync::Mutex::default();
        let begin = |number: &str| json!({ "guid": number, "suggestedFilename": "prices.csv" });
        for number in ["g1", "g2"] {
            mine.begins(&begin(number));
            mine.begins(&begin(number));
            std::fs::write(root.join(number), number).unwrap();
        }
        assert_eq!(mine.all.borrow().len(), 2, "two connections hear of each");
        for number in ["g1", "g2"] {
            let end = json!({ "guid": number, "state": "completed", "filePath": root.join(number) });
            for session in [&other, &mine, &mine] {
                session.goes_on(&end, &console).await;
            }
        }
        mine.begins(&begin("g1")); // One of them is late.
        let names: Vec<String> = mine.all.borrow().iter().map(|download| download.name.clone()).collect();
        assert_eq!(names, ["prices.csv", "prices 2.csv"]);
        assert_eq!(std::fs::read_to_string(root.join("mine/prices 2.csv")).unwrap(), "g2");
        assert!(other.all.borrow().is_empty() && !root.join("other").exists());
        mine.begins(&begin("g3"));
        mine.goes_on(&json!({ "guid": "g3", "state": "canceled" }), &console).await;
        assert_eq!(mine.all.borrow()[2].state, DownloadState::Failed);
        std::fs::remove_dir_all(root).unwrap();
    }
}
