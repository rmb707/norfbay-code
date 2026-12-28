//! Keeps an account signed in. All its pages are in one Chrome, which keeps there what sites store. A second one on a
//! copy would go on with tokens that a site has replaced meanwhile. The site takes those for stolen and signs out both.

use crate::browser::{AGENT_BROWSER_MARK, CdpClient};
use crate::browser_pipe::Chrome;
use anyhow::Result;
use nb_core::{browser_profile_meta_dir, new_id};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::sync::Mutex;

const SAVES_EVERY: Duration = Duration::from_secs(5);

/// The cookies of an account in a file of NB Code. Chrome forgets those of the last half minute when it crashes.
pub(crate) struct Cookies {
    pub(crate) chrome: CdpClient,
    file: PathBuf,
    saved: Mutex<Option<Vec<Value>>>,
}

impl Cookies {
    /// Saves them for as long as this Chrome runs. It gets those first that were `saved` and that it lacks.
    pub(crate) async fn keep(chrome: &Arc<Chrome>, profile_dir: &Path, saved: Saved) -> Result<Arc<Self>> {
        let chrome = CdpClient::open(&chrome.whole()).await?;
        let has = chrome.call("Storage.getCookies", json!({})).await?;
        let lacks = saved.lacking(has["cookies"].as_array().map_or(&[], Vec::as_slice));
        if chrome.call("Storage.setCookies", json!({ "cookies": lacks })).await.is_err() {
            // It takes none of them when it doesn't like one.
            for cookie in lacks {
                let _ = chrome.call("Storage.setCookies", json!({ "cookies": [cookie] })).await;
            }
        }
        let cookies = Arc::new(Self { chrome, file: cookies_file(profile_dir), saved: Mutex::default() });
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

    pub(crate) async fn save(&self) {
        let mut saved = self.saved.lock().await;
        let Ok(mut found) = self.chrome.call("Storage.getCookies", json!({})).await else { return };
        let Some(cookies) = found["cookies"].as_array_mut() else { return };
        cookies.retain(|cookie| cookie["name"] != AGENT_BROWSER_MARK);
        if saved.as_ref() != Some(cookies) {
            write_private(&self.file, &json!(cookies));
            *saved = Some(std::mem::take(cookies));
        }
    }
}

fn cookies_file(profile_dir: &Path) -> PathBuf {
    browser_profile_meta_dir(profile_dir).join("cookies.json")
}

#[derive(Default)]
pub(crate) struct Saved {
    cookies: Vec<Value>,
    /// Chrome wrote its own later than NB Code did.
    is_older: bool,
}

impl Saved {
    /// To be read before Chrome starts on this folder.
    pub(crate) fn read(profile_dir: &Path) -> Self {
        let file = cookies_file(profile_dir);
        let cookies = std::fs::read(&file).ok().and_then(|text| serde_json::from_slice(&text).ok()).unwrap_or_default();
        let written = |file: &Path| file.metadata().and_then(|about| about.modified()).ok();
        let folder = profile_dir.join("Default");
        let its_own = [folder.join("Network"), folder].into_iter().flat_map(std::fs::read_dir).flatten().flatten();
        let its_own = its_own.filter(|file| file.file_name().to_string_lossy().starts_with("Cookies"));
        Self { cookies, is_older: its_own.filter_map(|file| written(&file.path())).max() > written(&file) }
    }

    fn lacking(&self, has: &[Value]) -> Vec<Value> {
        let is_same = |a: &Value, b: &Value| ["name", "domain", "path", "partitionKey"].iter().all(|key| a[key] == b[key]);
        // One that is missing in a newer list was deleted. Only up to version 0.12, Chrome forgot those without an end.
        let is_lacking = |cookie: &&Value| !self.is_older || cookie["session"] == true && !has.iter().any(|own| is_same(own, cookie));
        self.cookies.iter().filter(is_lacking).filter_map(to_set).collect()
    }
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
            write_private(&file, &json!(settings));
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
    write_private(&file, &json!(left));
    Some(format!(
        "if (self === top && origin === {}) for (const [key, value] of Object.entries({entries})) localStorage.setItem(key, value);",
        json!(origin)
    ))
}

/// Replaces a file that only the owner may read.
fn write_private(file: &Path, content: &Value) {
    use std::io::Write;
    let half = file.with_extension(new_id("tmp"));
    let mut how = std::fs::OpenOptions::new();
    how.create_new(true).write(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut how, 0o600);
    let written =
        how.open(&half).and_then(|mut to| to.write_all(content.to_string().as_bytes())).and_then(|()| std::fs::rename(&half, file));
    if let Err(problem) = written {
        tracing::warn!("{} could not be written: {problem}", file.display());
        let _ = std::fs::remove_file(&half);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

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
        assert!(Saved::read(&profile).lacking(&[]).is_empty(), "nothing is saved yet");
        let cookie =
            |name: &str, session: bool| json!({ "name": name, "value": "1", "domain": "a.example", "path": "/", "session": session });
        write_private(&cookies_file(&profile), &json!([cookie("short", true), cookie("long", false)]));
        let names = |has: &[Value]| {
            let lacking = Saved::read(&profile).lacking(has);
            lacking.iter().map(|cookie| cookie["name"].as_str().unwrap().to_string()).collect::<Vec<_>>()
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
}
