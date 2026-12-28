//! The small pictures that websites have for their tab.

use crate::nb_browser::Guard;
use anyhow::{Context, Result, bail, ensure};
use reqwest::{Url, header, redirect};
use std::time::Duration;

/// Larger ones are no icons.
const MAX_BYTES: usize = 256 * 1024;
/// One that the page brings along goes out with every list of the pages.
const MAX_INLINE: usize = 4096;
const MOST_HOPS: usize = 3;

/// Whether NB Code loads this icon. It asks for it itself, so a website may not send it to other computers at home, and
/// what an agent wrote into the page may not go anywhere else that way.
pub(crate) fn may_load(icon: &str, page: &str, by_agent: bool) -> bool {
    if icon.starts_with("data:image/") {
        return icon.len() <= MAX_INLINE;
    }
    let (Ok(icon), Ok(page)) = (Url::parse(icon), Url::parse(page)) else { return false };
    let is_theirs = icon.origin() == page.origin() && matches!(icon.scheme(), "http" | "https");
    is_theirs || (icon.scheme() == "https" && !by_agent)
}

/// The kind of picture, and the picture. A website names its address, or sends on to another one, and a name can lead to
/// other computers at home as well. So each address on the way is looked at before anything is sent there. For a page of an
/// agent it stays on that website: the agent can have written what sends it on.
pub(crate) async fn load(icon: &str, page: &str, by_agent: bool) -> Result<(String, Vec<u8>)> {
    let (host, port) = site(&Url::parse(page)?)?;
    let guard = Guard::for_page(&host, port).await?;
    let mut at = Url::parse(icon)?;
    for _ in 0..=MOST_HOPS {
        let (host, port) = site(&at)?;
        let found = guard.find(&host, port).await?;
        let asks = reqwest::Client::builder()
            .redirect(redirect::Policy::none())
            .resolve_to_addrs(&host, &found) // not by name again, which could lead somewhere else by now
            .timeout(Duration::from_secs(8))
            .user_agent("Mozilla/5.0")
            .build()?;
        let answer = asks.get(at.clone()).send().await?.error_for_status()?;
        if !answer.status().is_redirection() {
            return picture(answer).await;
        }
        let next = answer.headers().get(header::LOCATION).and_then(|next| next.to_str().ok()).context("The icon leads nowhere")?;
        let next = at.join(next)?;
        let stays = next.origin() == at.origin();
        ensure!(stays || !by_agent, "The icon of an agent's page is on another website");
        ensure!(stays || next.scheme() == "https", "The icon is on another website without encryption");
        at = next;
    }
    bail!("The icon leads from one address to the next")
}

fn site(address: &Url) -> Result<(String, u16)> {
    let host = address.host_str().context("The icon has no address")?;
    Ok((host.to_string(), address.port_or_known_default().context("The icon has no address")?))
}

async fn picture(mut answer: reqwest::Response) -> Result<(String, Vec<u8>)> {
    let says = answer.headers().get(reqwest::header::CONTENT_TYPE).and_then(|kind| kind.to_str().ok()).unwrap_or_default().to_string();
    let mut picture = Vec::new();
    while let Some(part) = answer.chunk().await? {
        picture.extend_from_slice(&part);
        if picture.len() > MAX_BYTES {
            bail!("The icon is too large");
        }
    }
    let kind = kind_of(&says, &picture).context("This is no picture")?;
    Ok((kind, picture))
}

/// Many websites send their icon as something else, and a page that says "not found" as an icon.
fn kind_of(says: &str, picture: &[u8]) -> Option<String> {
    let known: [(&[u8], &str); 4] =
        [(b"\x89PNG", "image/png"), (b"\0\0\x01\0", "image/x-icon"), (b"GIF8", "image/gif"), (b"\xff\xd8\xff", "image/jpeg")];
    let seen = known.iter().find(|(start, _)| picture.starts_with(start)).map(|(_, kind)| kind.to_string());
    let says = says.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    seen.or_else(|| Some(says).filter(|says| says.starts_with("image/") && !picture.is_empty()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn an_icon_only_comes_from_where_a_website_may_send_nb_code() {
        let page = "https://shop.example/lamps";
        assert!(may_load("https://shop.example/favicon.ico", page, true));
        assert!(may_load("https://cdn.example/shop.png", page, false), "many websites keep theirs elsewhere");
        assert!(!may_load("https://cdn.example/shop.png?what=secret", page, true), "an agent can have written this address");
        assert!(!may_load("http://192.168.1.1/reboot", page, false), "a website must not reach what is at home");
        assert!(may_load("http://localhost:5173/icon.svg", "http://localhost:5173/", true));
        assert!(!may_load("http://localhost:7000/icon.svg", "http://localhost:5173/", false));
        assert!(!may_load("file:///etc/passwd", page, false) && !may_load("", page, false) && !may_load("/icon.png", page, false));
        assert!(may_load("data:image/png;base64,AAAA", page, true));
        assert!(!may_load("data:text/html,hi", page, false));
        assert!(!may_load(&format!("data:image/png;base64,{}", "A".repeat(MAX_INLINE)), page, false));
    }

    /// Answers `/icon` with a picture and sends everyone else on to there. It counts who came.
    async fn website(leads_to: &'static str) -> (u16, Arc<AtomicUsize>) {
        let door = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (port, came) = (door.local_addr().unwrap().port(), Arc::new(AtomicUsize::new(0)));
        let counts = came.clone();
        tokio::spawn(async move {
            while let Ok((mut visitor, _)) = door.accept().await {
                counts.fetch_add(1, Ordering::SeqCst);
                let mut asked = [0; 2048];
                let read = visitor.read(&mut asked).await.unwrap_or(0);
                let answer = match asked[..read].starts_with(b"GET /icon ") {
                    true => "200 OK\r\nContent-Type: image/svg+xml\r\nContent-Length: 6\r\nConnection: close\r\n\r\n<svg/>".to_string(),
                    false => format!("302 Found\r\nLocation: {leads_to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
                };
                let _ = visitor.write_all(format!("HTTP/1.1 {answer}").as_bytes()).await;
            }
        });
        (port, came)
    }

    #[tokio::test]
    async fn an_icon_never_leads_a_website_to_what_is_at_home() {
        let (port, came) = website("/icon").await;
        let here = format!("http://127.0.0.1:{port}/");
        assert_eq!(load(&format!("{here}icon"), &here, true).await.unwrap(), ("image/svg+xml".into(), b"<svg/>".to_vec()));
        assert_eq!(load(&format!("{here}favicon.ico"), &here, true).await.unwrap().1, b"<svg/>", "it is sent on to it");
        let so_far = came.load(Ordering::SeqCst);

        // A page on the internet names this computer, once encrypted and once not.
        for way in ["https", "http"] {
            let refused = load(&format!("{way}://127.0.0.1:{port}/icon"), "https://93.184.216.34/", false).await.unwrap_err();
            assert!(format!("{refused:#}").contains("on this computer or its network"), "{refused:#}");
        }
        assert_eq!(came.load(Ordering::SeqCst), so_far, "nothing was sent there");
    }

    #[tokio::test]
    async fn each_address_on_the_way_to_an_icon_is_looked_at() {
        for (leads_to, by_agent, why) in [
            ("https://169.254.169.254/icon", false, "credentials"),
            ("http://127.0.0.2/icon", false, "without encryption"),
            ("https://elsewhere.example/?what=secret", true, "on another website"),
            ("/again", true, "from one address to the next"),
        ] {
            let (port, came) = website(leads_to).await;
            let here = format!("http://127.0.0.1:{port}/");
            let refused = load(&format!("{here}favicon.ico"), &here, by_agent).await.unwrap_err();
            assert!(format!("{refused:#}").contains(why), "{leads_to}: {refused:#}");
            assert_eq!(came.load(Ordering::SeqCst), if leads_to == "/again" { MOST_HOPS + 1 } else { 1 });
        }
    }

    #[test]
    fn a_page_that_says_not_found_is_no_icon() {
        assert_eq!(kind_of("text/html; charset=utf-8", b"<!doctype html>"), None);
        assert_eq!(kind_of("text/plain", b"\0\0\x01\0rest").as_deref(), Some("image/x-icon"));
        assert_eq!(kind_of("Image/SVG+xml; charset=utf-8", b"<svg/>").as_deref(), Some("image/svg+xml"));
        assert_eq!(kind_of("image/png", b""), None);
    }
}
