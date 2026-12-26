//! Which web pages an agent can use that works with a stranger's files: those its own chat opened, each site after a yes,
//! and never NB Code itself. A desktop has all of the person's windows, so it gets none.

use crate::browser::{BrowserController, is_own_window, owner_url, profile_or_active};
use crate::outside_tools::visible;
use reqwest::Url;
use serde_json::Value;
use std::collections::HashMap;
use std::net::{IpAddr, UdpSocket};
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::Duration;

const NEVER_OWN: &str = "NB Code itself is not open to an agent that works with somebody else's files. Use your nb_ tools.";

/// The chat that opened each page.
static OPENED: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Mutex::default);

fn opened() -> MutexGuard<'static, HashMap<String, String>> {
    OPENED.lock().unwrap_or_else(|e| e.into_inner())
}

/// Where a page is: the site, and the browser profile, which is signed in to some of them. A yes for one says nothing about another.
#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub(crate) site: String,
    pub(crate) profile: String,
}

impl Place {
    pub(crate) fn whose_sign_ins(&self) -> String {
        let name = nb_core::browser_profile_name(&self.profile).unwrap_or_else(|| self.profile.clone());
        format!("\n\nIt uses your browser profile “{}”, and is signed in wherever you are there.", visible(&name))
    }
}

pub(crate) fn is_about_pages(tool: &str) -> bool {
    matches!(tool, "computer_open" | "computer_observe" | "computer_act" | "computer_sign_in" | "computer_close")
}

pub(crate) fn page_in(args: &Value) -> Option<&str> {
    args["session_id"].as_str().map(str::trim).filter(|page| !page.is_empty())
}

/// What a call is about, or why the agent can't make it. `None` when the page shows nothing, or was put to sleep.
pub(crate) async fn place_of(browser: &BrowserController, chat: &str, tool: &str, args: &Value) -> Result<Option<Place>, String> {
    let page = page_in(args);
    if let Some(page) = page
        && (chat.is_empty() || opened().get(page).is_none_or(|by| by != chat))
    {
        return Err("This page was not opened by this chat. Open your own with computer_open.".into());
    }
    if tool == "computer_open" || args["action"] == "navigate" {
        let site = site(args["url"].as_str().unwrap_or_default()).await?;
        let given = || profile_or_active(args["profile_id"].as_str().map(String::from));
        let profile = page.and_then(|page| browser.profile_of(page)).unwrap_or_else(given);
        return Ok(Some(Place { site, profile }));
    }
    match page {
        Some(page) => shown_by(browser, page).await,
        None => Err("An agent that works with somebody else's files can use web pages, but no desktop.".into()),
    }
}

/// Notes that `chat` opened this page.
pub(crate) fn was_opened(page: &str, chat: &str) {
    opened().insert(page.into(), chat.into());
}

/// Where a page is now, wherever a redirect, a link or a script led it.
pub(crate) async fn shown_by(browser: &BrowserController, page: &str) -> Result<Option<Place>, String> {
    let Ok(session) = browser.get_handle(page).await else { return Ok(None) };
    let session = session.lock().await;
    let profile = session.profile_id.clone();
    let url = owner_url(&session.cdp).await.map_err(|e| format!("The address of the page can't be read: {e:#}"))?;
    drop(session);
    if !url.starts_with("http") {
        return Ok(None);
    }
    let shown = site(&url).await;
    if shown.is_err() {
        browser.close_session(page).await;
        opened().remove(page);
    }
    shown.map(|site| Some(Place { site, profile }))
}

/// The name of a site with its port, or a refusal for NB Code's own address in any spelling.
async fn site(address: &str) -> Result<String, String> {
    let address = address.trim();
    let whole = if address.contains("://") { address.to_string() } else { format!("http://{address}") };
    let not_one = || format!("`{address}` is not the address of a web page.");
    let url = Url::parse(&whole).ok().filter(|url| matches!(url.scheme(), "http" | "https")).ok_or_else(not_one)?;
    let host = url.host_str().ok_or_else(not_one)?.trim_end_matches('.').to_lowercase();
    let port = url.port_or_known_default().ok_or_else(not_one)?;
    if is_own_window(url.as_str()).await || leads_here(&host, port).await {
        return Err(NEVER_OWN.into());
    }
    let name = host.strip_prefix("www.").unwrap_or(&host);
    Ok(url.port().map_or_else(|| name.to_string(), |port| format!("{name}:{port}")))
}

/// Any name can lead to this computer, whatever it looks like.
async fn leads_here(host: &str, port: u16) -> bool {
    let own_port = crate::shell_policy::own_port().parse() == Ok(port);
    let look_up = tokio::net::lookup_host((host.trim_matches(['[', ']']), port));
    let Ok(Ok(found)) = tokio::time::timeout(Duration::from_secs(5), look_up).await else { return false };
    found.map(|address| address.ip().to_canonical()).any(|ip| match ip {
        // Other servers of this computer are the agent's own, such as the one it develops with.
        _ if ip.is_loopback() || ip.is_unspecified() => own_port,
        // From the network NB Code can be reached on any port that somebody chose for it.
        _ => is_of_this_computer(ip),
    })
}

/// Only an address of this computer can be listened on.
fn is_of_this_computer(ip: IpAddr) -> bool {
    UdpSocket::bind((ip, 0)).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn nb_codes_own_address_is_refused_in_any_spelling() {
        let port = crate::shell_policy::own_port();
        let own = ["localhost", "LOCALHOST.", "nb.localhost", "127.0.0.1", "127.1", "2130706433", "0x7f.0.0.1", "0.0.0.0", "[::1]", "[::]"];
        let own = own.into_iter().chain(["[::ffff:127.0.0.1]", "[0:0:0:0:0:0:0:1]", "me:pass@127.0.0.1"]);
        for host in own {
            for address in [format!("http://{host}:{port}/"), format!("{host}:{port}"), format!(" https://{host}:{port}/api/projects ")] {
                assert_eq!(site(&address).await, Err(NEVER_OWN.into()), "{address}");
            }
        }
        for address in ["file:///etc/passwd", "about:blank", "data:text/html,x", "view-source:http://localhost:1", ""] {
            assert!(site(address).await.unwrap_err().contains("not the address"), "{address}");
        }
        assert_eq!(site("http://localhost:3000/a").await.as_deref(), Ok("localhost:3000"));
        assert_eq!(site("https://www.example.com/a?b").await.as_deref(), Ok("example.com"));
        assert!(is_of_this_computer("127.0.0.1".parse().unwrap()) && !is_of_this_computer("192.0.2.1".parse().unwrap()));
    }

    #[tokio::test]
    async fn only_pages_of_its_own_chat_can_be_used() {
        let browser = BrowserController::new();
        let page = json!({ "session_id": "brw_own1" });
        assert!(place_of(&browser, "thr_a", "computer_observe", &page).await.is_err());
        was_opened("brw_own1", "thr_a");
        assert_eq!(place_of(&browser, "thr_a", "computer_observe", &page).await, Ok(None));
        for tool in ["computer_open", "computer_observe", "computer_act", "computer_sign_in", "computer_close"] {
            let call = json!({ "session_id": "brw_own1", "url": "https://example.com" });
            assert!(place_of(&browser, "thr_b", tool, &call).await.unwrap_err().contains("not opened by this chat"), "{tool}");
            assert!(place_of(&browser, "", tool, &call).await.is_err(), "{tool}");
        }
        for desktop in [json!({}), json!({ "app": "Desktop" }), json!({ "state_id": "st_1", "action": "click" })] {
            assert!(place_of(&browser, "thr_a", "computer_act", &desktop).await.unwrap_err().contains("no desktop"));
        }
    }
}
