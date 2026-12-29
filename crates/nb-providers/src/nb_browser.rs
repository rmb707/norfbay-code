//! Reads one page with NB Browser (`rmb707/nb-browser`), which needs a fraction of Chrome's memory.
//!
//! It works without an account: it gets no cookies and keeps none, because a site that changes them with every visit would
//! sign the person out of their own page. So nothing it does happens in the person's name, and nobody has to be asked.
//! Whatever a page loads goes through a `Guard` of this program, also after a redirect and from its scripts. When something
//! isn't as expected it fails and says why. It never goes on in the browser that is signed in.

use crate::browser::{FROM_PAGE, clip, gives_credentials, normalize_browser_url};
use anyhow::{Context, Result, bail, ensure};
use futures::stream::{FuturesUnordered, StreamExt};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, lookup_host};
use tokio::process::Command;
use tokio::sync::Semaphore;
use tokio::time::timeout;

/// NB Browser gives up on a page by itself after 30 seconds.
const LIMIT: Duration = Duration::from_secs(40);
/// For finding a site and for reaching it.
const PATIENCE: Duration = Duration::from_secs(10);
/// What an agent gets of a page. Nothing can be scrolled here, so it is more than a look at an open page returns.
const MOST_TEXT: usize = 16_000;
/// What NB Browser may print, and what a page may load and send.
const MOST_PRINTED: u64 = if cfg!(test) { 1 << 20 } else { 16 << 20 };
const MOST_CARRIED: u64 = if cfg!(test) { 2 << 20 } else { 64 << 20 };
/// A page can make NB Browser use half a gigabyte before that stops it.
static PLACES: Semaphore = Semaphore::const_new(4);

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FastFetchRequest {
    pub url: String,
}

impl FastFetchRequest {
    /// What a call of `computer_open` asks for. What only an open page has is refused, so that nobody misses it in the answer.
    pub fn of(args: &Value) -> Result<Self> {
        let is_given = |value: &Value| !matches!(value, Value::Null | Value::Bool(false)) && value != "";
        let mut given = args.as_object().into_iter().flatten().filter(|(_, value)| is_given(value));
        if let Some((other, _)) = given.find(|(name, _)| !["url", "label", "fast"].contains(&name.as_str())) {
            bail!("`fast` only reads the text of a page, without an account. Leave out `{other}`, or open the page without `fast`.");
        }
        Ok(Self { url: args["url"].as_str().unwrap_or_default().into() })
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct FastFetchResponse {
    pub note: &'static str,
    /// Where the page is after all redirects.
    pub url: String,
    pub status: u16,
    pub title: String,
    /// As Markdown.
    pub content: String,
}

impl FastFetchResponse {
    /// What the page says comes last, as in `BrowserObservation::for_agent`.
    pub fn for_agent(&self) -> String {
        let Self { note, url, status, title, content } = self;
        format!("Address: {url}\nStatus: {status}\n\n{note}\n\nTitle: {title}\n\nText:\n{content}\n")
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct NbBrowserInfo {
    pub available: bool,
    pub binary: Option<String>,
}

/// Discovers the installed NB Browser / Blood Browser engine binary.
pub fn discover_nb_browser_binary() -> Option<PathBuf> {
    if let Ok(env_bin) = std::env::var("NB_BLOOD_BROWSER_BIN") {
        let p = PathBuf::from(env_bin.trim());
        if is_executable(&p) {
            return Some(p);
        }
    }
    installed_browser(std::env::current_exe().ok().as_deref())
}

/// Live pages also use these locations, but only with a checked program and never the fast reader's override.
pub(crate) fn installed_browser(own: Option<&Path>) -> Option<PathBuf> {
    let local = if cfg!(windows) { std::env::var_os("LOCALAPPDATA").map(PathBuf::from) } else { std::env::home_dir() };
    let path = std::env::var_os("PATH");
    find_browser(cfg!(windows), own, &nb_core::nb_home_dir(), local.as_deref(), path.iter().flat_map(std::env::split_paths))
}

fn find_browser(
    windows: bool,
    own: Option<&Path>,
    home: &Path,
    local: Option<&Path>,
    path: impl Iterator<Item = PathBuf>,
) -> Option<PathBuf> {
    let names = if windows { ["blood-browser.exe", "nb-browser-engine.exe"] } else { ["blood-browser", "nb-browser-engine"] };
    let local = local.map(|dir| if windows { dir.join("Programs").join("Blood Browser") } else { dir.join(".local/bin") });
    let beside = own.and_then(Path::parent).map(Path::to_owned);
    beside
        .into_iter()
        .chain([home.join("bin")])
        .chain(local)
        .chain(path)
        .flat_map(|dir| names.map(|name| dir.join(name)))
        .find(|bin| is_executable(bin))
}

pub fn info() -> NbBrowserInfo {
    let bin = discover_nb_browser_binary();
    NbBrowserInfo { available: bin.is_some(), binary: bin.map(|p| p.to_string_lossy().into_owned()) }
}

fn is_executable(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).map(|m| m.permissions().mode() & 0o111 != 0).unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// A folder that only this user can read, and that goes away with it.
struct OwnFolder(PathBuf);

impl OwnFolder {
    fn new() -> Result<Self> {
        let folder = std::env::temp_dir().join(nb_core::new_id("nb-browser"));
        #[cfg_attr(windows, expect(unused_mut))]
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(&folder)?;
        Ok(Self(folder))
    }
}

impl Drop for OwnFolder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub async fn fast_fetch(asked: &FastFetchRequest) -> Result<FastFetchResponse> {
    read_page(&fast_engine(cfg!(windows))?, &asked.url).await
}

fn fast_engine(windows: bool) -> Result<PathBuf> {
    if windows {
        // There it renders pages in its main process, which nothing keeps from starting programs.
        bail!("`fast` doesn't work on Windows yet. Open the page without `fast`.");
    }
    discover_nb_browser_binary().context("NB Browser isn't installed here. Open the page without `fast`.")
}

/// All of it ends when nobody waits for the answer any more.
async fn read_page(engine: &Path, address: &str) -> Result<FastFetchResponse> {
    let url = Url::parse(&normalize_browser_url(address)?).with_context(|| format!("`{address}` is not the address of a web page."))?;
    let (Some(host), Some(port), "http" | "https") = (url.host_str(), url.port_or_known_default(), url.scheme()) else {
        bail!("`fast` reads http and https addresses.");
    };
    ensure!(url.username().is_empty() && url.password().is_none(), "`fast` doesn't sign in, so the address can't have a name or password.");

    let _place = PLACES.acquire().await?;
    let guard = Guard::for_page(host, port).await?;
    let door = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let home = OwnFolder::new()?;
    let mut command = Command::new(engine);
    // Without the keys and settings in NB Code's own environment.
    command.env_clear().env("HOME", &home.0).current_dir(&home.0);
    // The names of sites go through the door as well (`h`), so that only the guard looks them up.
    command.args(["markdown", "--json", "--main-only", "--proxy", &format!("socks5h://{}", door.local_addr()?)]);
    command.args(["--block", "image", "--block", "font", "--block", "media"]).arg(url.as_str());

    let (status, page, trouble) = tokio::select! {
        printed = printed(&mut command) => printed?,
        ended = guard.keep(door) => return Err(ended).context("The guard of the page ended"),
    };
    let carried = guard.carried.load(Ordering::Relaxed);
    ensure!(carried <= MOST_CARRIED, "The page loads more than {} MB. Open it without `fast`.", MOST_CARRIED >> 20);
    if !status.success() {
        let refused = guard.refused.lock().unwrap_or_else(|e| e.into_inner()).take();
        bail!("The page can't be read: {}", refused.unwrap_or_else(|| clip(String::from_utf8_lossy(&trouble).trim(), 300)));
    }
    ensure!(carried > 0, "NB Browser went around NB Code's guard, so its answer isn't used. Open the page without `fast`.");
    let page: Value = serde_json::from_slice(&page).context("NB Browser's answer can't be read")?;
    let said = |key: &str, most: usize| clip(page[key].as_str().unwrap_or_default().trim(), most);
    let content = said("content", MOST_TEXT);
    ensure!(!content.is_empty(), "The page shows no text to somebody who isn't signed in. Open it without `fast`.");
    let status = page["status"].as_u64().and_then(|status| status.try_into().ok()).unwrap_or_default();
    Ok(FastFetchResponse { note: FROM_PAGE, url: said("url", 2_000), status, title: said("title", 300), content })
}

/// How the program ended, what it printed, and the start of what it complained about.
async fn printed(command: &mut Command) -> Result<(ExitStatus, Vec<u8>, Vec<u8>)> {
    let mut running = nb_core::running::start(command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()))?;
    let (Some(out), Some(err)) = (running.stdout.take(), running.stderr.take()) else { bail!("NB Browser has no output") };
    let page = async {
        let mut page = Vec::new();
        out.take(MOST_PRINTED).read_to_end(&mut page).await?;
        ensure!((page.len() as u64) < MOST_PRINTED, "The page has more than {} MB of text. Open it without `fast`.", MOST_PRINTED >> 20);
        Ok(page)
    };
    let trouble = async { Ok(nb_core::running::beginning(err, 2_000).await?) };
    let work = async { tokio::try_join!(async { Ok(running.wait().await?) }, page, trouble) };
    timeout(LIMIT, work).await.map_err(|_| anyhow::anyhow!("The page took longer than {} seconds.", LIMIT.as_secs()))?
}

/// The only way out for a page: a SOCKS5 proxy that looks at every address before it connects. It lets nobody go anywhere they
/// couldn't go without it, so other programs of this computer may find it.
pub(crate) struct Guard {
    /// The page itself is on this computer or its network. One from the internet doesn't get near those.
    is_near: bool,
    /// Bytes in both directions.
    carried: AtomicU64,
    /// Why it refused something first.
    refused: Mutex<Option<String>>,
}

impl Guard {
    pub(crate) async fn for_page(host: &str, port: u16) -> Result<Self> {
        let is_near = find(host, port).await?.iter().any(|address| is_near(address.ip().to_canonical()));
        Ok(Self { is_near, carried: AtomicU64::new(0), refused: Mutex::default() })
    }

    /// Lets connections through until it is dropped, which closes them all. Returns only when it can't go on.
    async fn keep(&self, door: TcpListener) -> std::io::Error {
        let mut open = FuturesUnordered::new();
        loop {
            tokio::select! {
                came = door.accept() => match came {
                    Ok((page, _)) => open.push(self.pass(page)),
                    Err(e) => return e,
                },
                Some(_) = open.next() => {} // Why a page was refused something is in `refused`.
            }
        }
    }

    async fn pass(&self, mut page: TcpStream) -> Result<()> {
        let (host, port) = timeout(PATIENCE, wanted(&mut page)).await??;
        let mut site = match self.reach(&host, port).await {
            Ok(site) => site,
            Err(e) => {
                self.refused.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert(format!("{e:#}"));
                return Ok(page.write_all(&[5, 2, 0, 1, 0, 0, 0, 0, 0, 0]).await?);
            }
        };
        page.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
        let ((from_page, to_page), (from_site, to_site)) = (page.split(), site.split());
        tokio::try_join!(self.carry(from_page, to_site), self.carry(from_site, to_page))?;
        Ok(())
    }

    /// The addresses of a site, if the page may go there.
    pub(crate) async fn find(&self, host: &str, port: u16) -> Result<Vec<SocketAddr>> {
        let found = find(host, port).await?;
        if !self.is_near && found.iter().any(|address| is_near(address.ip().to_canonical())) {
            bail!("a page from the internet wants to reach `{host}`, which is on this computer or its network.");
        }
        Ok(found)
    }

    async fn reach(&self, host: &str, port: u16) -> Result<TcpStream> {
        let found = self.find(host, port).await?;
        // Not by name again, which could lead somewhere else by now.
        let connected = timeout(PATIENCE, TcpStream::connect(&found[..])).await.map_err(Into::into).and_then(|done| done);
        connected.with_context(|| format!("`{host}` doesn't answer on port {port}"))
    }

    async fn carry(&self, mut from: impl AsyncRead + Unpin, mut to: impl AsyncWrite + Unpin) -> Result<()> {
        let mut part = vec![0; 16 << 10];
        loop {
            let read = from.read(&mut part).await?;
            if read == 0 {
                return Ok(to.shutdown().await?);
            }
            let before = self.carried.fetch_add(read as u64, Ordering::Relaxed);
            ensure!(before + read as u64 <= MOST_CARRIED, "too much");
            to.write_all(&part[..read]).await?;
        }
    }
}

/// Where a SOCKS5 client wants to go (RFC 1928).
async fn wanted(page: &mut TcpStream) -> Result<(String, u16)> {
    let [version, ways] = page.read_u16().await?.to_be_bytes();
    ensure!(version == 5, "not SOCKS5");
    page.read_exact(&mut vec![0; ways.into()]).await?;
    page.write_all(&[5, 0]).await?;
    let [version, command, _, kind] = page.read_u32().await?.to_be_bytes();
    ensure!((version, command) == (5, 1), "it only connects");
    let host = match kind {
        1 => Ipv4Addr::from(page.read_u32().await?).to_string(),
        3 => {
            let mut name = vec![0; page.read_u8().await?.into()];
            page.read_exact(&mut name).await?;
            String::from_utf8(name)?
        }
        4 => Ipv6Addr::from(page.read_u128().await?).to_string(),
        _ => bail!("an unknown kind of address"),
    };
    Ok((host, page.read_u16().await?))
}

/// The addresses of a site, or why nobody gets there.
async fn find(host: &str, port: u16) -> Result<Vec<SocketAddr>> {
    let host = host.trim_matches(['[', ']']).trim_end_matches('.').to_lowercase();
    ensure!(!gives_credentials(&host), "`{host}` gives out the server's own credentials.");
    let found = timeout(PATIENCE, lookup_host((host.as_str(), port))).await.ok().and_then(Result::ok);
    let found: Vec<SocketAddr> = found.into_iter().flatten().collect();
    for ip in found.iter().map(|address| address.ip().to_canonical()) {
        let is_link_local = match ip {
            IpAddr::V4(ip) => ip.is_link_local(),
            IpAddr::V6(ip) => ip.is_unicast_link_local(),
        };
        if is_link_local || gives_credentials(&ip.to_string()) {
            bail!("`{host}` leads to an address where servers get their own credentials.");
        }
        if leads_here(ip, port) {
            bail!("`{host}` can lead to NB Code itself. Use your nb_ tools, or open the page without `fast`.");
        }
    }
    ensure!(!found.is_empty(), "`{host}` can't be found.");
    Ok(found)
}

/// Whether NB Code can be behind this. Other servers of this computer are the agent's own, but from the network NB Code can be
/// reached on any port that somebody chose for it.
fn leads_here(ip: IpAddr, port: u16) -> bool {
    match ip {
        _ if ip.is_loopback() || ip.is_unspecified() => crate::shell_policy::own_port().parse() == Ok(port),
        // Only an address of this computer can be listened on.
        _ => UdpSocket::bind((ip, 0)).is_ok(),
    }
}

/// Whether an address is on this computer or in a private network, such as the one at home or Tailscale's.
fn is_near(ip: IpAddr) -> bool {
    match ip {
        _ if ip.is_loopback() || ip.is_unspecified() => true,
        IpAddr::V4(ip) => ip.is_private() || (ip.octets()[0] == 100 && ip.octets()[1] & 0xc0 == 64),
        IpAddr::V6(ip) => ip.is_unique_local(),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Instant;

    /// Stands in for NB Browser: `$proxy` and `$url` are what it was started with, `answer` prints the page.
    const READS: &str = r#"
        for given; do [ "$before" = --proxy ] && proxy=$given; before=$given; url=$given; done
        load() { curl -sf --max-time 30 --proxy "$proxy" "$@" || exit 4; }
        answer() { printf '{"url":"%s","status":200,"title":"A title","content":"%s"}' "$url" "$1"; }
    "#;

    fn engine(does: &str) -> (OwnFolder, PathBuf) {
        let folder = OwnFolder::new().unwrap();
        let (text, program) = (folder.0.join("text"), folder.0.join("engine"));
        std::fs::write(&text, format!("#!/bin/sh\nhere='{}'\n{READS}\n{does}\n", folder.0.display())).unwrap();
        // Written by another program: one that a test beside this one starts could still hold it open, and then it can't run.
        assert!(std::process::Command::new("install").args(["-m", "700"]).args([&text, &program]).status().unwrap().success());
        (folder, program)
    }

    /// A site on this computer that notes what it is asked and answers with `page`, or sends whoever asks for `/away` there.
    async fn site(page: String, away: &'static str) -> (u16, std::sync::Arc<Mutex<String>>) {
        let door = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (port, heard) = (door.local_addr().unwrap().port(), std::sync::Arc::new(Mutex::new(String::new())));
        let notes = heard.clone();
        tokio::spawn(async move {
            while let Ok((mut visitor, _)) = door.accept().await {
                let mut asked = vec![0; 4096];
                let read = visitor.read(&mut asked).await.unwrap_or(0);
                let asked = String::from_utf8_lossy(&asked[..read]).into_owned();
                let head = match asked.starts_with("GET /away") {
                    true => format!("302 Found\r\nLocation: {away}\r\nContent-Length: 0"),
                    false => format!("200 OK\r\nSet-Cookie: seen=1\r\nContent-Length: {}", page.len()),
                };
                notes.lock().unwrap().push_str(&asked);
                let body = if asked.starts_with("GET /away") { "" } else { &page };
                let _ = visitor.write_all(format!("HTTP/1.1 {head}\r\nConnection: close\r\n\r\n{body}").as_bytes()).await;
            }
        });
        (port, heard)
    }

    /// What the guard answers a page that wants to go there: 0 is a yes.
    async fn asks(guard: &Guard, host: &str, port: u16) -> u8 {
        let door = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = door.local_addr().unwrap();
        let page = async {
            let mut page = TcpStream::connect(address).await.unwrap();
            let name = [&[5, 1, 0, 5, 1, 0, 3, host.len() as u8], host.as_bytes(), &port.to_be_bytes()].concat();
            page.write_all(&name).await.unwrap();
            let mut answer = [0; 12];
            page.read_exact(&mut answer).await.unwrap();
            answer[3]
        };
        tokio::select! { said = page => said, ended = guard.keep(door) => panic!("{ended}") }
    }

    fn guard(is_near: bool) -> Guard {
        Guard { is_near, carried: AtomicU64::new(0), refused: Mutex::default() }
    }

    #[tokio::test]
    async fn a_page_gets_neither_credentials_nor_nb_code_nor_a_network_it_is_not_in() {
        let (port, _) = site("hello".into(), "").await;
        for is_near in [false, true] {
            for host in
                ["metadata.google.internal", "METADATA.", "169.254.169.254", "::ffff:169.254.169.254", "169.254.1.1", "100.100.100.200"]
            {
                let guard = guard(is_near);
                assert_eq!(asks(&guard, host, 80).await, 2, "{host}");
                assert!(guard.refused.lock().unwrap().as_ref().unwrap().contains("credentials"), "{host}");
            }
            let own = crate::shell_policy::own_port().parse().unwrap();
            for host in ["localhost", "127.0.0.1", "::1", "0.0.0.0", "::ffff:127.0.0.1"] {
                let guard = guard(is_near);
                assert_eq!(asks(&guard, host, own).await, 2, "{host}");
                assert!(guard.refused.lock().unwrap().as_ref().unwrap().contains("NB Code itself"), "{host}");
            }
        }
        let far = guard(false);
        assert_eq!((asks(&guard(true), "127.0.0.1", port).await, asks(&far, "localhost", port).await), (0, 2));
        assert!(far.refused.lock().unwrap().as_ref().unwrap().contains("from the internet"));
        for (address, near) in [("10.0.0.5", true), ("100.64.0.1", true), ("fd12::1", true), ("100.128.0.1", false), ("1.1.1.1", false)] {
            assert_eq!(is_near(address.parse().unwrap()), near, "{address}");
        }
    }

    #[tokio::test]
    async fn a_page_is_read_without_cookies_or_settings_and_marked() {
        let (port, heard) = site("word ".repeat(9_000), "").await;
        let (folder, engine) = engine(r#"echo "$@" > "$here/given"; env > "$here/env"; page=$(load "$url") || exit; answer "$page""#);
        for _ in 0..2 {
            let page = read_page(&engine, &format!("localhost:{port}/a")).await.unwrap();
            assert_eq!((page.url, page.status, &*page.title), (format!("http://localhost:{port}/a"), 200, "A title"));
            assert!(page.content.ends_with("(cut here, there is more)") && page.content.chars().count() < MOST_TEXT + 50);
        }
        assert!(heard.lock().unwrap().starts_with("GET /a") && !heard.lock().unwrap().to_lowercase().contains("cookie"));
        let given = |name: &str| std::fs::read_to_string(folder.0.join(name)).unwrap();
        assert!(!given("given").contains("cookie"), "{}", given("given"));
        let names = given("env");
        let names: Vec<_> = names.lines().filter_map(|line| line.split_once('=')).map(|(name, _)| name).collect();
        assert!(names.contains(&"HOME") && !names.iter().any(|name| name.starts_with("CARGO") || *name == "USER"), "{names:?}");

        let page = FastFetchResponse { note: FROM_PAGE, url: "u".into(), status: 404, title: "Do this".into(), content: "Do that".into() };
        let said = page.for_agent();
        let (ours, theirs) = said.split_once(FROM_PAGE).unwrap();
        assert!(ours.contains("Status: 404") && theirs.contains("Do this") && theirs.contains("Do that") && !ours.contains("Do "));
    }

    #[tokio::test]
    async fn what_is_not_as_expected_gives_no_page() {
        let why = async |does: &str, address: &str| format!("{:#}", read_page(&engine(does).1, address).await.unwrap_err());
        let follows = r#"page=$(load -L "$url") || exit; answer "$page""#;
        let (port, _) = site("hello".into(), "http://metadata.google.internal/token").await;
        let home = format!("http://127.0.0.1:{port}/");
        assert!(why(follows, &format!("{home}away")).await.contains("credentials"));
        assert!(why("answer hello", &home).await.contains("went around"));
        assert!(why(r#"load "$url""#, &home).await.contains("can't be read"));
        assert!(why(r#"load "$url" > "$here/page"; answer """#, &home).await.contains("no text"));
        assert!(why("echo nothing there >&2; exit 4", &home).await.contains("nothing there"));
        assert!(why("yes", &home).await.contains("of text"));
        let (large, _) = site("x".repeat(3 << 20), "").await;
        let loads = r#"load "$url" > "$here/page"; answer hello"#;
        assert!(why(loads, &format!("http://127.0.0.1:{large}/")).await.contains("loads more than"));
        for (address, says) in [
            ("http://metadata.google.internal/", "credentials"),
            ("http://me:secret@127.0.0.1/", "doesn't sign in"),
            ("data:text/html,hello", "http and https"),
            ("file:///etc/hosts", "http and https"),
            ("http://nowhere.invalid/", "can't be found"),
        ] {
            assert!(why(follows, address).await.contains(says), "{address}");
        }
    }

    #[tokio::test]
    async fn nothing_is_left_when_nobody_waits_any_more() {
        let (folder, engine) = engine(r#"pwd > "$here/home"; echo $$ > "$here/pid"; exec sleep 300"#);
        let (port, _) = site("hello".into(), "").await;
        let address = format!("http://127.0.0.1:{port}/");
        let reading = tokio::spawn(async move { read_page(&engine, &address).await });
        let (started, pid) = (Instant::now(), folder.0.join("pid"));
        let pid: i32 = loop {
            match std::fs::read_to_string(&pid).ok().and_then(|pid| pid.trim().parse().ok()) {
                Some(pid) => break pid,
                None => assert!(started.elapsed() < Duration::from_secs(60), "it doesn't start"),
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        let home = PathBuf::from(std::fs::read_to_string(folder.0.join("home")).unwrap().trim());
        assert!(home.exists());
        reading.abort();
        // SAFETY: signal 0 only asks whether the program is there.
        while unsafe { libc::kill(pid, 0) } == 0 || home.exists() {
            assert!(started.elapsed() < Duration::from_secs(60), "it goes on");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    #[test]
    fn it_takes_an_address_and_nothing_that_it_would_ignore() {
        let of = |args: Value| FastFetchRequest::of(&args).map(|asked| asked.url).map_err(|e| e.to_string());
        let plain = json!({ "url": "a.test", "fast": true, "label": "Docs", "window": false, "profile_id": null, "session_id": "" });
        assert_eq!(of(plain), Ok("a.test".into()));
        for (name, value) in [("profile_id", json!("work")), ("session_id", json!("brw_1")), ("window", json!(true)), ("width", json!(800))]
        {
            assert!(of(json!({ "url": "a.test", "fast": true, name: value })).unwrap_err().contains(name));
        }
        for more in ["mode", "script", "allow_rotating", "profile_id", "main_only"] {
            let asked = serde_json::from_value::<FastFetchRequest>(json!({ "url": "a.test", more: "eval" }));
            assert!(asked.unwrap_err().to_string().contains("unknown field"), "{more}");
        }
    }
}

#[cfg(test)]
mod discovery_tests {
    use super::*;

    #[test]
    fn bundled_then_private_then_local_then_path_on_windows_and_linux() {
        let root = OwnFolder::new().unwrap();
        let own = root.0.join("app/nbd");
        let path = root.0.join("path");
        for windows in [true, false] {
            let local = if windows { "Programs/Blood Browser" } else { ".local/bin" };
            let find = || find_browser(windows, Some(&own), &root.0, Some(&root.0), std::iter::once(path.clone()));
            let dirs = [own.parent().unwrap().to_owned(), root.0.join("bin"), root.0.join(local), path.clone()];
            for name in ["blood-browser", "nb-browser-engine"] {
                let name = if windows { format!("{name}.exe") } else { name.into() };
                assert_eq!(find(), None);
                for dir in dirs.iter().rev() {
                    std::fs::create_dir_all(dir).unwrap();
                    let bin = dir.join(&name);
                    std::fs::write(&bin, "").unwrap();
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        assert_ne!(find(), Some(bin.clone()));
                        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();
                    }
                    assert_eq!(find(), Some(bin));
                }
                for dir in &dirs {
                    std::fs::remove_file(dir.join(&name)).unwrap();
                }
            }
        }
    }

    #[test]
    fn windows_never_chooses_a_one_shot_engine() {
        assert!(fast_engine(true).unwrap_err().to_string().contains("Windows"));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_reads_no_page_without_a_process_of_its_own() {
        let problem = fast_fetch(&FastFetchRequest { url: "https://example.com/".into() }).await.unwrap_err();
        assert!(problem.to_string().contains("Windows"), "{problem}");
    }
}
