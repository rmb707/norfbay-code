//! What sites keep in `localStorage` and in databases (`indexedDB`), where many have their sign-in. It goes along when an
//! account moves to the other browser. What frames of other sites keep there stays behind.

use crate::browser::{CdpClient, delete_left_folder, first_page, message};
use crate::browser_engine::{Engine, refusal, start_offline};
use crate::browser_pipe::{Chrome, ToPage};
use crate::browser_places::open_theirs;
use anyhow::{Context, Result, bail};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use nb_core::new_id;
use nb_core::sign_ins::off_thread;
use rusty_leveldb::{DB, LdbIterator, Options};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;

const MOVES_WITHIN: Duration = Duration::from_secs(30);

/// Between a frame's site and the one around it. No address has a space.
pub(crate) const IN: &str = " in ";

const DATABASES_JS: &str = include_str!("browser_databases.js");

/// What a site stored in a browser.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Site {
    pub(crate) address: String,
    /// Its `localStorage` as the text of a JSON object. The texts in it need not be valid Unicode.
    pub(crate) entries: String,
    pub(crate) has_databases: bool,
    /// Something in them can't leave its browser.
    pub(crate) stays: bool,
}

pub(crate) type Stored = Vec<Site>;

/// What a cross-site frame stored in its partitioned `localStorage`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PartitionedSite {
    /// `<origin>/^0<top_site>`, e.g. `https://frame.example/^0https://top.example`.
    pub(crate) storage_key: String,
    /// Its `localStorage` as the text of a JSON object. The texts in it need not be valid Unicode.
    pub(crate) entries: String,
}

/// All that is stored in a browser.
#[derive(Default)]
pub(crate) struct Kept {
    pub(crate) sites: Stored,
    /// The frames that have something of their own, as `<site> in <site around it>`. That can't leave its browser unless moved.
    pub(crate) in_frames: Vec<String>,
    /// Partitioned third-party iframe `localStorage` entries (`<origin>/^0<top_site>`), readable from either browser.
    pub(crate) partitioned_local: Vec<PartitionedSite>,
    /// Frames (`<site> in <site around it>`) whose partitioned data cannot move (partitioned IndexedDB or non-plain keys).
    pub(crate) frame_stays: HashSet<String>,
}

/// The databases of each site, and why those of the others can't be read.
#[derive(Default)]
pub(crate) struct Databases {
    read: HashMap<String, String>,
    unread: Vec<(String, String)>,
}

impl Databases {
    pub(crate) fn unread(stored: &Stored, what: &str) -> Self {
        let sites = stored.iter().filter(|site| site.has_databases).map(|site| (site.address.clone(), what.into()));
        Self { read: HashMap::new(), unread: sites.collect() }
    }

    pub(crate) fn are_all_read(&self) -> Result<()> {
        match self.unread.first() {
            Some((site, what)) => bail!("{site} stored {what}, so this account can't leave its browser"),
            None => Ok(()),
        }
    }
}

/// To be read while no browser has the account. `None` when this one never kept anything there: that says nothing about who
/// signed out.
pub(crate) fn stored_in(engine: Engine, profile_dir: &Path) -> Result<Option<Kept>> {
    let mut kept = match engine {
        Engine::NbBrowser => in_nb_browser(&kept_by_nb_browser(profile_dir)),
        Engine::Chrome => in_chrome(profile_dir),
    }
    .with_context(|| format!("what sites stored in {} can't be read", engine.name()))?;
    if let Some(kept) = &mut kept {
        kept.sites.retain(|site| site.address.starts_with("http://") || site.address.starts_with("https://"));
    }
    Ok(kept)
}

/// What a browser that had `own` before needs to be told to have what is `stored` in the other one. A site that has nothing
/// there any more was signed out.
pub(crate) fn to_move(mut stored: Stored, own: &Stored) -> Stored {
    let of = |sites: &Stored, address: &str| sites.iter().find(|site| site.address == address).cloned();
    let gone = own.iter().filter(|own| of(&stored, &own.address).is_none());
    let gone: Vec<Site> = gone.map(|own| Site { entries: "{}".into(), has_databases: false, stays: false, ..own.clone() }).collect();
    stored.extend(gone);
    // How two databases differ is only seen once they are read.
    stored.retain(|site| site.has_databases || of(own, &site.address).is_none_or(|own| own != *site));
    stored
}

/// What a browser that had `own` partitioned iframe `localStorage` before needs to be told to match `stored` in the other one.
/// A partition that disappeared in the other browser is emitted with `"{}"` so the destination clears it.
pub(crate) fn to_move_partitioned(mut stored: Vec<PartitionedSite>, own: &[PartitionedSite]) -> Vec<PartitionedSite> {
    let of = |sites: &[PartitionedSite], key: &str| sites.iter().find(|site| site.storage_key == key).cloned();
    let gone: Vec<PartitionedSite> = own
        .iter()
        .filter(|own| of(&stored, &own.storage_key).is_none())
        .map(|own| PartitionedSite { storage_key: own.storage_key.clone(), entries: "{}".into() })
        .collect();
    stored.extend(gone);
    stored.retain(|site| of(own, &site.storage_key).is_none_or(|own| own != *site));
    stored
}

/// The file in which it keeps cookies and what sites stored.
pub(crate) fn kept_by_nb_browser(profile_dir: &Path) -> PathBuf {
    Engine::NbBrowser.folder(profile_dir).join("blood-storage.json")
}

/// It has one more file for each site, `blood-storage.json.<checksum of its address>.json`. Of all of them it keeps the last
/// good one as well.
fn in_nb_browser(file: &Path) -> Result<Option<Kept>> {
    #[derive(serde::Deserialize)]
    struct All {
        /// Without this list the file is of a version that NB Code doesn't know, and says nothing about who signed out.
        sites: Vec<String>,
        #[serde(default, rename = "partitionedSites")]
        partitioned_sites: Vec<String>,
        #[serde(default, rename = "incompleteDatabases")]
        incomplete: Vec<Incomplete>,
    }
    #[derive(serde::Deserialize)]
    struct Incomplete {
        origin: String,
    }
    #[derive(serde::Deserialize)]
    struct KeptFile {
        origin: String,
        #[serde(default, rename = "storageKey")]
        storage_key: Option<String>,
        storage: BTreeMap<String, String>,
        databases: Vec<serde::de::IgnoredAny>,
    }
    if !file.exists() && !previous(file).exists() {
        return Ok(None);
    }
    let all: All = last_good(file)?;
    let mut kept = HashMap::new();
    for file in files_of_sites(file)? {
        let site: KeptFile = last_good(&file)?;
        let key = site.storage_key.clone().unwrap_or_else(|| site.origin.clone());
        kept.insert(key, site);
    }
    // It writes a text that is not valid Unicode as its bytes.
    let as_json = |text: &str| match text.strip_prefix("\0u16:").and_then(|bytes| STANDARD.decode(bytes).ok()) {
        Some(bytes) => json_text(wide(&bytes)),
        None => json_text(text.encode_utf16()),
    };
    let site = |address: String| {
        let kept = kept.get(&address).with_context(|| format!("the file of {address} is missing"))?;
        let stays = all.incomplete.iter().any(|database| database.origin == address);
        let entries = json_object(kept.storage.iter().map(|(name, text)| (as_json(name), as_json(text))).collect());
        Ok(Site { has_databases: stays || !kept.databases.is_empty(), stays, address, entries })
    };
    let sites: Stored = all.sites.into_iter().map(site).collect::<Result<_>>()?;
    let mut in_frames = BTreeSet::new();
    let mut frame_stays = HashSet::new();
    let mut partitioned = BTreeMap::new();
    for storage_key in all.partitioned_sites {
        let site = kept.get(&storage_key).with_context(|| format!("the file of {storage_key} is missing"))?;
        let has_databases = !site.databases.is_empty() || all.incomplete.iter().any(|database| database.origin == storage_key);
        let label = frame_of(&storage_key);
        if has_databases {
            let entry = label.clone().unwrap_or_else(|| format!("a frame{IN}another site"));
            in_frames.insert(entry.clone());
            frame_stays.insert(entry);
        }
        if !site.storage.is_empty() {
            if split_plain_partitioned_key(&storage_key).is_some() {
                let entries = json_object(site.storage.iter().map(|(name, text)| (as_json(name), as_json(text))).collect());
                partitioned.insert(storage_key, entries);
                if let Some(label) = label {
                    in_frames.insert(label);
                }
            } else {
                let entry = label.unwrap_or_else(|| format!("a frame{IN}another site"));
                in_frames.insert(entry.clone());
                frame_stays.insert(entry);
            }
        }
    }
    let partitioned_local = partitioned.into_iter().map(|(storage_key, entries)| PartitionedSite { storage_key, entries }).collect();
    Ok(Some(Kept { sites, in_frames: in_frames.into_iter().collect(), partitioned_local, frame_stays }))
}

fn files_of_sites(file: &Path) -> Result<Vec<PathBuf>> {
    let folder = file.parent().context("it is in no folder")?;
    let files = std::fs::read_dir(folder)?.map(|file| Ok(file?.path())).collect::<Result<Vec<_>>>()?;
    let is_of_site = |file: &PathBuf| {
        let name = file.file_name().and_then(|name| name.to_str()).unwrap_or_default();
        name.strip_prefix("blood-storage.json.").is_some_and(|rest| rest.ends_with(".json"))
    };
    Ok(files.into_iter().filter(is_of_site).collect())
}

fn last_good<T: serde::de::DeserializeOwned>(file: &Path) -> Result<T> {
    let read = |file: &Path| anyhow::Ok(serde_json::from_slice(&std::fs::read(file)?)?);
    read(file).or_else(|problem| read(&previous(file)).map_err(|_| problem))
}

fn previous(file: &Path) -> PathBuf {
    let mut previous = file.as_os_str().to_os_string();
    previous.push(".previous");
    previous.into()
}

const CHROMES_DATABASES: &str = "Default/IndexedDB";
const DATABASES_OF_FRAMES: &str = "Default/WebStorage";

/// Chrome keeps the entries of all sites in one database: `_<site>`, a zero and the name of an entry lead to its text. The
/// databases of a site are in a folder of its own, such as `https_shop.example_0.indexeddb.leveldb`.
fn in_chrome(profile_dir: &Path) -> Result<Option<Kept>> {
    let folder = &profile_dir.join("Default/Local Storage/leveldb");
    let [databases, of_frames] = [CHROMES_DATABASES, DATABASES_OF_FRAMES].map(|name| profile_dir.join(name));
    if ![folder, &databases, &of_frames].iter().any(|folder| folder.is_dir()) {
        return Ok(None);
    }
    let mut read = Ok(Vec::new());
    if folder.is_dir() {
        // Opening one can change it.
        let copy = Brief::new()?;
        read = copy_of(folder, &copy.0).and_then(|()| entries_in(&copy.0));
    }
    let mut sites: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    let mut partitioned: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    let frame_dbs_set = frames_with_databases(&of_frames);
    let mut in_frames = frame_dbs_set.clone();
    let mut frame_stays: HashSet<String> = frame_dbs_set.into_iter().collect();
    for (key, text) in read? {
        let mut parts = key.strip_prefix(b"_").unwrap_or_default().splitn(2, |byte| *byte == 0);
        let (Some(site), Some(name)) = (parts.next(), parts.next()) else { continue };
        let Ok(site) = std::str::from_utf8(site) else { continue };
        if let Some(frame) = frame_of(site) {
            in_frames.insert(frame.clone());
            if split_plain_partitioned_key(site).is_some()
                && let (Some(name), Some(val)) = (as_json(name), as_json(&text))
            {
                partitioned.entry(site.into()).or_default().insert(name, val);
            } else {
                frame_stays.insert(frame);
            }
        } else if let (Some(name), Some(text)) = (as_json(name), as_json(&text)) {
            sites.entry(site.into()).or_default().insert(name, text);
        }
    }
    let site_of = |folder: std::fs::DirEntry| {
        let name = folder.file_name().into_string().ok()?;
        let (scheme, rest) = name.strip_suffix(".indexeddb.leveldb")?.split_once('_')?;
        let (host, port) = rest.rsplit_once('_')?;
        Some(if port == "0" { format!("{scheme}://{host}") } else { format!("{scheme}://{host}:{port}") })
    };
    let with_databases: HashSet<String> = std::fs::read_dir(databases).into_iter().flatten().flatten().filter_map(site_of).collect();
    for site in &with_databases {
        sites.entry(site.clone()).or_default();
    }
    let site = |(address, entries): (String, _)| {
        let has_databases = with_databases.contains(&address);
        Site { address, entries: json_object(entries), has_databases, stays: false }
    };
    let partitioned_local =
        partitioned.into_iter().map(|(storage_key, entries)| PartitionedSite { storage_key, entries: json_object(entries) }).collect();
    Ok(Some(Kept {
        sites: sites.into_iter().map(site).collect(),
        in_frames: in_frames.into_iter().collect(),
        partitioned_local,
        frame_stays,
    }))
}

/// Splits a plain `<origin>/^0<top_site>` partitioned StorageKey (without extra nonce/ancestor flags)
/// into `(frame_origin, top_site)`.
pub(crate) fn split_plain_partitioned_key(key: &str) -> Option<(&str, &str)> {
    let (origin, top_site) = key.split_once("/^0")?;
    if top_site.contains('^') || origin == top_site {
        return None;
    }
    let valid_origin = |s: &str| {
        let url = reqwest::Url::parse(s).ok()?;
        matches!(url.scheme(), "http" | "https").then(|| url.origin().ascii_serialization() == s)
    };
    (valid_origin(origin) == Some(true) && valid_origin(top_site) == Some(true)).then_some((origin, top_site))
}

/// Of a frame inside another site: `https://frame.example/^0https://around.example`.
pub(crate) fn frame_of(key: &str) -> Option<String> {
    let (site, around) = key.split_once("/^")?;
    let around = around.strip_prefix('0').and_then(|around| around.split('^').next()).unwrap_or("another site");
    Some(format!("{site}{IN}{around}"))
}

/// Their folders have only numbers, and a list says whose each one is. A frame that it doesn't name still counts.
fn frames_with_databases(folder: &Path) -> BTreeSet<String> {
    let list = open_theirs(&folder.join("QuotaManager"));
    let named = |number: &str| {
        let key = list.as_ref().ok()?.query_row("SELECT storage_key FROM buckets WHERE id = ?1", [number], |row| row.get::<_, String>(0));
        frame_of(&key.ok()?)
    };
    let folders = std::fs::read_dir(folder).into_iter().flatten().flatten();
    folders
        .filter(|folder| folder.path().join("IndexedDB/indexeddb.leveldb").is_dir())
        .map(|folder| named(&folder.file_name().to_string_lossy()).unwrap_or_else(|| format!("a frame{IN}another site")))
        .collect()
}

fn copy_of(folder: &Path, copy: &Path) -> Result<()> {
    std::fs::create_dir_all(copy)?;
    for file in std::fs::read_dir(folder)?.flatten().filter(|file| file.file_name() != "LOCK") {
        let to = copy.join(file.file_name());
        if file.file_type()?.is_dir() {
            copy_of(&file.path(), &to)?;
        } else {
            std::fs::copy(file.path(), to)?;
        }
    }
    Ok(())
}

/// A folder for a moment. What is left when NB Code crashes is deleted at its next start.
struct Brief(PathBuf);

impl Brief {
    /// Whoever could open it could sign in as its owner.
    fn new() -> Result<Self> {
        let folder = nb_core::nb_home_dir().join("browser-sessions").join(new_id("copy"));
        nb_core::files::private_folder(&folder)?;
        Ok(Self(folder))
    }
}

impl Drop for Brief {
    fn drop(&mut self) {
        delete_left_folder(std::mem::take(&mut self.0));
    }
}

/// Reads the databases of these sites with the browser that they are in, because no other program can. `bin` starts on a copy
/// of them alone and without a network, so nothing happens to those that are there, and the account can be in use.
pub(crate) async fn databases_in(bin: &Path, profile_dir: &Path, stored: &Stored) -> Databases {
    let (stay, can_move): (Stored, Stored) = stored.iter().filter(|site| site.has_databases).cloned().partition(|site| site.stays);
    let mut databases = Databases::unread(&stay, "a key that can't be copied");
    if can_move.is_empty() {
        return databases;
    }
    let sites: Vec<String> = can_move.into_iter().map(|site| site.address).collect();
    let what = match tokio::time::timeout(MOVES_WITHIN, read_databases(bin, profile_dir, &sites, &mut databases)).await {
        Ok(Ok(())) => return databases,
        Ok(Err(problem)) => format!("data that can't be read ({problem:#})"),
        Err(_) => "data that takes too long to read".into(),
    };
    Databases::unread(stored, &what)
}

async fn read_databases(bin: &Path, profile_dir: &Path, sites: &[String], databases: &mut Databases) -> Result<()> {
    let engine = Engine::checked(bin).await?;
    let copy = Brief::new()?;
    let (from, to) = (profile_dir.to_path_buf(), copy.0.clone());
    let makes_copy = move || match engine {
        Engine::Chrome => copy_of(&from.join(CHROMES_DATABASES), &to.join(CHROMES_DATABASES)),
        Engine::NbBrowser => copy_without_cookies(&kept_by_nb_browser(&from), &engine.folder(&to)),
    };
    off_thread(makes_copy).await?;
    let (chrome, mut browser) = start_offline(bin, &engine.folder(&copy.0))?;
    let page = first_page(&chrome, &mut browser).await?;
    let mut page = OwnPage::open(&chrome, &page).await?;
    for site in sites {
        if !page.shows(site, &format!("<link rel=icon href='data:,'><script>{DATABASES_JS}</script>")).await? {
            bail!("the browser does not go there");
        }
        let read = "databases.read().then((text) => ({ text }), (problem) => ({ problem: problem.message }))";
        let mut read = page.says(read).await?;
        match read["text"].take() {
            Value::String(text) => drop(databases.read.insert(site.clone(), text)),
            _ => databases.unread.push((site.clone(), read["problem"].as_str().unwrap_or("data that can't be read").into())),
        }
    }
    let _ = browser.kill().await;
    Ok(())
}

fn copy_without_cookies(file: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for file in std::iter::once(file.to_path_buf()).chain(files_of_sites(file)?) {
        let mut kept: Value = last_good(&file)?;
        if let Some(cookies) = kept.get_mut("cookies") {
            *cookies = json!([]);
        }
        nb_core::files::write_private(&to.join(file.file_name().context("it has no name")?), kept.to_string().as_bytes())?;
    }
    Ok(())
}

fn entries_in(folder: &Path) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
    let mut database = DB::open(folder, Options { create_if_missing: false, ..Default::default() })?;
    let mut all = database.new_iter()?;
    let mut entries = Vec::new();
    while let Some((key, text)) = all.next() {
        entries.push((key.to_vec(), text.to_vec()));
    }
    Ok(entries)
}

/// Its first byte says whether two bytes make a character, or one.
fn as_json(text: &[u8]) -> Option<String> {
    match text.split_first()? {
        (0, bytes) => Some(json_text(wide(bytes))),
        (1, bytes) => Some(json_text(bytes.iter().map(|byte| u16::from(*byte)))),
        _ => None,
    }
}

fn wide(bytes: &[u8]) -> impl Iterator<Item = u16> {
    bytes.as_chunks().0.iter().map(|unit| u16::from_le_bytes(*unit))
}

fn json_text(units: impl Iterator<Item = u16>) -> String {
    let mut text = String::from("\"");
    for unit in units {
        match u8::try_from(unit) {
            Ok(plain @ (b' '..=b'~')) if !matches!(plain, b'"' | b'\\') => text.push(char::from(plain)),
            _ => text.push_str(&format!("\\u{unit:04x}")),
        }
    }
    text + "\""
}

fn json_object(entries: BTreeMap<String, String>) -> String {
    let entries: Vec<String> = entries.into_iter().map(|(name, text)| format!("{name}:{text}")).collect();
    format!("{{{}}}", entries.join(","))
}

/// Migrates partitioned third-party iframe `localStorage` entries into either Chrome or a capable NB Browser using an
/// offline `OwnPage` with a cross-site iframe, replacing each partition's contents (`localStorage.clear()` then `setItem`).
/// Returns the display labels (`frame_of`) of any frames that refused or failed to store.
pub(crate) async fn move_partitioned_local_storage(
    chrome: &Arc<Chrome>,
    whole: &CdpClient,
    partitioned: &[PartitionedSite],
) -> Result<Vec<String>> {
    if partitioned.is_empty() {
        return Ok(Vec::new());
    }
    let page = whole.call("Target.createTarget", json!({ "url": "about:blank", "background": true })).await?;
    let page_id = page["targetId"].as_str().context("the browser opened no page")?;
    let done = tokio::time::timeout(MOVES_WITHIN, store_partitioned_in(chrome, page_id, partitioned)).await;
    chrome.close_page(page_id).await;
    done.context("moving partitioned iframe storage took too long")?
}

async fn store_partitioned_in(chrome: &Arc<Chrome>, page_id: &str, partitioned: &[PartitionedSite]) -> Result<Vec<String>> {
    let mut page = OwnPage::open(chrome, page_id).await?;
    let mut refused = Vec::new();
    for (index, part) in partitioned.iter().enumerate() {
        let Some((frame_origin, top_site)) = split_plain_partitioned_key(&part.storage_key) else {
            if let Some(label) = frame_of(&part.storage_key) {
                refused.push(label);
            }
            continue;
        };
        let (top_html, frame_html) = frame_pages_that_store(frame_origin, &part.entries);
        if !page.shows_in_frame(top_site, &top_html, &frame_html, index).await? || page.says("self.isStored").await? != true {
            if let Some(label) = frame_of(&part.storage_key) {
                refused.push(label);
            }
        }
    }
    Ok(refused)
}

/// Gives it to a browser that has just started. `whole` is the connection to all of it. Returns the sites that did not take
/// it, or that have databases which could not be read.
pub(crate) async fn move_storage(chrome: &Arc<Chrome>, whole: &CdpClient, stored: &Stored, databases: &Databases) -> Result<Vec<String>> {
    if stored.is_empty() {
        return Ok(Vec::new());
    }
    // One of its own, because its history would lead back to all these sites.
    let page = whole.call("Target.createTarget", json!({ "url": "about:blank", "background": true })).await?;
    let page = page["targetId"].as_str().context("the browser opened no page")?;
    let done = tokio::time::timeout(MOVES_WITHIN, store_in(chrome, page, stored, databases)).await;
    chrome.close_page(page).await;
    done.context("moving what sites stored took too long")?
}

/// A page in which NB Code answers for every site itself, so none of them hears of this.
struct OwnPage {
    to_page: ToPage,
    says: mpsc::UnboundedReceiver<String>,
}

impl OwnPage {
    async fn open(chrome: &Arc<Chrome>, page: &str) -> Result<Self> {
        let (to_page, says) = chrome.page(page).connect().await?;
        let mut page = Self { to_page, says };
        if chrome.engine == Engine::Chrome {
            page.tell("Network.setBypassServiceWorker", json!({ "bypass": true }))?; // One that a site left there could answer.
        }
        page.tell("Page.enable", json!({}))?;
        page.tell("Fetch.enable", json!({ "patterns": [{ "urlPattern": "*" }] }))?;
        // A page that leaves before it has heard this says nothing about the next one.
        page.says("0").await?;
        Ok(page)
    }

    fn tell(&self, method: &str, params: Value) -> Result<()> {
        self.to_page.send(message(None, method, params))
    }

    /// Returns whether the browser goes to that site at all.
    async fn shows(&mut self, site: &str, html: &str) -> Result<bool> {
        self.tell("Page.navigate", json!({ "url": format!("{site}/") }))?;
        let is_asked = |said: &Value| said["method"] == "Fetch.requestPaused" && said["params"]["resourceType"] == "Document";
        let asked = until(&mut self.says, |said| is_asked(said) || said["result"]["errorText"].is_string()).await?;
        if !is_asked(&asked) {
            return Ok(false);
        }
        let answer = json!({
            "requestId": asked["params"]["requestId"], "responseCode": 200, "body": STANDARD.encode(html),
            "responseHeaders": [{ "name": "Content-Type", "value": "text/html; charset=utf-8" }],
        });
        self.tell("Fetch.fulfillRequest", answer)?;
        until(&mut self.says, |said| said["method"] == "Page.loadEventFired").await?;
        Ok(true)
    }

    /// Opens `top_site` with a single cross-site iframe so `frame_html` runs under `<frame_origin>/^0<top_site>`.
    async fn shows_in_frame(&mut self, top_site: &str, top_html: &str, frame_html: &str, index: usize) -> Result<bool> {
        self.tell("Page.navigate", json!({ "url": format!("{top_site}/?nb-storage={index}") }))?;
        let is_doc = |said: &Value| said["method"] == "Fetch.requestPaused" && said["params"]["resourceType"] == "Document";
        let asked = until(&mut self.says, |said| is_doc(said) || said["result"]["errorText"].is_string()).await?;
        if !is_doc(&asked) {
            return Ok(false);
        }
        let fulfill = |request_id: &Value, html: &str| {
            json!({
                "requestId": request_id, "responseCode": 200, "body": STANDARD.encode(html),
                "responseHeaders": [{ "name": "Content-Type", "value": "text/html; charset=utf-8" }],
            })
        };
        self.tell("Fetch.fulfillRequest", fulfill(&asked["params"]["requestId"], top_html))?;
        let mut frame_fulfilled = false;
        loop {
            let said =
                until(&mut self.says, |said| said["method"] == "Fetch.requestPaused" || said["method"] == "Page.loadEventFired").await?;
            if said["method"] == "Page.loadEventFired" {
                break;
            }
            if said["params"]["resourceType"] == "Document" && !frame_fulfilled {
                self.tell("Fetch.fulfillRequest", fulfill(&said["params"]["requestId"], frame_html))?;
                frame_fulfilled = true;
            } else {
                self.tell("Fetch.failRequest", json!({ "requestId": said["params"]["requestId"], "errorReason": "BlockedByClient" }))?;
            }
        }
        Ok(frame_fulfilled)
    }

    /// What a script gives back, once it is done.
    async fn says(&mut self, script: &str) -> Result<Value> {
        self.tell("Runtime.evaluate", json!({ "expression": script, "returnByValue": true, "awaitPromise": true }))?;
        let mut said = until(&mut self.says, |said| said["result"]["result"].is_object()).await?;
        Ok(said["result"]["result"]["value"].take())
    }
}

async fn store_in(chrome: &Arc<Chrome>, page: &str, stored: &Stored, databases: &Databases) -> Result<Vec<String>> {
    let mut page = OwnPage::open(chrome, page).await?;
    let mut refused: Vec<String> = databases.unread.iter().map(|(site, _)| site.clone()).collect();
    for site in stored {
        if refused.contains(&site.address) {
            continue;
        }
        let html = page_that_stores(&site.address, &site.entries, databases.read.get(&site.address).map_or("[]", String::as_str));
        if !page.shows(&site.address, &html).await? || page.says("self.isStored").await? != true {
            refused.push(site.address.clone());
        }
    }
    Ok(refused)
}

async fn until(says: &mut mpsc::UnboundedReceiver<String>, is_it: impl Fn(&Value) -> bool) -> Result<Value> {
    loop {
        let said: Value = serde_json::from_str(&says.recv().await.context("the browser closed")?)?;
        if !said["error"].is_null() {
            return Err(refusal(&said["error"]));
        }
        if is_it(&said) {
            return Ok(said);
        }
    }
}

/// What this browser had before is older. A browser can turn `http` into `https`, and then nothing asks for this any more.
fn page_that_stores(site: &str, entries: &str, databases: &str) -> String {
    let [site, entries, databases] = [site, entries, databases].map(|text| Value::from(text).to_string().replace('<', "\\u003c"));
    format!(
        "<link rel=icon href='data:,'><script>{DATABASES_JS}
        self.isStored = (async () => {{
            if (origin !== {site}) return true;
            localStorage.clear();
            const all = Object.entries(JSON.parse({entries}));
            for (const [name, text] of all) localStorage.setItem(name, text);
            return all.every(([name, text]) => localStorage.getItem(name) === text) && (await databases.write({databases}));
        }})().catch(() => false);</script>"
    )
}

fn frame_pages_that_store(frame_origin: &str, entries: &str) -> (String, String) {
    let frame_url = Value::from(format!("{frame_origin}/")).to_string().replace('<', "\\u003c");
    let [frame_origin_js, entries_js] = [frame_origin, entries].map(|text| Value::from(text).to_string().replace('<', "\\u003c"));
    let top_html = format!(
        "<link rel=icon href='data:,'><script>
        self.isStored = new Promise((done) => {{
            const timer = setTimeout(() => done(false), 5000);
            addEventListener('message', (e) => {{
                if (e.data && e.data.nbStorage === 1 && typeof e.data.ok === 'boolean') {{
                    clearTimeout(timer);
                    done(e.data.ok);
                }}
            }});
        }});
        </script><iframe src={frame_url}></iframe>"
    );
    let frame_html = format!(
        "<link rel=icon href='data:,'><script>
        try {{
            if (origin !== {frame_origin_js}) {{
                parent.postMessage({{ nbStorage: 1, ok: true }}, '*');
            }} else {{
                localStorage.clear();
                const all = Object.entries(JSON.parse({entries_js}));
                for (const [name, text] of all) localStorage.setItem(name, text);
                const ok = all.every(([name, text]) => localStorage.getItem(name) === text);
                parent.postMessage({{ nbStorage: 1, ok }}, '*');
            }}
        }} catch {{
            parent.postMessage({{ nbStorage: 1, ok: false }}, '*');
        }}
        </script>"
    );
    (top_html, frame_html)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Writes what NB Browser keeps of these sites, each with its entries and databases, and gives back the first of the files.
    pub(crate) fn keep_in_nb_browser(profile: &Path, sites: &[(&str, &str, &str)], incomplete: &str) -> PathBuf {
        let file = kept_by_nb_browser(profile);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        for (number, (site, entries, databases)) in sites.iter().enumerate() {
            let kept = format!(r#"{{"origin":"{site}","storage":{entries},"databases":{databases}}}"#);
            std::fs::write(file.with_file_name(format!("blood-storage.json.{number:064X}.json")), kept).unwrap();
        }
        let sites: Vec<_> = sites.iter().map(|(site, ..)| site).collect();
        std::fs::write(&file, format!(r#"{{"cookies":[{{"name":"id"}}],"sites":{},"incompleteDatabases":{incomplete}}}"#, json!(sites)))
            .unwrap();
        file
    }

    fn site(address: &str, entries: &str, has_databases: bool) -> Site {
        Site { address: address.into(), entries: entries.into(), has_databases, stays: false }
    }

    #[test]
    fn only_what_differs_moves_and_who_signed_out_stays_signed_out() {
        let stored =
            vec![site("same", "1", false), site("newer", "2", false), site("database", "1", true), site("only entries", "1", false)];
        let own = vec![site("same", "1", false), site("newer", "1", false), site("signed out", "1", true), site("only entries", "1", true)];
        let moved = to_move(stored, &own);
        let expected =
            [site("newer", "2", false), site("database", "1", true), site("only entries", "1", false), site("signed out", "{}", false)];
        assert_eq!(moved, expected);
    }

    #[test]
    fn each_browser_gives_out_what_sites_stored() {
        let profile = std::env::temp_dir().join(new_id("stored"));
        assert!([Engine::Chrome, Engine::NbBrowser].iter().all(|engine| stored_in(*engine, &profile).unwrap().is_none()));

        let folder = profile.join("Default/Local Storage/leveldb");
        std::fs::create_dir_all(&folder).unwrap();
        let mut database = DB::open(&folder, Options::default()).unwrap();
        let wide = |text: &[u16]| [&[0][..], &text.iter().flat_map(|unit| unit.to_le_bytes()).collect::<Vec<_>>()].concat();
        for (key, text) in [
            (&b"_https://a.example\0\x01token"[..], b"\x01say \"\xfc\"".to_vec()),
            (b"_https://a.example\0\x01half", wide(&[0xd800, 0x41])),
            (b"_https://b.example:8443\0\x01token", b"\x012".to_vec()),
            (b"_https://ad.example/^0https://a.example\0\x01id", b"\x013".to_vec()),
            (b"_chrome-extension://abc\0\x01id", b"\x014".to_vec()),
            (b"META:https://a.example", b"5".to_vec()),
            (b"VERSION", b"1".to_vec()),
        ] {
            database.put(key, &text).unwrap();
        }
        database.flush().unwrap();
        drop(database);
        for site in ["https_b.example_8443", "https_only-there.example_0", "chrome-extension_abc_0"] {
            std::fs::create_dir_all(profile.join(CHROMES_DATABASES).join(format!("{site}.indexeddb.leveldb"))).unwrap();
        }
        let of_frames = profile.join(DATABASES_OF_FRAMES);
        for number in ["2", "4", "5"] {
            std::fs::create_dir_all(of_frames.join(number).join("IndexedDB/indexeddb.leveldb")).unwrap();
        }
        std::fs::create_dir_all(of_frames.join("3/IndexedDB")).unwrap(); // It only asked for its databases.
        let list = rusqlite::Connection::open(of_frames.join("QuotaManager")).unwrap();
        list.execute_batch(
            "CREATE TABLE buckets (id INTEGER PRIMARY KEY, storage_key TEXT);
             INSERT INTO buckets VALUES (1, 'https://a.example/'), (2, 'https://pay.example/^0https://a.example'),
                (3, 'https://asked.example/^0https://a.example'), (4, 'https://ad.example/^0https://a.example');",
        )
        .unwrap();
        drop(list);
        let kept = [
            site("https://a.example", r#"{"half":"\ud800A","token":"say \u0022\u00fc\u0022"}"#, false),
            site("https://b.example:8443", r#"{"token":"2"}"#, true),
            site("https://only-there.example", "{}", true),
        ];
        let in_chrome = stored_in(Engine::Chrome, &profile).unwrap().unwrap();
        assert_eq!(in_chrome.sites, kept);
        let frames = ["a frame in another site", "https://ad.example in https://a.example", "https://pay.example in https://a.example"];
        assert_eq!(in_chrome.in_frames, frames);
        assert_eq!(std::fs::read_dir(folder.parent().unwrap()).unwrap().count(), 1, "nothing is left beside it");

        let sites = [
            ("https://a.example", r#"{"half":"\u0000u16:ANhBAA==","ü":"\""}"#, "[]"),
            ("file://", r#"{"x":"1"}"#, "[]"),
            ("https://b.example", "{}", r#"[{"origin":"https://b.example","name":"app","body":"…"}]"#),
            ("https://key.example", "{}", "[]"),
        ];
        let file = keep_in_nb_browser(&profile, &sites, r#"[{"origin":"https://key.example","name":"keys"}]"#);
        let kept = [
            site("https://a.example", r#"{"\u00fc":"\u0022","half":"\ud800A"}"#, false),
            site("https://b.example", "{}", true),
            Site { stays: true, ..site("https://key.example", "{}", true) },
        ];
        assert_eq!(stored_in(Engine::NbBrowser, &profile).unwrap().unwrap().sites, kept);

        let of_a = files_of_sites(&file).unwrap().into_iter().min().unwrap();
        std::fs::rename(&of_a, previous(&of_a)).unwrap();
        std::fs::write(&of_a, "half a fi").unwrap();
        std::fs::rename(&file, previous(&file)).unwrap();
        assert_eq!(stored_in(Engine::NbBrowser, &profile).unwrap().unwrap().sites, kept, "the ones before are still there");
        std::fs::rename(previous(&file), &file).unwrap();
        let copy = profile.join("copy");
        copy_without_cookies(&file, &copy).unwrap();
        let copied: Vec<_> = std::fs::read_dir(&copy).unwrap().map(|file| std::fs::read_to_string(file.unwrap().path()).unwrap()).collect();
        assert!(copied.len() == 5 && !copied.concat().contains(r#""id""#), "{copied:?}");
        std::fs::remove_file(&of_a).unwrap();
        for broken in [(&of_a, "a file is missing"), (&file, "half a fi")] {
            let _ = std::fs::write(broken.0, broken.1);
            std::fs::remove_file(previous(&of_a)).ok();
            let problem = format!("{:#}", stored_in(Engine::NbBrowser, &profile).err().unwrap());
            assert!(problem.starts_with("what sites stored in NB Browser can't be read"), "{problem}");
        }
        std::fs::remove_dir_all(&profile).unwrap();
    }

    #[test]
    fn a_copy_is_private_and_gone_afterwards() {
        let copy = Brief::new().unwrap();
        let folder = copy.0.clone();
        std::fs::write(folder.join("token"), "1").unwrap();
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&folder.metadata().unwrap().permissions()) & 0o777, 0o700);
        drop(copy);
        assert!(!folder.exists());
    }

    #[tokio::test]
    async fn an_account_with_databases_that_nobody_can_read_stays() {
        let profile = std::env::temp_dir().join(new_id("copied"));
        let sites = [("https://b.example", "{}", r#"[{"name":"app"}]"#), ("https://key.example", "{}", "[]")];
        keep_in_nb_browser(&profile, &sites, r#"[{"origin":"https://key.example","name":"keys"}]"#);
        let stored = stored_in(Engine::NbBrowser, &profile).unwrap().unwrap().sites;
        let program = profile.join("blood-browser");
        std::fs::write(&program, "no program").unwrap();
        let why = databases_in(&program, &profile, &stored).await.are_all_read().unwrap_err().to_string();
        assert!(why.contains("NB Code's checks have not passed"), "{why}");
        std::fs::create_dir_all(profile.join(CHROMES_DATABASES)).unwrap();
        let why = databases_in(&profile.join("chrome"), &profile, &stored).await.are_all_read().unwrap_err().to_string();
        assert!(why.starts_with("https://b.example stored data that can't be read (failed spawning browser"), "{why}");
        let only_key: Stored = stored.into_iter().filter(|site| site.stays).collect();
        let why = databases_in(&program, &profile, &only_key).await.are_all_read().unwrap_err().to_string();
        assert_eq!(why, "https://key.example stored a key that can't be copied, so this account can't leave its browser");
        std::fs::remove_dir_all(&profile).unwrap();
    }

    #[test]
    fn what_a_site_stored_can_not_end_the_script_around_it() {
        let page = page_that_stores("https://a.example", r#"{"a":"</script><script>alert(1)"}"#, r#"["</script>"]"#);
        assert_eq!((page.matches("<script>").count(), page.matches("</script>").count()), (1, 1), "{page}");
    }

    #[test]
    fn partitioned_nb_browser_storage_reads_without_polluting_top_level_sites() {
        let profile = std::env::temp_dir().join(new_id("part-nbb"));
        let file = kept_by_nb_browser(&profile);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let top_sidecar = r#"{"origin":"https://a.example","storage":{"tok":"top"},"databases":[]}"#;
        let part_sidecar = r#"{"storageKey":"https://c.example/^0https://a.example","origin":"https://c.example/^0https://a.example","storage":{"k":"v","half":"\u0000u16:ANhBAA=="},"databases":[]}"#;
        let db_part_sidecar = r#"{"storageKey":"https://db.example/^0https://a.example","origin":"https://db.example/^0https://a.example","storage":{"x":"1"},"databases":[{"name":"app"}]}"#;
        let empty_part_sidecar = r#"{"storageKey":"https://gone.example/^0https://a.example","origin":"https://gone.example/^0https://a.example","storage":{},"databases":[]}"#;
        std::fs::write(
            file.with_file_name("blood-storage.json.0000000000000000000000000000000000000000000000000000000000000001.json"),
            top_sidecar,
        )
        .unwrap();
        std::fs::write(
            file.with_file_name("blood-storage.json.0000000000000000000000000000000000000000000000000000000000000002.json"),
            part_sidecar,
        )
        .unwrap();
        std::fs::write(
            file.with_file_name("blood-storage.json.0000000000000000000000000000000000000000000000000000000000000003.json"),
            db_part_sidecar,
        )
        .unwrap();
        std::fs::write(
            file.with_file_name("blood-storage.json.0000000000000000000000000000000000000000000000000000000000000004.json"),
            empty_part_sidecar,
        )
        .unwrap();
        std::fs::write(
            &file,
            r#"{"cookies":[],"sites":["https://a.example"],"partitionedSites":["https://c.example/^0https://a.example","https://db.example/^0https://a.example","https://gone.example/^0https://a.example"],"incompleteDatabases":[]}"#,
        )
        .unwrap();
        let kept = stored_in(Engine::NbBrowser, &profile).unwrap().unwrap();
        assert_eq!(kept.sites, vec![site("https://a.example", r#"{"tok":"top"}"#, false)]);
        assert_eq!(
            kept.partitioned_local,
            vec![
                PartitionedSite {
                    storage_key: "https://c.example/^0https://a.example".into(),
                    entries: r#"{"half":"\ud800A","k":"v"}"#.into(),
                },
                PartitionedSite { storage_key: "https://db.example/^0https://a.example".into(), entries: r#"{"x":"1"}"#.into() },
            ]
        );
        assert!(kept.frame_stays.contains("https://db.example in https://a.example"));
        assert!(!kept.frame_stays.contains("https://c.example in https://a.example"));
        assert!(!kept.in_frames.contains(&"https://gone.example in https://a.example".to_string()));
        std::fs::remove_dir_all(&profile).unwrap();
    }

    #[test]
    fn partitioned_diff_reconciles_adds_updates_and_deletions() {
        let part = |key: &str, entries: &str| PartitionedSite { storage_key: key.into(), entries: entries.into() };
        let stored = vec![
            part("https://same.example/^0https://top.example", r#"{"a":"1"}"#),
            part("https://updated.example/^0https://top.example", r#"{"a":"2"}"#),
            part("https://added.example/^0https://top.example", r#"{"b":"3"}"#),
        ];
        let own = vec![
            part("https://same.example/^0https://top.example", r#"{"a":"1"}"#),
            part("https://updated.example/^0https://top.example", r#"{"a":"1","old":"gone"}"#),
            part("https://cleared.example/^0https://top.example", r#"{"c":"4"}"#),
        ];
        let moved = to_move_partitioned(stored, &own);
        assert_eq!(
            moved,
            vec![
                part("https://updated.example/^0https://top.example", r#"{"a":"2"}"#),
                part("https://added.example/^0https://top.example", r#"{"b":"3"}"#),
                part("https://cleared.example/^0https://top.example", "{}"),
            ]
        );
    }

    #[test]
    fn partitioned_frame_script_can_not_break_out_of_script_tag() {
        let (top, frame) = frame_pages_that_store("https://c.example", r#"{"a":"</script><script>alert(1)"}"#);
        assert_eq!((top.matches("<script>").count(), top.matches("</script>").count()), (1, 1), "{top}");
        assert_eq!((frame.matches("<script>").count(), frame.matches("</script>").count()), (1, 1), "{frame}");
    }
}
