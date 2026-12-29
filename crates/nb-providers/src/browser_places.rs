//! What a person's browser remembers from one visit to the next: the pages they were on, the ones they keep, and the
//! small pictures of both. It is for the person alone, and pages that agents open leave nothing here.

use anyhow::{Context, Result, bail};
use base64::Engine as _;
use reqwest::Url;
use rusqlite::{Connection, OpenFlags, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

const DAY: i64 = 24 * 3600 * 1000;
/// As long as Chrome remembers.
const REMEMBERED_FOR: i64 = 90 * DAY;
/// Longer ones carry data and aren't typed again.
const LONGEST_ADDRESS: usize = 2000;
const LONGEST_NAME: usize = 300;
const LARGEST_ICON: usize = 64 * 1024;
/// Chrome counts microseconds since the year 1601.
const CHROME_EPOCH: i64 = 11_644_473_600_000;

/// A page someone was on, or keeps.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Place {
    pub url: String,
    pub title: String,
    pub visits: i64,
    /// In milliseconds since 1970. None for a bookmark nobody opened yet.
    pub last_visit: Option<i64>,
    pub bookmarked: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Bookmark {
    pub url: String,
    pub title: String,
    /// The folder it is in, such as "Work / Clients".
    #[serde(default)]
    pub folder: String,
    /// As a data address, which a file with bookmarks brings along.
    #[serde(default, skip_serializing)]
    pub icon: Option<String>,
}

/// How much came over from another browser.
#[derive(Debug, Default, PartialEq, Serialize)]
pub struct Imported {
    pub bookmarks: usize,
    pub pages: usize,
}

pub struct Places {
    db: Mutex<Connection>,
    /// What each open page showed last, so that only a new address counts as a visit.
    shown: Mutex<HashMap<String, (String, String)>>,
}

impl Places {
    pub(crate) fn open() -> Self {
        let at = nb_core::nb_home_dir().join("browser-places.db");
        let open = || {
            let db = Connection::open(&at)?;
            #[cfg(unix)]
            std::fs::set_permissions(&at, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
            Self::prepare(db)
        };
        open().unwrap_or_else(|e| {
            tracing::warn!("the browser's history can't be kept in {}: {e:#}", at.display());
            Self::prepare(Connection::open_in_memory().expect("a database in memory")).expect("its tables")
        })
    }

    fn prepare(db: Connection) -> Result<Self> {
        db.busy_timeout(Duration::from_secs(5))?;
        // What someone deletes from their history is really gone. A write-ahead log would keep it for a while.
        db.pragma_update(None, "secure_delete", true)?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS visited (account TEXT NOT NULL, url TEXT NOT NULL, site TEXT NOT NULL, title TEXT NOT NULL, visits INTEGER NOT NULL, last INTEGER NOT NULL, PRIMARY KEY (account, url));
             CREATE INDEX IF NOT EXISTS visited_last ON visited (account, last);
             CREATE TABLE IF NOT EXISTS kept (id INTEGER PRIMARY KEY, url TEXT NOT NULL UNIQUE, site TEXT NOT NULL, title TEXT NOT NULL, folder TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS icons (site TEXT PRIMARY KEY, kind TEXT NOT NULL, picture BLOB NOT NULL);",
        )?;
        db.execute("DELETE FROM visited WHERE last < ?1", [now() - REMEMBERED_FOR])?;
        Ok(Self { db: Mutex::new(db), shown: Mutex::default() })
    }

    fn db(&self) -> MutexGuard<'_, Connection> {
        self.db.lock().expect("places lock")
    }

    /// A page of a person shows this now. Whoever looks says so again and again.
    pub(crate) fn shows(&self, account: &str, session: &str, url: &str, title: &str) {
        // Someone typed a secret, and the page put it into its address.
        if url.contains('•') {
            return;
        }
        let Some(site) = site_of(url) else { return };
        let shows = (url.to_string(), title.to_string());
        let before = self.shown.lock().expect("shown lock").insert(session.into(), shows.clone());
        if before.as_ref() == Some(&shows) {
            return;
        }
        let visits = i64::from(before.is_none_or(|(url, _)| url != shows.0));
        let noted = self.db().execute(
            "INSERT INTO visited VALUES (?1, ?2, ?3, ?4, 1, ?5) ON CONFLICT DO UPDATE SET
             title = iif(excluded.title = '', title, excluded.title), visits = visits + ?6, last = excluded.last",
            params![account, url, site, cut(title), now(), visits],
        );
        if let Err(e) = noted {
            tracing::warn!("a visit was not kept: {e}");
        }
    }

    /// What someone who types this may mean, the best first. For nothing typed: the sites they use most, one page each.
    pub fn suggest(&self, account: &str, typed: &str, at_most: usize) -> Result<Vec<Place>> {
        let typed = typed.trim().to_lowercase();
        let mut found = self.find(account, &typed, None, 2000)?;
        let begins = short(&typed);
        let now = now();
        let worth = |place: &Place| {
            let days = place.last_visit.map_or(0, |last| (now - last).max(0) / DAY) as f64;
            place.visits.min(200) as f64 / (1.0 + days / 14.0) + if place.bookmarked { 5.0 } else { 0.0 }
        };
        let rank = |place: &Place| (!begins.is_empty() && short(&place.url.to_lowercase()).starts_with(begins), worth(place));
        found.sort_by(|a, b| rank(b).partial_cmp(&rank(a)).expect("no rank is NaN"));
        if typed.is_empty() {
            let mut sites = HashSet::new();
            found.retain(|place| place.visits > 0 && sites.insert(site_of(&place.url)));
        }
        found.truncate(at_most);
        Ok(found)
    }

    /// The pages someone was on, the newest first, from before this moment.
    pub fn history(&self, account: &str, typed: &str, before: Option<i64>) -> Result<Vec<Place>> {
        let mut found = self.find(account, typed, Some(before.unwrap_or(i64::MAX)), 200)?;
        found.retain(|place| place.visits > 0);
        Ok(found)
    }

    /// The pages with all of these words in their name or address. With `before` only visited ones.
    fn find(&self, account: &str, typed: &str, before: Option<i64>, at_most: usize) -> Result<Vec<Place>> {
        let words: Vec<String> = typed
            .split_whitespace()
            .take(8)
            .map(|word| format!("%{}%", word.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")))
            .collect();
        let has_all = "AND (url || ' ' || title) LIKE ? ESCAPE '\\' ".repeat(words.len());
        let sql = format!(
            "SELECT url, title, visits, last, kept FROM (
                 SELECT v.url, coalesce(k.title, v.title) AS title, v.visits, v.last, k.url IS NOT NULL AS kept
                 FROM visited v LEFT JOIN kept k ON k.url = v.url WHERE v.account = ? AND v.last < ?
                 UNION ALL SELECT url, title, 0, NULL, 1 FROM kept WHERE ? AND url NOT IN (SELECT url FROM visited WHERE account = ?)
             ) WHERE 1 {has_all} ORDER BY last DESC LIMIT ?"
        );
        let (latest, also_kept) = (before.unwrap_or(i64::MAX), before.is_none());
        let mut given: Vec<&dyn rusqlite::ToSql> = vec![&account, &latest, &also_kept, &account];
        given.extend(words.iter().map(|word| word as &dyn rusqlite::ToSql));
        given.push(&at_most);
        let read = |row: &Row| {
            Ok(Place { url: row.get(0)?, title: row.get(1)?, visits: row.get(2)?, last_visit: row.get(3)?, bookmarked: row.get(4)? })
        };
        Ok(self.db().prepare_cached(&sql)?.query_map(&given[..], read)?.collect::<Result<_, _>>()?)
    }

    /// Forgets that someone was on this page, or on any.
    pub fn forget(&self, account: &str, url: Option<&str>) -> Result<()> {
        let db = self.db();
        db.execute("DELETE FROM visited WHERE account = ?1 AND (?2 IS NULL OR url = ?2)", params![account, url])?;
        db.execute("DELETE FROM icons WHERE site NOT IN (SELECT site FROM visited UNION SELECT site FROM kept)", [])?;
        Ok(())
    }

    pub fn bookmarks(&self) -> Result<Vec<Bookmark>> {
        let read = |row: &Row| Ok(Bookmark { url: row.get(0)?, title: row.get(1)?, folder: row.get(2)?, icon: None });
        Ok(self.db().prepare_cached("SELECT url, title, folder FROM kept ORDER BY id")?.query_map([], read)?.collect::<Result<_, _>>()?)
    }

    /// Keeps these pages. One that is kept already gets this name and folder. Says how many were new.
    pub fn keep(&self, bookmarks: &[Bookmark]) -> Result<usize> {
        let mut db = self.db();
        let all = db.transaction()?;
        let before: usize = all.query_row("SELECT count(*) FROM kept", [], |row| row.get(0))?;
        for Bookmark { url, title, folder, icon } in bookmarks {
            let Some(site) = site_of(url) else { continue };
            all.prepare_cached(
                "INSERT INTO kept (url, site, title, folder) VALUES (?1, ?2, ?3, ?4) ON CONFLICT (url) DO UPDATE SET title = excluded.title, folder = excluded.folder",
            )?
            .execute(params![url, site, cut(if title.trim().is_empty() { short(url) } else { title }), cut(folder)])?;
            let picture = icon.as_deref().and_then(|icon| icon.strip_prefix("data:image/png;base64,"));
            if let Some(picture) = picture.and_then(|picture| base64::engine::general_purpose::STANDARD.decode(picture).ok()) {
                keep_icon(&all, &site, "image/png", &picture)?;
            }
        }
        let after: usize = all.query_row("SELECT count(*) FROM kept", [], |row| row.get(0))?;
        all.commit()?;
        Ok(after - before)
    }

    pub fn unkeep(&self, url: &str) -> Result<()> {
        self.db().execute("DELETE FROM kept WHERE url = ?1", [url])?;
        Ok(())
    }

    /// Remembers the picture of a site, for when none of its pages is open.
    pub(crate) fn keep_icon_of(&self, url: &str, kind: &str, picture: &[u8]) {
        if let Some(site) = site_of(url)
            && let Err(e) = keep_icon(&self.db(), &site, kind, picture)
        {
            tracing::warn!("an icon was not kept: {e}");
        }
    }

    pub fn icon_of(&self, url: &str) -> Result<Option<(String, Vec<u8>)>> {
        let read = |row: &Row| Ok((row.get(0)?, row.get(1)?));
        Ok(self.db().query_row("SELECT kind, picture FROM icons WHERE site = ?1", [site_of(url)], read).optional()?)
    }

    /// Takes over what a profile of Chrome in this folder has: its bookmarks, its history and their icons. It only reads,
    /// and Chrome may be open.
    pub fn import(&self, from: &Path, account: &str) -> Result<Imported> {
        let read = std::fs::read(from.join("Bookmarks"));
        if read.as_ref().is_err_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied) {
            bail!("This computer doesn't let NB Code read Chrome's files. In Chrome, export your bookmarks to a file and choose it here");
        }
        let mut bookmarks = Vec::new();
        if let Ok(text) = read {
            let all: Value = serde_json::from_slice(&text).context("Chrome's bookmarks can't be read")?;
            for root in ["bookmark_bar", "other", "synced"] {
                collect(&all["roots"][root], "", &mut bookmarks);
            }
        }
        let new = self.keep(&bookmarks)?;

        let mut visited: Vec<(String, String, i64, i64)> = Vec::new();
        if from.join("History").exists() {
            let theirs = open_theirs(&from.join("History"))?;
            let mut ask = theirs.prepare(
                "SELECT url, title, visit_count, last_visit_time / 1000 - ?1 AS last FROM urls WHERE hidden = 0 AND title <> '' AND last > ?2 ORDER BY last DESC LIMIT 20000",
            )?;
            let read = |row: &Row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?));
            visited = ask
                .query_map([CHROME_EPOCH, now() - REMEMBERED_FOR], read)?
                .collect::<Result<_, _>>()
                .context("Chrome's history can't be read")?;
        }
        let mut pages = 0;
        let mut sites: HashSet<String> = bookmarks.iter().filter_map(|one| site_of(&one.url)).collect();
        let mut db = self.db();
        let all = db.transaction()?;
        for (url, title, visits, last) in visited {
            let url = without_password(&url);
            let Some(site) = site_of(&url) else { continue };
            pages += all
                .prepare_cached(
                    "INSERT INTO visited VALUES (?1, ?2, ?3, ?4, max(?5, 1), ?6)
                     ON CONFLICT DO UPDATE SET visits = max(visits, excluded.visits), last = max(last, excluded.last)",
                )?
                .execute(params![account, url, site, cut(&title), visits, last])?;
            sites.insert(site);
        }
        // Without its pictures it is still a history.
        if let Err(e) = import_icons(&all, &from.join("Favicons"), &sites) {
            tracing::warn!("Chrome's icons were not taken over: {e:#}");
        }
        all.commit()?;
        Ok(Imported { bookmarks: new, pages })
    }
}

fn keep_icon(db: &Connection, site: &str, kind: &str, picture: &[u8]) -> rusqlite::Result<()> {
    if picture.len() <= LARGEST_ICON {
        db.prepare_cached("INSERT OR REPLACE INTO icons VALUES (?1, ?2, ?3)")?.execute(params![site, kind, picture])?;
    }
    Ok(())
}

/// Chrome locks its databases for as long as it is open, and only this way of reading doesn't ask for the lock.
pub(crate) fn open_theirs(at: &Path) -> Result<Connection> {
    let mut address = Url::from_file_path(at).ok().context("This is no folder of Chrome")?;
    address.set_query(Some("immutable=1"));
    Ok(Connection::open_with_flags(address.as_str(), OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI)?)
}

fn import_icons(to: &Connection, from: &Path, sites: &HashSet<String>) -> Result<()> {
    let theirs = open_theirs(from)?;
    let mut ask = theirs.prepare(
        "SELECT m.page_url, b.id FROM icon_mapping m JOIN favicon_bitmaps b ON b.icon_id = m.icon_id WHERE b.width BETWEEN 16 AND 64 ORDER BY b.width DESC",
    )?;
    let mut of: HashMap<String, i64> = HashMap::new();
    for row in ask.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get(1)?)))? {
        let (url, id) = row?;
        if let Some(site) = site_of(&url).filter(|site| sites.contains(site)) {
            of.entry(site).or_insert(id);
        }
    }
    for (site, id) in of {
        let picture: Vec<u8> = theirs.query_row("SELECT image_data FROM favicon_bitmaps WHERE id = ?1", [id], |row| row.get(0))?;
        keep_icon(to, &site, "image/png", &picture)?;
    }
    Ok(())
}

/// The bookmarks in a folder of Chrome, with the names of the folders they are in.
fn collect(folder: &Value, path: &str, into: &mut Vec<Bookmark>) {
    for one in folder["children"].as_array().into_iter().flatten() {
        let name = one["name"].as_str().unwrap_or_default();
        match one["url"].as_str() {
            Some(url) => into.push(Bookmark { url: url.into(), title: name.into(), folder: path.into(), icon: None }),
            None => collect(one, &if path.is_empty() { name.to_string() } else { format!("{path} / {name}") }, into),
        }
    }
}

/// Addresses as anyone may see them and as they are kept. Someone can type a name and a password into one, and Chrome says
/// them again: in its list of the pages, when a page arrives, and with each request and message.
pub(crate) fn without_password(text: &str) -> String {
    let (mut bare, mut rest) = (String::with_capacity(text.len()), text);
    while let Some(at) = rest.find("://") {
        let (before, address) = rest.split_at(at + 3);
        let ends = |c: char| c.is_whitespace() || "/?#\\\"`<>".contains(c);
        let host = address[..address.find(ends).unwrap_or(address.len())].rfind('@').map_or(0, |at| at + 1);
        bare.push_str(before);
        rest = &address[host..];
    }
    bare + rest
}

fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn cut(name: &str) -> String {
    name.trim().chars().take(LONGEST_NAME).collect()
}

/// The website of an address, for those that are remembered at all.
fn site_of(url: &str) -> Option<String> {
    if url.len() > LONGEST_ADDRESS || !(url.starts_with("https://") || url.starts_with("http://")) {
        return None;
    }
    Some(Url::parse(url).ok()?.origin().ascii_serialization())
}

/// An address as people type it.
fn short(url: &str) -> &str {
    let url = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://")).unwrap_or(url);
    url.strip_prefix("www.").unwrap_or(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn places() -> Places {
        Places::prepare(Connection::open_in_memory().unwrap()).unwrap()
    }

    fn addresses(found: Vec<Place>) -> Vec<String> {
        found.into_iter().map(|place| place.url).collect()
    }

    fn bookmark(url: &str, title: &str, folder: &str) -> Bookmark {
        Bookmark { url: url.into(), title: title.into(), folder: folder.into(), icon: None }
    }

    #[test]
    fn an_address_is_kept_without_the_password_in_it() {
        for (url, bare) in [
            ("https://admin:p%40ss@router.example/a?b=c@d#e", "https://router.example/a?b=c@d#e"),
            ("http://admin@192.168.1.1:8080/", "http://192.168.1.1:8080/"),
            ("http://:secret@router/", "http://router/"),
        ] {
            assert_eq!(without_password(url), bare);
        }
        let said = "Error: no\n    at https://ada:x(1)'@a.example/app.js:3:7 (http://b:c@b.example)";
        assert_eq!(without_password(said), "Error: no\n    at https://a.example/app.js:3:7 (http://b.example)");
        for same in
            ["https://shop.example/@me?to=me@example.com", "https://shop.example", "about:blank", "mailto:me@example.com", "://", ""]
        {
            assert_eq!(without_password(same), same);
        }
    }

    #[test]
    fn a_visit_counts_once_however_often_someone_looks() {
        let places = places();
        for title in ["", "Shop", "Shop", "Shop (1)"] {
            places.shows("work", "a", "https://shop.example/", title);
        }
        places.shows("work", "a", "https://shop.example/lamp", "Lamp");
        places.shows("work", "a", "https://shop.example/", "Shop");
        places.shows("work", "b", "about:blank", "");
        let found = places.history("work", "", None).unwrap();
        assert_eq!(found.iter().map(|one| (one.title.as_str(), one.visits)).collect::<Vec<_>>(), [("Shop", 2), ("Lamp", 1)]);
        assert!(places.history("home", "", None).unwrap().is_empty(), "each account has its own");
        assert!(places.history("work", "", found[1].last_visit).unwrap().is_empty(), "the next part begins before the last one shown");
    }

    #[test]
    fn what_someone_types_finds_the_page_they_mean() {
        let places = places();
        for n in 0..9 {
            places.shows("work", "a", &format!("https://news.example/{n}"), "All about git and lamps");
        }
        places.shows("work", "a", "https://www.github.example/", "Code");
        places.keep(&[bookmark("https://later.example/100%25", "Git, but later", "")]).unwrap();
        let found = addresses(places.suggest("work", "GIT", 3).unwrap());
        assert_eq!(found[0], "https://www.github.example/", "an address that begins with it");
        assert_eq!(found[1], "https://later.example/100%25", "then what they keep");
        assert_eq!(addresses(places.suggest("work", "lamps 7", 3).unwrap()), ["https://news.example/7"], "every word counts");
        assert_eq!(addresses(places.suggest("work", "0%", 3).unwrap()), ["https://later.example/100%25"], "a % is only a %");
        assert_eq!(addresses(places.suggest("work", "", 8).unwrap()).len(), 2, "one page of each site they use");
    }

    #[test]
    fn what_is_deleted_is_gone_and_bookmarks_stay() {
        let places = places();
        places.shows("work", "a", "https://shop.example/", "Shop");
        places.shows("work", "a", "https://news.example/", "News");
        places.keep_icon_of("https://shop.example/", "image/png", b"shop");
        places.keep_icon_of("https://news.example/", "image/png", b"news");
        places.keep_icon_of("https://news.example/", "image/png", &[0; LARGEST_ICON + 1]);
        assert_eq!(
            places.keep(&[bookmark("https://news.example/", "Mine", "Daily"), bookmark("javascript:alert(1)", "No", "")]).unwrap(),
            1
        );
        assert_eq!(places.keep(&[bookmark("https://news.example/", "My news", "Daily")]).unwrap(), 0, "it is there already");
        assert_eq!(places.bookmarks().unwrap(), [bookmark("https://news.example/", "My news", "Daily")]);
        places.forget("work", None).unwrap();
        assert!(places.history("work", "", None).unwrap().is_empty());
        assert_eq!(places.icon_of("https://shop.example/lamp").unwrap(), None);
        assert_eq!(places.icon_of("https://news.example/today").unwrap(), Some(("image/png".into(), b"news".to_vec())));
        places.unkeep("https://news.example/").unwrap();
        assert!(places.bookmarks().unwrap().is_empty());
    }

    #[test]
    fn everything_comes_over_from_chrome_while_it_is_open() {
        let chrome = std::env::temp_dir().join(format!("nb places #{}", std::process::id()));
        std::fs::create_dir_all(&chrome).unwrap();
        let bookmarks = r#"{"roots": {"bookmark_bar": {"children": [
            {"type": "url", "name": "Shop", "url": "https://shop.example/"},
            {"type": "folder", "name": "Work", "children": [{"type": "folder", "name": "Clients", "children": [{"type": "url", "name": "Ada", "url": "https://ada.example/"}]}]}
        ]}, "other": {"children": [{"type": "url", "name": "A script", "url": "javascript:void 0"}]}}}"#;
        std::fs::write(chrome.join("Bookmarks"), bookmarks).unwrap();
        let theirs = |name: &str, sql: &str| {
            let _ = std::fs::remove_file(chrome.join(name));
            let db = Connection::open(chrome.join(name)).unwrap();
            db.execute_batch(sql).unwrap();
            db.execute_batch("PRAGMA locking_mode = EXCLUSIVE; BEGIN EXCLUSIVE;").unwrap();
            db
        };
        let at = |ago: i64| (now() - ago + CHROME_EPOCH) * 1000;
        let history = theirs(
            "History",
            &format!(
                "CREATE TABLE urls (id INTEGER PRIMARY KEY, url TEXT, title TEXT, visit_count INTEGER, typed_count INTEGER, last_visit_time INTEGER, hidden INTEGER);
                 INSERT INTO urls VALUES (1, 'https://ada:secret@shop.example/', 'Shop', 12, 3, {}, 0), (2, 'https://old.example/', 'Old', 1, 0, {}, 0), (3, 'https://frame.example/', 'Frame', 1, 0, {}, 1);",
                at(DAY), at(REMEMBERED_FOR + DAY), at(DAY),
            ),
        );
        let icons = theirs(
            "Favicons",
            "CREATE TABLE icon_mapping (id INTEGER PRIMARY KEY, page_url TEXT, icon_id INTEGER);
             CREATE TABLE favicon_bitmaps (id INTEGER PRIMARY KEY, icon_id INTEGER, image_data BLOB, width INTEGER);
             INSERT INTO icon_mapping VALUES (1, 'https://ada.example/about', 7), (2, 'https://elsewhere.example/', 7);
             INSERT INTO favicon_bitmaps VALUES (1, 7, x'01', 16), (2, 7, x'02', 32), (3, 7, x'03', 256);",
        );
        let places = places();
        let came = places.import(&chrome, "work").unwrap();
        drop((history, icons));
        std::fs::remove_dir_all(&chrome).unwrap();
        assert_eq!(came, Imported { bookmarks: 2, pages: 1 });
        assert_eq!(
            places.bookmarks().unwrap(),
            [bookmark("https://shop.example/", "Shop", ""), bookmark("https://ada.example/", "Ada", "Work / Clients")]
        );
        let visited = places.history("work", "", None).unwrap();
        assert_eq!((visited.len(), visited[0].visits, visited[0].bookmarked), (1, 12, true));
        assert!((now() - DAY - visited[0].last_visit.unwrap()).abs() < 60_000);
        assert_eq!(places.icon_of("https://ada.example/").unwrap(), Some(("image/png".into(), vec![2])));
        assert_eq!(places.icon_of("https://elsewhere.example/").unwrap(), None, "of no page that came over");
    }
}
