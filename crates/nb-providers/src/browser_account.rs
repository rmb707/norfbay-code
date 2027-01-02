//! Keeps an account signed in. All its pages are in one Chrome, which keeps there what sites store. A second one on a
//! copy would go on with tokens that a site has replaced meanwhile. The site takes those for stolen and signs out both.

use crate::browser::{AGENT_BROWSER_MARK, CdpClient};
use crate::browser_engine::Engine;
use crate::browser_pipe::Chrome;
use crate::browser_storage::{IN, PartitionedSite, Site, Stored, frame_of, stored_in, to_move, to_move_partitioned};
use anyhow::{Result, bail};
use chrono::Utc;
use nb_core::{browser_profile_meta_dir, new_id};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, SystemTime};
use tokio::sync::Mutex;

const SAVES_EVERY: Duration = Duration::from_secs(5);

/// The cookies of an account in a file of NB Code. Chrome forgets those of the last half minute when it crashes.
pub(crate) struct Cookies {
    pub(crate) chrome: CdpClient,
    file: PathBuf,
    saved: Mutex<LastSave>,
}

#[derive(Default)]
struct LastSave {
    number: u64,
    cookies: Option<Vec<Value>>,
}

/// A cookie with the number of NB Code's last save, for an address that no site can have. NB Browser gets it after each save
/// and keeps it with the others, so after a crash it shows which of the two is newer.
const SAVE_NUMBER: &str = "nb_saved";
const NO_SITE: &str = "nb-code.invalid";

fn save_number(number: u64) -> Value {
    let end = Utc::now().timestamp() + 365 * 24 * 60 * 60;
    json!({ "name": SAVE_NUMBER, "value": number.to_string(), "domain": NO_SITE, "path": "/", "session": false, "expires": end })
}

fn is_save_number(cookie: &Value) -> bool {
    cookie["name"] == SAVE_NUMBER && cookie["domain"] == NO_SITE
}

fn number_in(cookies: &[Value]) -> Option<u64> {
    cookies.iter().find(|cookie| is_save_number(cookie))?["value"].as_str()?.parse().ok()
}

impl Cookies {
    /// Saves them for as long as this Chrome runs. It gets those first that were `saved` and that it lacks.
    pub(crate) async fn keep(chrome: &Arc<Chrome>, profile_dir: &Path, saved: Saved) -> Result<Arc<Self>> {
        let file = cookies_file(profile_dir);
        if saved.moves {
            keep_before_move(&file, &saved.cookies);
        }
        let chrome = CdpClient::open(&chrome.whole()).await?;
        let has = cookies_of(&chrome).await?;
        let number = number_in(&has).max(number_in(&saved.cookies));
        // It crashed, and its last save failed or was still to come.
        let is_behind = saved.engine == Engine::NbBrowser && number_in(&has) < number;
        if saved.is_whole || is_behind {
            // It can still have those from before the account was in the other one, or from just before it closed, also of
            // sites where the person signed out.
            chrome.call("Storage.clearCookies", json!({})).await?;
        }
        let is_older = saved.is_older && !is_behind;
        let lacks = saved.lacking(&has, is_older);
        let set: Vec<Value> = lacks.iter().filter_map(|cookie| to_set(cookie)).collect();
        if chrome.call("Storage.setCookies", json!({ "cookies": set })).await.is_err() {
            // It takes none of them when it doesn't like one.
            for cookie in set {
                let _ = chrome.call("Storage.setCookies", json!({ "cookies": [cookie] })).await;
            }
        }
        if saved.engine == Engine::NbBrowser || saved.moves {
            // What it doesn't have now would be gone for good with the next save.
            let has = cookies_of(&chrome).await?;
            let is_over = |cookie: &Value| cookie["expires"].as_f64().is_some_and(|end| 0.0 < end && end <= Utc::now().timestamp() as f64);
            let is_mark = |cookie: &Value| is_save_number(cookie) || cookie["name"] == AGENT_BROWSER_MARK;
            let lost =
                lacks.iter().filter(|cookie| !is_mark(cookie) && !is_over(cookie) && !has.iter().any(|own| is_same(own, cookie))).count();
            if lost > 0 {
                bail!("it does not take {lost} of the cookies of this account");
            }
        }
        let cookies = Arc::new(Self { chrome, file, saved: Mutex::new(LastSave { number: number.unwrap_or(0), cookies: None }) });
        let kept = Arc::downgrade(&cookies);
        tokio::spawn(async move {
            while let Some(cookies) = kept.upgrade().filter(|cookies| !cookies.chrome.closed.load(Ordering::SeqCst)) {
                cookies.save().await;
                drop(cookies);
                tokio::time::sleep(SAVES_EVERY).await;
            }
        });
        Ok(cookies)
    }

    #[cfg(test)]
    pub(crate) fn test(chrome: CdpClient) -> Arc<Self> {
        Arc::new(Self { chrome, file: PathBuf::new(), saved: Mutex::default() })
    }

    /// Gives back whether the file has them all now.
    pub(crate) async fn save(&self) -> bool {
        let mut saved = self.saved.lock().await;
        let Ok(mut cookies) = cookies_of(&self.chrome).await else { return false };
        cookies.retain(|cookie| cookie["name"] != AGENT_BROWSER_MARK && !is_save_number(cookie));
        if saved.cookies.as_ref() != Some(&cookies) {
            saved.number += 1;
            let number = save_number(saved.number);
            write_private(&self.file, &json!(cookies.iter().chain([&number]).collect::<Vec<_>>()).to_string());
            if self.chrome.place.chrome.engine == Engine::NbBrowser {
                let _ = self.chrome.call("Storage.setCookies", json!({ "cookies": [to_set(&number)] })).await;
            }
            saved.cookies = Some(cookies);
        }
        true
    }
}

async fn cookies_of(browser: &CdpClient) -> Result<Vec<Value>> {
    let mut found = browser.call("Storage.getCookies", json!({})).await?;
    match found["cookies"].take() {
        Value::Array(cookies) => Ok(cookies),
        _ => bail!("it doesn't tell its cookies"),
    }
}

/// The program that had the account last.
struct Last {
    engine: Engine,
    /// Whether NB Code closed it itself and had saved its cookies. Kept only for NB Browser.
    is_closed: bool,
    /// When it closed in order. Until then NB Code can lack what sites stored there.
    left: Option<SystemTime>,
    /// The sites whose data did not come along when the account moved to it. Only the other browser has it.
    left_behind: Vec<String>,
}

const CLOSED: &str = ", closed";

fn last_in(profile_dir: &Path) -> Last {
    let file = last_file(profile_dir);
    let said = std::fs::read_to_string(&file).unwrap_or_default();
    let mut lines = said.lines();
    let name = lines.next().unwrap_or_default();
    let is_closed = name.ends_with(CLOSED);
    let engine = if name.trim_end_matches(CLOSED) == Engine::NbBrowser.name() { Engine::NbBrowser } else { Engine::Chrome };
    Last { engine, is_closed, left: written(&file), left_behind: lines.map(String::from).collect() }
}

/// To be called when a program opened on an account, and when it `closed` after its cookies were saved.
pub(crate) fn note_last(profile_dir: &Path, engine: Engine, closed: bool) {
    let last = last_in(profile_dir);
    if closed || engine == Engine::NbBrowser || last.engine != engine {
        write_last(profile_dir, engine, closed, &last.left_behind);
    }
}

/// Stands for all sites, when NB Code can't even read which there are.
pub(crate) const ALL_SITES: &str = "*";

/// To be called when a program opened on an account that was in the other one, with all but the data of these sites. It is one
/// file, so a crash can't leave the move noted without them.
pub(crate) fn note_move(profile_dir: &Path, engine: Engine, left_behind: &[String]) {
    write_last(profile_dir, engine, false, left_behind);
}

fn write_last(profile_dir: &Path, engine: Engine, closed: bool, left_behind: &[String]) {
    let how = if closed && engine == Engine::NbBrowser { CLOSED } else { "" };
    let sites: String = left_behind.iter().map(|site| format!("\n{site}")).collect();
    write_private(&last_file(profile_dir), &format!("{}{how}{sites}", engine.name()));
}

fn last_file(profile_dir: &Path) -> PathBuf {
    browser_profile_meta_dir(profile_dir).join("last-browser")
}

fn cookies_file(profile_dir: &Path) -> PathBuf {
    browser_profile_meta_dir(profile_dir).join("cookies.json")
}

/// Keeps a private copy of the cookies that an account had just before moving to the other browser, so a site that clears
/// them right after the move can't wipe the last good jar within five seconds.
fn keep_before_move(file: &Path, saved: &[Value]) {
    if !saved.iter().any(|cookie| !is_save_number(cookie) && cookie["name"] != AGENT_BROWSER_MARK) {
        return;
    }
    if let Some(parent) = file.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let backup = file.with_file_name("cookies.before-move.json");
    let content = std::fs::read_to_string(file).unwrap_or_else(|_| json!(saved).to_string());
    write_private(&backup, &content);
}

pub(crate) struct Saved {
    cookies: Vec<Value>,
    /// The browser may have newer ones of its own. NB Browser itself shows whether it has.
    is_older: bool,
    /// These count alone, whatever this browser has: the account was in the other one last, or NB Code closed this one itself.
    is_whole: bool,
    /// The account was in the other browser last.
    pub(crate) moves: bool,
    /// The frames whose data stays in the other browser unless moved.
    pub(crate) in_frames: Vec<String>,
    /// Partitioned third-party iframe `localStorage` changes to apply to the destination browser.
    pub(crate) partitioned_local: Vec<PartitionedSite>,
    /// Frames whose partitioned data cannot move (e.g. partitioned IndexedDB or non-plain keys).
    pub(crate) frame_stays: HashSet<String>,
    engine: Engine,
}

/// When Chrome last wrote the cookies that it keeps itself.
fn last_written(profile_dir: &Path) -> Option<SystemTime> {
    let folder = profile_dir.join("Default");
    let files = [folder.join("Network"), folder].into_iter().flat_map(std::fs::read_dir).flatten().flatten();
    files.filter(|file| file.file_name().to_string_lossy().starts_with("Cookies")).filter_map(|file| written(&file.path())).max()
}

fn written(file: &Path) -> Option<SystemTime> {
    file.metadata().and_then(|about| about.modified()).ok()
}

/// Chrome wrote cookies that NB Code doesn't have.
#[derive(Debug)]
pub(crate) struct OnlyInChrome;

impl std::fmt::Display for OnlyInChrome {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "the sign-ins of this account are still in Chrome and move when its pages there are closed")
    }
}

impl std::error::Error for OnlyInChrome {}

impl Saved {
    /// To be read before this program starts on the account. With it comes what sites stored in the other browser and this one
    /// lacks, or why that can't be read.
    pub(crate) fn read(profile_dir: &Path, engine: Engine) -> Result<(Self, Result<Stored>)> {
        let file = cookies_file(profile_dir);
        let cookies: Option<Vec<Value>> = std::fs::read(&file).ok().and_then(|text| serde_json::from_slice(&text).ok());
        let last = last_in(profile_dir);
        let its_own = if last.engine == Engine::Chrome { last_written(profile_dir) } else { None };
        let moves = last.engine != engine;
        if moves && its_own > last.left {
            return Err(OnlyInChrome.into());
        }
        let is_whole = moves || last.is_closed && cookies.is_some();
        let is_older = !is_whole && (engine == Engine::NbBrowser || its_own > written(&file));
        let mut in_frames: Vec<String> = last.left_behind.iter().filter(|left| !moves && left.contains(IN)).cloned().collect();
        let mut partitioned_local = Vec::new();
        let mut frame_stays = HashSet::new();
        let mut differs = || {
            let Some(there) = stored_in(last.engine, profile_dir)? else { return Ok(Stored::new()) };
            let own_kept = stored_in(engine, profile_dir)?.unwrap_or_default();
            in_frames = there.in_frames;
            frame_stays = there.frame_stays;
            let (mut stored, mut own) = (there.sites, own_kept.sites);
            let stays_here = |site: &&Site| last.left_behind.iter().any(|left| *left == site.address || left == ALL_SITES);
            let only_here: HashSet<String> = own.iter().filter(stays_here).map(|site| site.address.clone()).collect();
            for sites in [&mut stored, &mut own] {
                sites.retain(|site| !only_here.contains(&site.address));
            }
            let mut stored_part = there.partitioned_local;
            let mut own_part = own_kept.partitioned_local;
            // When leaving Chrome, keep a frame's localStorage with its Chrome IndexedDB/non-plain data instead of splitting them.
            if last.engine == Engine::Chrome {
                for parts in [&mut stored_part, &mut own_part] {
                    parts.retain(|part| frame_of(&part.storage_key).is_none_or(|label| !frame_stays.contains(&label)));
                }
            }
            let frame_stays_here = |part: &PartitionedSite| {
                let label = frame_of(&part.storage_key);
                last.left_behind.iter().any(|left| left == ALL_SITES || label.as_deref() == Some(left.as_str()))
            };
            for parts in [&mut stored_part, &mut own_part] {
                parts.retain(|part| !frame_stays_here(part));
            }
            partitioned_local = to_move_partitioned(stored_part, &own_part);
            Ok(to_move(stored, &own))
        };
        let stored = if moves { differs() } else { Ok(Stored::new()) };
        Ok((
            Self { cookies: cookies.unwrap_or_default(), is_older, is_whole, moves, in_frames, partitioned_local, frame_stays, engine },
            stored,
        ))
    }

    fn lacking(&self, has: &[Value], is_older: bool) -> Vec<&Value> {
        // One that is missing in a newer list was deleted. Only up to version 0.12, Chrome forgot those without an end.
        let is_lacking = |cookie: &&Value| !is_older || cookie["session"] == true && !has.iter().any(|own| is_same(own, cookie));
        self.cookies.iter().filter(is_lacking).collect()
    }
}

fn is_same(a: &Value, b: &Value) -> bool {
    ["name", "domain", "path", "partitionKey"].iter().all(|key| a[key] == b[key])
}

/// Together with `--restore-last-session` this lets Chrome keep cookies without an end when it quits, and on Linux also
/// when its last window closes, while agents go on in pages that nobody sees. It would open its old tabs again as well,
/// so it has to forget those. To be called before it starts on this folder.
pub(crate) fn keep_short_cookies(profile_dir: &Path) {
    let folder = profile_dir.join("Default");
    // Depending on the Chrome version a profile can have either or both tab journals.
    // Restoring those as well as NB Code's bookmarks would open windows twice.
    for name in ["Sessions", "Sessions_Encrypted"] {
        let _ = std::fs::remove_dir_all(folder.join(name));
    }
    if cfg!(target_os = "linux") {
        let file = folder.join("Preferences");
        let settings = std::fs::read(&file).ok().and_then(|text| serde_json::from_slice(&text).ok());
        let mut settings: serde_json::Map<String, Value> = settings.unwrap_or_default();
        if settings.get("session").is_none_or(|session| session["restore_on_startup"] != 1)
            && let Some(session) = settings.entry("session").or_insert_with(|| json!({})).as_object_mut()
        {
            session.insert("restore_on_startup".into(), json!(1));
            let _ = std::fs::create_dir_all(&folder);
            write_private(&file, &json!(settings).to_string());
        }
    }
}

/// A cookie that Chrome gave, in the form in which it takes one.
fn to_set(cookie: &Value) -> Option<Value> {
    let text = |key: &str| cookie[key].as_str().filter(|text| !text.is_empty());
    let (domain, path) = (text("domain")?, text("path").unwrap_or("/"));
    let mut set = json!({ "name": cookie["name"].as_str()?, "value": cookie["value"].as_str()?, "path": path });
    for key in ["secure", "httpOnly", "sameSite", "priority", "sourceScheme", "sourcePort", "partitionKey"] {
        if !cookie[key].is_null() {
            set[key] = cookie[key].clone();
        }
    }
    // Without a dot it belongs to this host alone. As a domain, Chrome would send it to all below, beside a new one that
    // the site sets under the same name.
    if domain.starts_with('.') {
        set["domain"] = json!(domain);
    } else {
        let scheme = if cookie["secure"] == true { "https" } else { "http" };
        set["url"] = json!(format!("{scheme}://{domain}{path}"));
    }
    if cookie["session"] != true && cookie["expires"].as_f64().is_some_and(|end| end > 0.0) {
        set["expires"] = cookie["expires"].clone();
    }
    Some(set)
}

/// Up to version 0.12 the pages of agents had a Chrome of their own each, and NB Code kept what a site had stored in its
/// page. This gives the script that puts it back before the site's own run, once.
pub(crate) fn take_left_storage(profile_dir: &Path, url: &str) -> Option<String> {
    let file = browser_profile_meta_dir(profile_dir).join("storage.json");
    let mut left: HashMap<String, Value> = serde_json::from_slice(&std::fs::read(&file).ok()?).ok()?;
    let origin = reqwest::Url::parse(url).ok()?.origin().ascii_serialization();
    let entries = left.remove(&origin)?;
    write_private(&file, &json!(left).to_string());
    Some(format!(
        "if (self === top && origin === {}) for (const [key, value] of Object.entries({entries})) localStorage.setItem(key, value);",
        json!(origin)
    ))
}

/// Replaces a file that only the owner may read.
fn write_private(file: &Path, content: &str) {
    use std::io::Write;
    let half = file.with_extension(new_id("tmp"));
    let mut how = std::fs::OpenOptions::new();
    how.create_new(true).write(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut how, 0o600);
    let written = how.open(&half).and_then(|mut to| to.write_all(content.as_bytes())).and_then(|()| std::fs::rename(&half, file));
    if let Err(problem) = written {
        tracing::warn!("{} could not be written: {problem}", file.display());
        let _ = std::fs::remove_file(&half);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser_pipe::test_chrome;
    use crate::browser_storage::tests::keep_in_nb_browser;

    #[test]
    fn forgets_both_tab_journals_but_keeps_the_session_store() {
        let profile = std::env::temp_dir().join(new_id("journals"));
        let folder = profile.join("Default");
        for name in ["Sessions", "Sessions_Encrypted", "Session Storage", "Network"] {
            std::fs::create_dir_all(folder.join(name)).unwrap();
            std::fs::write(folder.join(name).join("kept"), b"sample").unwrap();
        }
        keep_short_cookies(&profile);
        for name in ["Sessions", "Sessions_Encrypted"] {
            assert!(!folder.join(name).exists());
        }
        for name in ["Session Storage", "Network"] {
            assert_eq!(std::fs::read(folder.join(name).join("kept")).unwrap(), b"sample");
        }
        std::fs::remove_dir_all(profile).unwrap();
    }

    #[test]
    fn a_cookie_comes_back_as_it_was() {
        let set = |cookie: Value| to_set(&cookie).unwrap();
        let partition = json!({ "topLevelSite": "https://shop.example", "hasCrossSiteAncestor": true });
        let own = set(json!({
            "name": "__Host-id", "value": "1", "domain": "a.example", "path": "/", "expires": 1999999999.5, "size": 10, "httpOnly": true,
            "secure": true, "session": false, "sameSite": "None", "priority": "High", "sourceScheme": "Secure", "sourcePort": 443, "partitionKey": partition,
        }));
        assert_eq!((&own["url"], own.get("domain")), (&json!("https://a.example/"), None), "only its own host gets it");
        assert_eq!((&own["partitionKey"], &own["expires"], &own["sameSite"]), (&partition, &json!(1999999999.5), &json!("None")));
        assert!(own.get("size").is_none() && own.get("session").is_none(), "Chrome takes only what it knows");
        let shared = set(
            json!({ "name": "id", "value": "", "domain": ".a.example", "path": "/x", "expires": -1, "secure": false, "session": true }),
        );
        assert_eq!((&shared["domain"], shared.get("url"), shared.get("expires")), (&json!(".a.example"), None, None));
        assert_eq!(set(json!({ "name": "id", "value": "1", "domain": "localhost", "path": "/x" }))["url"], "http://localhost/x");
        assert!(to_set(&json!({ "name": "id", "value": "1" })).is_none());
    }

    #[test]
    fn whoever_wrote_last_knows_the_cookies() {
        let folder = std::env::temp_dir().join(new_id("cookies"));
        let profile = folder.join("chromium");
        std::fs::create_dir_all(profile.join("Default/Network")).unwrap();
        assert!(Saved::read(&profile, Engine::Chrome).unwrap().0.cookies.is_empty(), "nothing is saved yet");
        let cookie =
            |name: &str, session: bool| json!({ "name": name, "value": "1", "domain": "a.example", "path": "/", "session": session });
        write_private(&cookies_file(&profile), &json!([cookie("short", true), cookie("long", false)]).to_string());
        let names = |has: &[Value]| {
            let (saved, _) = Saved::read(&profile, Engine::Chrome).unwrap();
            saved.lacking(has, saved.is_older).iter().map(|cookie| cookie["name"].as_str().unwrap().to_string()).collect::<Vec<_>>()
        };
        assert_eq!(names(&[]), ["short", "long"], "Chrome has none");
        let its_own = std::fs::File::create(profile.join("Default/Network/Cookies-wal")).unwrap();
        its_own.set_modified(SystemTime::now() + Duration::from_secs(60)).unwrap();
        assert_eq!(names(&[cookie("other", true)]), ["short"], "Chrome wrote later, but an older version forgot those without an end");
        assert!(names(&[cookie("short", true)]).is_empty(), "its own is newer");
        its_own.set_modified(SystemTime::now() - Duration::from_secs(60)).unwrap();
        assert_eq!(names(&[cookie("short", true)]), ["short", "long"], "Chrome crashed before it wrote");
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[tokio::test]
    async fn nb_browser_gets_no_account_whose_cookies_it_loses() {
        let end = Utc::now().timestamp() + 60;
        let cookie = |name: &str, end: i64| json!({ "name": name, "value": "1", "domain": "a.example", "path": "/", "expires": end });
        let over = cookie("over", end - 120);
        for (engine, moves, has, is_kept) in [
            (Engine::NbBrowser, true, vec![cookie("id", end)], true),
            (Engine::NbBrowser, true, vec![], false),
            (Engine::Chrome, true, vec![cookie("id", end)], true),
            (Engine::Chrome, true, vec![], false),
            (Engine::Chrome, false, vec![], true),
        ] {
            let chrome = test_chrome(move |_| json!({ "result": { "cookies": has } }));
            let saved = Saved {
                cookies: vec![cookie("id", end), over.clone(), save_number(3)],
                is_older: false,
                is_whole: moves,
                moves,
                in_frames: vec![],
                partitioned_local: vec![],
                frame_stays: HashSet::new(),
                engine,
            };
            let folder = std::env::temp_dir().join(new_id("keep"));
            let profile = folder.join("chromium");
            assert_eq!(Cookies::keep(&chrome, &profile, saved).await.is_ok(), is_kept, "{engine:?} moves={moves}");
            let backup = cookies_file(&profile).with_file_name("cookies.before-move.json");
            assert_eq!(backup.exists(), moves, "{engine:?} moves={moves} backup");
            if backup.exists() {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    assert_eq!(std::fs::metadata(&backup).unwrap().permissions().mode() & 0o777, 0o600);
                }
            }
            let _ = std::fs::remove_dir_all(&folder);
        }
    }

    /// Its last save can have failed, or been still to come.
    #[tokio::test]
    async fn after_a_crash_of_nb_browser_the_newer_cookies_count() {
        let numbered = |number: Option<u64>, value: &str| {
            let id = json!({ "name": "id", "value": value, "domain": "a.example", "path": "/", "expires": Utc::now().timestamp() + 60 });
            number.map(save_number).into_iter().chain([id]).collect::<Vec<_>>()
        };
        for (ours, its_own, counts) in [
            (Some(5), Some(4), "ours"),
            (Some(5), Some(5), "its own"),
            (Some(5), Some(6), "its own"),
            (Some(5), None, "ours"),
            (None, Some(5), "its own"),
            (None, None, "its own"),
        ] {
            let has = Arc::new(std::sync::Mutex::new(numbered(its_own, "its own")));
            let kept = has.clone();
            let mut chrome = test_chrome(move |asked| {
                let mut has = has.lock().unwrap();
                match asked["method"].as_str() {
                    Some("Storage.getCookies") => return json!({ "result": { "cookies": *has } }),
                    Some("Storage.clearCookies") => has.clear(),
                    Some("Storage.setCookies") => {
                        for mut cookie in asked["params"]["cookies"].as_array().unwrap().clone() {
                            let url = reqwest::Url::parse(cookie["url"].as_str().unwrap()).unwrap();
                            cookie["domain"] = json!(url.host_str());
                            has.retain(|own| !is_same(own, &cookie));
                            has.push(cookie);
                        }
                    }
                    _ => {}
                }
                json!({ "result": {} })
            });
            Arc::get_mut(&mut chrome).unwrap().engine = Engine::NbBrowser;
            let folder = std::env::temp_dir().join(new_id("crash"));
            let profile = folder.join("chromium");
            std::fs::create_dir_all(cookies_file(&profile).parent().unwrap()).unwrap();
            let saved = Saved {
                cookies: numbered(ours, "ours"),
                is_older: true,
                is_whole: false,
                moves: false,
                in_frames: vec![],
                partitioned_local: vec![],
                frame_stays: HashSet::new(),
                engine: Engine::NbBrowser,
            };
            let cookies = Cookies::keep(&chrome, &profile, saved).await.unwrap();
            assert!(cookies.save().await);
            let in_file: Vec<Value> = serde_json::from_slice(&std::fs::read(cookies_file(&profile)).unwrap()).unwrap();
            let next = ours.max(its_own).unwrap_or(0) + 1;
            for has in [in_file, kept.lock().unwrap().clone()] {
                let id = has.iter().find(|cookie| cookie["name"] == "id").unwrap();
                assert_eq!((&id["value"], number_in(&has)), (&json!(counts), Some(next)), "{ours:?} {its_own:?}");
            }
            std::fs::remove_dir_all(&folder).unwrap();
        }
    }

    #[test]
    fn an_account_moves_only_with_all_of_its_sign_ins() {
        let folder = std::env::temp_dir().join(new_id("moves"));
        let profile = folder.join("chromium");
        std::fs::create_dir_all(profile.join("Default/Network")).unwrap();
        let moves = |engine: Engine| Saved::read(&profile, engine).map(|(saved, _)| (saved.is_whole, saved.is_older, saved.cookies.len()));
        assert_eq!(moves(Engine::NbBrowser).unwrap(), (true, false, 0), "a new account has nothing to lose");

        let its_own = std::fs::File::create(profile.join("Default/Network/Cookies")).unwrap();
        let at = |seconds: u64| its_own.set_modified(SystemTime::now() - Duration::from_secs(seconds)).unwrap();
        at(3600);
        let cookies = json!([{ "name": "id", "value": "1", "domain": "a.example", "path": "/", "session": false }]).to_string();
        write_private(&cookies_file(&profile), &cookies);
        assert!(moves(Engine::NbBrowser).unwrap_err().is::<OnlyInChrome>(), "it never closed since NB Code looks at it");
        assert_eq!(moves(Engine::Chrome).unwrap(), (false, false, 1));
        note_last(&profile, Engine::Chrome, false);
        assert!(moves(Engine::NbBrowser).is_err(), "it only opened");
        note_last(&profile, Engine::Chrome, true);
        assert_eq!(moves(Engine::NbBrowser).unwrap(), (true, false, 1));

        note_last(&profile, Engine::NbBrowser, false);
        assert_eq!(moves(Engine::NbBrowser).unwrap(), (false, true, 1), "it crashed there, and can have newer ones");
        assert_eq!(moves(Engine::Chrome).unwrap(), (true, false, 1), "back again, also after a crash");
        note_last(&profile, Engine::NbBrowser, true);
        assert_eq!(moves(Engine::NbBrowser).unwrap(), (true, false, 1), "NB Code closed it, so its own don't count");
        std::fs::rename(cookies_file(&profile), folder.join("moved")).unwrap();
        assert_eq!(moves(Engine::NbBrowser).unwrap(), (false, true, 0), "but there have to be some");
        std::fs::rename(folder.join("moved"), cookies_file(&profile)).unwrap();
        note_last(&profile, Engine::NbBrowser, false);
        assert_eq!(moves(Engine::NbBrowser).unwrap(), (false, true, 1), "it opened again and crashed");
        note_last(&profile, Engine::Chrome, false);
        let later = SystemTime::now() + Duration::from_secs(60);
        its_own.set_modified(later).unwrap();
        assert!(moves(Engine::NbBrowser).is_err(), "Chrome crashed, or somebody else used it");
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn what_could_not_move_is_still_there_when_the_account_comes_back() {
        let profile = std::env::temp_dir().join(new_id("left")).join("chromium");
        let sites = ["https://a.example", "https://b.example"];
        let file = keep_in_nb_browser(&profile, &sites.map(|site| (site, r#"{"a":"1"}"#, "[]")), "[]");
        note_move(&profile, Engine::Chrome, &[]);
        let moves =
            || Saved::read(&profile, Engine::NbBrowser).unwrap().1.unwrap().into_iter().map(|site| site.address).collect::<Vec<_>>();
        assert!(moves().is_empty(), "Chrome never kept anything");
        std::fs::create_dir_all(profile.join("Default/IndexedDB")).unwrap();
        assert_eq!(moves(), sites, "both signed out in Chrome");
        note_move(&profile, Engine::Chrome, &["https://b.example".into(), "https://gone.example".into()]);
        assert_eq!(moves(), ["https://a.example"], "Chrome never had what is here");
        note_last(&profile, Engine::Chrome, false);
        note_last(&profile, Engine::Chrome, true);
        assert_eq!(moves(), ["https://a.example"], "nor after it opened again and closed");
        note_move(&profile, Engine::Chrome, &[ALL_SITES.into()]);
        assert!(moves().is_empty(), "nobody could read what was here");

        note_last(&profile, Engine::NbBrowser, true);
        std::fs::write(file, r#"{"cookies":[],"storage":[["https://a.example",{"a":"1"}]]}"#).unwrap();
        assert!(Saved::read(&profile, Engine::Chrome).unwrap().1.is_err(), "a file of another version is no account without sign-ins");
        std::fs::remove_dir_all(profile.parent().unwrap()).unwrap();
    }

    #[test]
    fn what_older_versions_stored_goes_to_its_site_once() {
        let folder = std::env::temp_dir().join(new_id("storage"));
        let profile = folder.join("chromium");
        std::fs::create_dir_all(&profile).unwrap();
        assert!(take_left_storage(&profile, "https://a.example/").is_none());
        std::fs::write(
            folder.join("storage.json"),
            r#"{"https://a.example":{"token":"</script>'\""},"https://b.example:8443":{"token":"2"}}"#,
        )
        .unwrap();
        assert!(take_left_storage(&profile, "https://b.example/").is_none(), "another port is another site");
        let script = take_left_storage(&profile, "https://a.example/login?x=1").unwrap();
        assert!(script.contains(r#"origin === "https://a.example""#) && script.contains(r#"{"token":"</script>'\""}"#), "{script}");
        assert!(take_left_storage(&profile, "https://a.example/").is_none());
        assert!(take_left_storage(&profile, "https://b.example:8443/").is_some(), "the others stay");
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn partitioned_storage_differs_bidirectionally_and_preserves_unmoved_chrome_frames() {
        let folder = std::env::temp_dir().join(new_id("part-roundtrip"));
        let profile = folder.join("chromium");
        let ldb = profile.join("Default/Local Storage/leveldb");
        std::fs::create_dir_all(&ldb).unwrap();
        let mut db = rusty_leveldb::DB::open(&ldb, rusty_leveldb::Options::default()).unwrap();
        db.put(b"_https://auth.example/^0https://app.example\0\x01tok", b"\x01v1").unwrap();
        db.put(b"_https://cleared.example/^0https://app.example\0\x01tok", b"\x01old").unwrap();
        db.flush().unwrap();
        drop(db);

        // Write NB Browser with updated auth.example (v2) and cleared.example removed.
        let file = crate::browser_storage::kept_by_nb_browser(&profile);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(
            file.with_file_name("blood-storage.json.0000000000000000000000000000000000000000000000000000000000000001.json"),
            r#"{"storageKey":"https://auth.example/^0https://app.example","origin":"https://auth.example/^0https://app.example","storage":{"tok":"v2"},"databases":[]}"#,
        )
        .unwrap();
        std::fs::write(
            &file,
            r#"{"cookies":[],"sites":[],"partitionedSites":["https://auth.example/^0https://app.example"],"incompleteDatabases":[]}"#,
        )
        .unwrap();

        // Case 1: NB Browser had both frames moved cleanly (empty left_behind), now returning to Chrome:
        // auth.example updates to v2 and cleared.example clears to {}.
        note_move(&profile, Engine::NbBrowser, &[]);
        let (saved, _) = Saved::read(&profile, Engine::Chrome).unwrap();
        assert_eq!(
            saved.partitioned_local,
            vec![
                PartitionedSite { storage_key: "https://auth.example/^0https://app.example".into(), entries: r#"{"tok":"v2"}"#.into() },
                PartitionedSite { storage_key: "https://cleared.example/^0https://app.example".into(), entries: "{}".into() },
            ]
        );

        // Case 2: cleared.example stayed behind in Chrome (e.g. old NB Browser), now returning to Chrome:
        // cleared.example must NOT be wiped!
        note_move(&profile, Engine::NbBrowser, &["https://cleared.example in https://app.example".into()]);
        let (saved, _) = Saved::read(&profile, Engine::Chrome).unwrap();
        assert_eq!(
            saved.partitioned_local,
            vec![PartitionedSite { storage_key: "https://auth.example/^0https://app.example".into(), entries: r#"{"tok":"v2"}"#.into() }]
        );

        // Case 3: auth.example subsequently gains partitioned IndexedDB in Chrome (frame_stays) while NB Browser still has it:
        // moving Chrome -> NB Browser must exclude it from both sides instead of emitting a destructive `{}` clear!
        let of_frames = profile.join("Default/WebStorage");
        std::fs::create_dir_all(of_frames.join("7/IndexedDB/indexeddb.leveldb")).unwrap();
        let list = rusqlite::Connection::open(of_frames.join("QuotaManager")).unwrap();
        list.execute_batch(
            "CREATE TABLE buckets (id INTEGER PRIMARY KEY, storage_key TEXT);
             INSERT INTO buckets VALUES (7, 'https://auth.example/^0https://app.example');",
        )
        .unwrap();
        drop(list);
        note_move(&profile, Engine::Chrome, &[]);
        let (saved, _) = Saved::read(&profile, Engine::NbBrowser).unwrap();
        assert!(saved.frame_stays.contains("https://auth.example in https://app.example"));
        assert_eq!(
            saved.partitioned_local,
            vec![PartitionedSite {
                storage_key: "https://cleared.example/^0https://app.example".into(),
                entries: r#"{"tok":"old"}"#.into()
            }]
        );

        // Case 4: Chrome cleared auth.example's localStorage (keeping only IndexedDB), and auth.example is in left_behind.
        // Returning NB Browser -> Chrome must NOT resurrect NB Browser's stale auth.example entries!
        let mut db = rusty_leveldb::DB::open(&ldb, rusty_leveldb::Options::default()).unwrap();
        db.delete(b"_https://auth.example/^0https://app.example\0\x01tok").unwrap();
        db.flush().unwrap();
        drop(db);
        note_move(&profile, Engine::NbBrowser, &["https://auth.example in https://app.example".into()]);
        let (saved, _) = Saved::read(&profile, Engine::Chrome).unwrap();
        assert_eq!(
            saved.partitioned_local,
            vec![PartitionedSite { storage_key: "https://cleared.example/^0https://app.example".into(), entries: "{}".into() }]
        );
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
