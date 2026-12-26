//! NB Code seen and used from outside its own window: headless pictures of the interface, and the
//! small client that connects agents on other machines.

use crate::api::fail;
use crate::orchestrator::AppState;
use anyhow::{Context, Result};
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use chrono::Utc;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

const READY: &str = "document.documentElement.dataset.nbReady === '1'";
const READY_WAIT: Duration = Duration::from_secs(25);
const PANELS: &[&str] = &["diff", "browser", "agents", "terminal", "files"];
const CLIENT: &str = include_str!("agent_client.py");

pub fn internal_url() -> String {
    std::env::var("NB_CODE_INTERNAL_URL").unwrap_or_else(|_| "http://127.0.0.1:7337".into())
}

#[derive(Deserialize, Default)]
pub struct ScreenshotReq {
    thread_id: Option<String>,
    project_id: Option<String>,
    panel: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
}

fn app_url(base: &str, req: &ScreenshotReq) -> Result<String> {
    if let Some(panel) = &req.panel
        && !PANELS.contains(&panel.as_str())
    {
        anyhow::bail!("unknown panel `{panel}`; use one of {}", PANELS.join(", "));
    }
    let query: Vec<(&str, &str)> = [("thread", &req.thread_id), ("project", &req.project_id), ("panel", &req.panel)]
        .into_iter()
        .filter_map(|(key, value)| Some((key, value.as_deref()?)))
        .collect();
    let mut url = reqwest::Url::parse(base)?;
    if !query.is_empty() {
        url.query_pairs_mut().extend_pairs(query);
    }
    Ok(url.into())
}

async fn picture(state: &AppState, req: &ScreenshotReq) -> Result<Value> {
    if let Some(id) = &req.thread_id {
        state.store.get_thread(id)?.with_context(|| format!("thread `{id}` not found"))?;
    }
    let url = app_url(&internal_url(), req)?;
    let size = (req.width.unwrap_or(1440).clamp(320, 3840), req.height.unwrap_or(900).clamp(320, 2160));
    let (jpeg, loaded) = state.browser.render_page(&url, size, READY, READY_WAIT).await?;
    let folder = nb_core::nb_home_dir().join("media");
    tokio::fs::create_dir_all(&folder).await?;
    let path = folder.join(format!("nb-app-{}.jpg", Utc::now().timestamp_millis()));
    tokio::fs::write(&path, &jpeg).await?;
    Ok(json!({
        "url": url,
        "path": path,
        "markdown": format!("![NB Code]({})", path.display()),
        "width": size.0,
        "height": size.1,
        "loaded": loaded,
        "jpeg_base64": base64::engine::general_purpose::STANDARD.encode(&jpeg),
    }))
}

pub async fn screenshot_api(State(state): State<Arc<AppState>>, Json(req): Json<ScreenshotReq>) -> Response {
    match picture(&state, &req).await {
        Ok(reply) => Json(reply).into_response(),
        Err(e) => fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
    }
}

#[derive(Deserialize)]
pub struct NotifyReq {
    title: String,
    body: String,
}

/// Shows a native desktop notification on macOS, Linux (`notify-send`), or Windows (WinRT toast).
pub async fn notify_api(Json(req): Json<NotifyReq>) -> Response {
    let title = clip(&req.title, 80);
    let body = clip(&req.body, 240);
    #[cfg(target_os = "macos")]
    let shown = tokio::process::Command::new("/usr/bin/osascript")
        .args(["-e", "on run argv", "-e", "display notification (item 2 of argv) with title (item 1 of argv)"])
        .args(["-e", "end run", "--"])
        .args([&title, &body])
        .output()
        .await;
    #[cfg(target_os = "linux")]
    let shown = tokio::process::Command::new("notify-send").args(["--app-name=NB Code", "--", &title, &body]).output().await;
    #[cfg(target_os = "windows")]
    let shown = {
        // Windows shows nothing for an app that it doesn't know by this name.
        const TOAST_SCRIPT: &str = r#"$ErrorActionPreference = 'Stop'
$app = 'com.norfbay.nbcode'
$known = "HKCU:\Software\Classes\AppUserModelId\$app"
if (-not (Test-Path $known)) { New-Item -Path $known -Force > $null; Set-ItemProperty -Path $known -Name DisplayName -Value 'NB Code' }
[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] > $null
[Windows.Data.Xml.Dom.XmlDocument, Windows.Data.Xml.Dom.XmlDocument, ContentType = WindowsRuntime] > $null
$t = [System.Security.SecurityElement]::Escape($env:NB_NOTIFY_TITLE)
$b = [System.Security.SecurityElement]::Escape($env:NB_NOTIFY_BODY)
$xml = New-Object Windows.Data.Xml.Dom.XmlDocument
$xml.LoadXml("<toast><visual><binding template='ToastGeneric'><text>$t</text><text>$b</text></binding></visual></toast>")
$toast = [Windows.UI.Notifications.ToastNotification]::new($xml)
[Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier($app).Show($toast)"#;
        tokio::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", TOAST_SCRIPT])
            .env("NB_NOTIFY_TITLE", &title)
            .env("NB_NOTIFY_BODY", &body)
            .output()
            .await
    };
    match shown {
        Ok(out) if out.status.success() => Json(json!({ "ok": true })).into_response(),
        Ok(out) => fail(StatusCode::BAD_GATEWAY, String::from_utf8_lossy(&out.stderr).trim()),
        Err(e) => fail(StatusCode::BAD_GATEWAY, e),
    }
}

/// Cuts the addresses in a text down to where they lead. What follows a `?` or `#`, or stands before an `@`, can
/// sign someone in.
pub fn without_queries(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("://") {
        let (before, address) = rest.split_at(at + 3);
        let end = address.find(|c: char| c.is_whitespace() || "\"'`<>".contains(c)).unwrap_or(address.len());
        let (address, after) = address.split_at(end);
        let place = address.split(['?', '#']).next().unwrap_or_default();
        let host_end = place.find('/').unwrap_or(place.len());
        out.push_str(before);
        out.push_str(&place[place[..host_end].rfind('@').map_or(0, |at| at + 1)..]);
        rest = after;
    }
    out + rest
}

/// Does the same for every text inside a JSON value.
pub fn strip_queries(value: &mut Value) {
    match value {
        Value::String(text) => *text = without_queries(text),
        Value::Array(items) => items.iter_mut().for_each(strip_queries),
        Value::Object(fields) => fields.values_mut().for_each(strip_queries),
        _ => {}
    }
}

pub fn clip(text: &str, limit: usize) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(limit).collect()
}

/// Serves the client with the address it was fetched from as its default.
pub async fn client_api(headers: HeaderMap) -> Response {
    let header_text = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    let address = match header_text("host") {
        Some(host) => format!("{}://{host}", header_text("x-forwarded-proto").unwrap_or("http")),
        None => internal_url(),
    };
    ([(header::CONTENT_TYPE, "text/x-python; charset=utf-8")], CLIENT.replace("__NB_CODE_URL__", &address)).into_response()
}

/// How to use NB Code from another machine, for `nb connect`.
pub async fn connect_help() -> Result<String> {
    let status = nb_core::tailscale_status_json().await.context("Tailscale is not running on this computer")?;
    let name = status["Self"]["DNSName"].as_str().unwrap_or_default().trim_end_matches('.');
    if name.is_empty() {
        anyhow::bail!("Tailscale has no name for this computer");
    }
    let port = reqwest::Url::parse(&internal_url())?.port_or_known_default().unwrap_or(7337);
    let url = format!("https://{name}:{port}");
    Ok(format!(
        "NB Code for agents on your other machines: {url}\n\n\
Agents with HTTP MCP\n  claude mcp add --transport http --scope user nb-code {url}/api/mcp\n  \
codex mcp add nb-code --url {url}/api/mcp\n\n\
Any shell with Python 3\n  curl -fsS {url}/api/agent-client -o nb.py\n  python3 nb.py tools\n  \
python3 nb.py call nb_app_screenshot\n  python3 nb.py mcp        (stdio MCP server)\n\n\
Cloud machines outside the tailnet, through one that is on it\n  \
NB_CODE_SSH=<ssh-host> python3 nb.py tools\n\n\
Only devices signed in to this computer's Tailscale account are admitted. The first time, allow the\n\
programs of that machine in NB Code on this computer: Settings, Phone and tablet.\n"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_links_are_escaped_and_panels_are_checked() {
        let req = ScreenshotReq { thread_id: Some("thr 1&x=2".into()), panel: Some("diff".into()), ..Default::default() };
        assert_eq!(app_url("http://127.0.0.1:7337", &req).unwrap(), "http://127.0.0.1:7337/?thread=thr+1%26x%3D2&panel=diff");
        assert_eq!(app_url("http://127.0.0.1:7337", &ScreenshotReq::default()).unwrap(), "http://127.0.0.1:7337/");
        let bad = ScreenshotReq { panel: Some("secrets".into()), ..Default::default() };
        assert!(app_url("http://127.0.0.1:7337", &bad).is_err());
    }

    #[test]
    fn addresses_lose_what_can_sign_someone_in() {
        for (whole, kept) in [
            ("https://a.example/v3/pwd?TL=x&continue=https://b.example/?y=1#z", "https://a.example/v3/pwd"),
            ("https://a.example#access_token=x", "https://a.example"),
            ("https://me:pass@a.example/p@th", "https://a.example/p@th"),
            ("see `http://a.example/x?k=1` and wss://b.example/s?t=2, then go", "see `http://a.example/x` and wss://b.example/s then go"),
            ("Really? Yes #1", "Really? Yes #1"),
        ] {
            assert_eq!(without_queries(whole), kept);
        }
        let mut value = json!({ "a": [{ "url": "https://a.example/?k=1" }], "n": 1 });
        strip_queries(&mut value);
        assert_eq!(value, json!({ "a": [{ "url": "https://a.example/" }], "n": 1 }));
    }

    #[tokio::test]
    async fn the_client_points_back_at_the_address_it_came_from() {
        let mut headers = HeaderMap::new();
        headers.insert("host", "mac.example.ts.net:7337".parse().unwrap());
        headers.insert("x-forwarded-proto", "https".parse().unwrap());
        let body = axum::body::to_bytes(client_api(headers).await.into_body(), 1 << 20).await.unwrap();
        let text = String::from_utf8(body.to_vec()).unwrap();
        assert!(text.contains("\"https://mac.example.ts.net:7337\""));
        assert!(!text.contains("__NB_CODE_URL__"));
    }
}
