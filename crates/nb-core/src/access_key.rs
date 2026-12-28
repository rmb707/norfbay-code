//! The key that the owner's own programs show to NB Code.
//!
//! Loopback is open to everything on a computer, also to containers, to apps that may not touch the owner's files and to
//! whatever a forwarded port leads here. The owner's programs differ in one thing: they can read this file.

use crate::files;
use anyhow::{Context, Result};
use reqwest::header::HeaderValue;
use reqwest::{Client, ClientBuilder, Method, RequestBuilder, Url, redirect};
use ring::hmac;
use ring::rand::{SecureRandom, SystemRandom};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, PoisonError, RwLock};
use std::time::SystemTime;

/// The header it goes in.
pub const HEADER: &str = "x-nb-key";

const FILE: &str = "access-key.json";

pub fn file() -> PathBuf {
    crate::nb_home_dir().join(FILE)
}

/// 32 random bytes, in hexadecimal.
pub fn random() -> Result<String> {
    let mut bytes = [0u8; 32];
    SystemRandom::new().fill(&mut bytes).ok().context("this computer has no random numbers right now")?;
    Ok(hex::encode(bytes))
}

type CachedKey = (Option<SystemTime>, u64, String);
static KEY_CACHE: LazyLock<RwLock<HashMap<PathBuf, CachedKey>>> = LazyLock::new(RwLock::default);

fn read(home: &Path) -> Option<String> {
    let path = home.join(FILE);
    let meta = std::fs::metadata(&path).ok()?;
    let stamp = (meta.modified().ok(), meta.len());
    if let Some(hit) = KEY_CACHE.read().unwrap_or_else(PoisonError::into_inner).get(&path)
        && hit.0 == stamp.0
        && hit.1 == stamp.1
    {
        return Some(hit.2.clone());
    }
    let key: String = serde_json::from_slice(&std::fs::read(&path).ok()?).ok()?;
    if key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit()) {
        let mut cache = KEY_CACHE.write().unwrap_or_else(PoisonError::into_inner);
        if cache.len() >= 64 {
            cache.clear();
        }
        cache.insert(path, (stamp.0, stamp.1, key.clone()));
        Some(key)
    } else {
        None
    }
}

/// The key of this NB Code, made when it starts for the first time.
pub fn read_or_make() -> Result<String> {
    read_or_make_in(&crate::nb_home_dir())
}

fn read_or_make_in(home: &Path) -> Result<String> {
    // Two that make it at once would each go on with a key of their own.
    static MAKING: Mutex<()> = Mutex::new(());
    let _one_at_a_time = MAKING.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(key) = read(home) {
        return Ok(key);
    }
    let key = random()?;
    let path = home.join(FILE);
    files::write_without_copy(&path, &key)?;
    KEY_CACHE.write().unwrap_or_else(PoisonError::into_inner).remove(&path);
    Ok(key)
}

fn is_here(url: &str) -> bool {
    Url::parse(url).is_ok_and(|url| matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]")))
}

/// Asks NB Code and shows it the key, which never leaves this computer. Nothing else here can send it: another client would
/// also give it to a proxy, and to wherever an answer leads.
#[derive(Clone)]
pub struct Caller {
    client: Client,
    home: PathBuf,
}

impl Caller {
    pub fn new(settings: ClientBuilder) -> Result<Self> {
        Self::of(&crate::nb_home_dir(), settings)
    }

    /// For the NB Code with this home folder. Its key is there as soon as it answers.
    pub fn of(home: &Path, settings: ClientBuilder) -> Result<Self> {
        let client = settings.no_proxy().redirect(redirect::Policy::none()).build()?;
        Ok(Self { client, home: home.into() })
    }

    pub fn request(&self, method: Method, url: impl AsRef<str>) -> RequestBuilder {
        let url = url.as_ref();
        let request = self.client.request(method, url);
        let key = if is_here(url) { read(&self.home) } else { None };
        let Some(mut key) = key.and_then(|key| HeaderValue::from_str(&key).ok()) else {
            return request;
        };
        key.set_sensitive(true);
        request.header(HEADER, key)
    }

    pub fn get(&self, url: impl AsRef<str>) -> RequestBuilder {
        self.request(Method::GET, url)
    }

    pub fn post(&self, url: impl AsRef<str>) -> RequestBuilder {
        self.request(Method::POST, url)
    }

    /// Shows `ticket` instead of the key, for an agent that may not read that.
    pub fn post_with(&self, url: impl AsRef<str>, ticket: &str) -> RequestBuilder {
        self.client.post(url.as_ref()).header(HEADER, ticket)
    }
}

/// Another secret made from a key, which doesn't tell what the key is.
pub fn derived(key: &str, purpose: &str) -> String {
    let tag = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, key.as_bytes()), purpose.as_bytes());
    hex::encode(&tag.as_ref()[..16])
}

/// What makes the addresses of files, for `address_tag`.
pub fn for_links(key: &str) -> String {
    derived(key, "links")
}

/// A page can't add the key to a picture it shows, so the address ends with this. It fits that one address only.
pub fn address_tag(for_links: &str, address: &str) -> String {
    derived(for_links, address)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_stays_the_same_and_on_this_computer() {
        let key = read_or_make().unwrap();
        assert_eq!((key.len(), read_or_make().unwrap()), (64, key.clone()));
        #[cfg(unix)]
        {
            let mode = std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(file()).unwrap().permissions());
            assert_eq!(mode & 0o777, 0o600);
        }
        let caller = Caller::new(Client::builder()).unwrap();
        let shown = |url: &str| caller.get(url).build().ok()?.headers().get(HEADER).map(|key| key.to_str().unwrap().to_string());
        for here in ["http://127.0.0.1:7337", "http://localhost:7337/api/x", "http://[::1]:7337"] {
            assert_eq!(shown(here), Some(key.clone()), "{here}");
        }
        for elsewhere in ["https://mac.example.ts.net:7337", "http://127.0.0.1.example.com", "http://127.0.0.1@example.com/", "x"] {
            assert_eq!(shown(elsewhere), None, "{elsewhere}");
        }
        assert_ne!(derived(&key, "a"), derived(&key, "b"));
    }

    #[test]
    fn everyone_who_asks_at_once_gets_the_same_key() {
        let home = std::env::temp_dir().join(crate::new_id("nb-key"));
        std::fs::create_dir_all(&home).unwrap();
        let all_at_once = std::sync::Barrier::new(16);
        let ask = || {
            all_at_once.wait();
            read_or_make_in(&home).unwrap()
        };
        let keys: std::collections::HashSet<String> = std::thread::scope(|scope| {
            (0..16).map(|_| scope.spawn(ask)).collect::<Vec<_>>().into_iter().map(|one| one.join().unwrap()).collect()
        });
        std::fs::remove_dir_all(&home).unwrap();
        assert_eq!(keys.len(), 1);
    }

    /// Answers one request like this, and says what it got.
    fn answers(answer: String) -> (String, std::sync::mpsc::Receiver<String>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (tell, told) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut got = Vec::new();
            while !got.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                stream.read_exact(&mut byte).unwrap();
                got.push(byte[0]);
            }
            stream.write_all(answer.as_bytes()).unwrap();
            let _ = tell.send(String::from_utf8(got).unwrap());
        });
        (url, told)
    }

    #[tokio::test]
    async fn neither_a_proxy_nor_where_an_answer_leads_gets_the_key() {
        let key = read_or_make().unwrap();
        let (elsewhere, seen_elsewhere) = answers("HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n".into());
        let (here, seen_here) = answers(format!("HTTP/1.1 307 Go\r\nlocation: {elsewhere}/\r\ncontent-length: 0\r\n\r\n"));
        let settings = Client::builder().proxy(reqwest::Proxy::all(&elsewhere).unwrap()).redirect(redirect::Policy::limited(5));
        let answer = Caller::new(settings).unwrap().get(&here).send().await.unwrap();
        assert_eq!(answer.status(), 307);
        assert!(seen_here.recv().unwrap().contains(&key));
        assert!(seen_elsewhere.try_recv().is_err());
    }
}
