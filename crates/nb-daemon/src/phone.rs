//! Opening NB Code on a phone: what is still missing for that, a code to scan, and the button that opens the way.
//!
//! The way is `tailscale serve`, which gives this computer an https address that only the owner's devices reach.
//! Phones show notices and install the app only from such an address. It leads to a path that only Tailscale is told,
//! see `access::way_in`.

use crate::access::{ByAgent, Caller};
use crate::api::fail;
use crate::orchestrator::AppState;
use axum::extract::{FromRequestParts, State};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use qrcodegen::{QrCode, QrCodeEcc};
use serde::Serialize;
use serde_json::Value;
use std::io::ErrorKind;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::Command;

/// Without https in the tailnet, `tailscale serve` prints where to turn it on and then waits for that.
const SERVE_LIMIT: Duration = Duration::from_secs(12);
const ASK_LIMIT: Duration = Duration::from_secs(4);

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Step {
    InstallTailscale,
    StartTailscale,
    /// Everything is there, but nothing leads to NB Code yet.
    Share,
    /// Another program uses the port that NB Code would be shared on.
    PortTaken,
    Ready,
}

#[derive(Debug, Serialize)]
struct Phone {
    step: Step,
    /// Where a phone opens NB Code, once it is shared.
    address: Option<String>,
    code: Option<Code>,
    /// Who has to be signed in to Tailscale on the phone.
    account: Option<String>,
    computer: Option<String>,
}

/// A QR code as one SVG path on a grid of `size` squares.
#[derive(Debug, Serialize)]
struct Code {
    size: i32,
    path: String,
}

impl Code {
    fn of(address: &str) -> Option<Self> {
        let code = QrCode::encode_text(address, QrCodeEcc::Medium).ok()?;
        let size = code.size();
        let mut path = String::new();
        for y in 0..size {
            let mut x = 0;
            while x < size {
                let run = (x..size).take_while(|x| code.get_module(*x, y)).count() as i32;
                if run > 0 {
                    path.push_str(&format!("M{x} {y}h{run}v1h-{run}z"));
                }
                x += run + 1;
            }
        }
        Some(Self { size, path })
    }
}

/// What a `tailscale` command printed as JSON. `Err` when the program isn't there.
async fn ask(program: &str, args: &[&str]) -> Result<Option<Value>, ()> {
    let run = Command::new(program).args(args).stdin(Stdio::null()).kill_on_drop(true).output();
    match tokio::time::timeout(ASK_LIMIT, run).await {
        Ok(Err(e)) if e.kind() == ErrorKind::NotFound => Err(()),
        Ok(Ok(out)) if out.status.success() => Ok(serde_json::from_slice(&out.stdout).ok()),
        _ => Ok(None),
    }
}

/// Where an address of this computer has to lead.
pub fn way_here(port: u16) -> String {
    format!("http://127.0.0.1:{port}/{}", crate::access::way_in())
}

/// Whether one leads here without the way in, as version 0.13 made them.
fn is_old_way(proxy: &Value, port: u16) -> bool {
    let to = proxy.as_str().unwrap_or_default().trim_end_matches('/');
    to == format!("http://127.0.0.1:{port}") || to == format!("http://localhost:{port}")
}

async fn serves(program: &str) -> Result<Option<Value>, ()> {
    ask(program, &["serve", "status", "--json"]).await
}

async fn look(program: &str, port: u16) -> Phone {
    let mut phone = Phone { step: Step::InstallTailscale, address: None, code: None, account: None, computer: None };
    let Ok(status) = ask(program, &["status", "--json"]).await else {
        return phone;
    };
    phone.step = Step::StartTailscale;
    let Some(status) = status.filter(|status| status["BackendState"] == "Running") else {
        return phone;
    };
    let me = &status["Self"];
    let host = me["DNSName"].as_str().unwrap_or_default().trim_end_matches('.');
    phone.computer = me["HostName"].as_str().map(String::from);
    phone.account = status["User"][me["UserID"].to_string()]["LoginName"].as_str().map(String::from);
    let serves = serves(program).await.ok().flatten().unwrap_or_default();
    let (step, address) = read_serves(&serves, host, port);
    phone.step = step;
    if let Some(address) = address {
        phone.address = Some(address);
    }
    phone
}

/// Finds the address that leads here, on whatever port someone chose for it.
fn read_serves(serves: &Value, host: &str, port: u16) -> (Step, Option<String>) {
    let none = serde_json::Map::new();
    let web = serves["Web"].as_object().unwrap_or(&none);
    if let Some((address, _)) = web
        .iter()
        .find(|(_, served)| served["Handlers"]["/"]["Proxy"].as_str().is_some_and(|to| to.trim_end_matches('/') == way_here(port)))
    {
        return (Step::Ready, Some(format!("https://{}", address.trim_end_matches(":443"))));
    }
    let there = web.get(&format!("{host}:{port}"));
    let is_taken = there.is_some() || serves["TCP"][port.to_string()].is_object();
    let is_old = there.is_some_and(|served| is_old_way(&served["Handlers"]["/"]["Proxy"], port));
    (if is_taken && !is_old { Step::PortTaken } else { Step::Share }, None)
}

/// Gives the addresses from before version 0.14 the way in, so that phones still find NB Code where they know it.
/// True once Tailscale could say which there are.
async fn renew(program: &str, port: u16) -> Result<bool, String> {
    let Ok(Some(serves)) = serves(program).await else { return Ok(false) };
    for (address, served) in serves["Web"].as_object().into_iter().flatten() {
        if is_old_way(&served["Handlers"]["/"]["Proxy"], port)
            && let Some((_, public)) = address.rsplit_once(':')
        {
            serve(program, &["--bg", &format!("--https={public}"), &way_here(port)]).await?;
            tracing::info!("https://{address} now has the way in");
        }
    }
    Ok(true)
}

/// Does that at the start. Tailscale may start later than NB Code.
pub fn renew_addresses() {
    tokio::spawn(async {
        for _ in 0..10 {
            match renew(nb_core::tailscale_program(), own_port()).await {
                Ok(true) => return,
                Ok(false) => tokio::time::sleep(Duration::from_secs(60)).await,
                Err(e) => return tracing::warn!("{e}"),
            }
        }
    });
}

/// Runs `tailscale serve`. The error says what someone has to do about it.
async fn serve(program: &str, args: &[&str]) -> Result<(), String> {
    let mut child = Command::new(program)
        .arg("serve")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("Tailscale could not be started: {e}"))?;
    let (mut out, mut err) = (child.stdout.take().expect("piped"), child.stderr.take().expect("piped"));
    let (mut said, mut complained) = (Vec::new(), Vec::new());
    let run = async {
        let (_, _, status) = tokio::join!(out.read_to_end(&mut said), err.read_to_end(&mut complained), child.wait());
        status
    };
    let done = tokio::time::timeout(SERVE_LIMIT, run).await;
    if matches!(&done, Ok(Ok(status)) if status.success()) {
        return Ok(());
    }
    let text = [said, complained]
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .join("\n")
        .replace(crate::access::way_in(), "[secret]");
    if let Some(link) = text.split_whitespace().find(|word| word.starts_with("https://login.tailscale.com/")) {
        return Err(format!("Your Tailscale network doesn't use https yet. Turn it on at {link} and try again."));
    }
    if text.contains("operator") {
        return Err(
            "Tailscale lets only an administrator do this. Run `sudo tailscale set --operator=$USER` once in a terminal and try again."
                .into(),
        );
    }
    let reason = text.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("it did not answer").to_string();
    Err(format!("Tailscale could not share NB Code: {reason}"))
}

fn own_port() -> u16 {
    nb_providers::shell_policy::own_port().parse().unwrap_or(7337)
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new().route("/api/phone", get(phone_api)).route("/api/phone/share", post(share_api).delete(stop_api))
}

/// Whoever has the code gets in, so only the person at this computer sees it.
struct SeesCode(bool);

impl<S: Send + Sync> FromRequestParts<S> for SeesCode {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let ByAgent(by_agent) = ByAgent::from_request_parts(parts, state).await?;
        Ok(Self(!by_agent && parts.extensions.get() == Some(&Caller::Local)))
    }
}

/// Where a phone opens NB Code, once it is shared.
pub async fn shared_address() -> Option<String> {
    look(nb_core::tailscale_program(), own_port()).await.address
}

/// The same with the name of the computer, for the devices at home. It has no code in it.
#[derive(Debug, Clone, PartialEq)]
pub struct Shared {
    pub address: String,
    pub computer: String,
}

pub async fn shared() -> Option<Shared> {
    let phone = look(nb_core::tailscale_program(), own_port()).await;
    Some(Shared { address: phone.address?, computer: phone.computer.filter(|name| !name.is_empty())? })
}

async fn phone(state: &AppState, SeesCode(sees_code): SeesCode) -> Phone {
    let mut phone = look(nb_core::tailscale_program(), own_port()).await;
    if let Some(address) = phone.address.as_ref().filter(|_| sees_code) {
        match state.devices.code() {
            Ok(code) => phone.code = Code::of(&format!("{address}/?settings=phone#allow={code}")),
            Err(e) => tracing::error!("no code for a phone: {e:#}"),
        }
    }
    phone
}

async fn phone_api(State(state): State<Arc<AppState>>, sees_code: SeesCode) -> Json<Phone> {
    Json(phone(&state, sees_code).await)
}

async fn answer(state: &AppState, sees_code: SeesCode, done: Result<(), String>) -> Response {
    match done {
        Ok(()) => Json(phone(state, sees_code).await).into_response(),
        Err(e) => fail(StatusCode::CONFLICT, e),
    }
}

async fn share_api(State(state): State<Arc<AppState>>, sees_code: SeesCode) -> Response {
    let port = own_port();
    let program = nb_core::tailscale_program();
    if look(program, port).await.step == Step::PortTaken {
        return fail(
            StatusCode::CONFLICT,
            format!("Tailscale already uses port {port} for something else. `tailscale serve status` shows what."),
        );
    }
    let done = serve(program, &["--bg", &format!("--https={port}"), &way_here(port)]).await;
    crate::nearby::changed();
    answer(&state, sees_code, done).await
}

async fn stop_api(State(state): State<Arc<AppState>>, sees_code: SeesCode) -> Response {
    let program = nb_core::tailscale_program();
    let Some(address) = look(program, own_port()).await.address else {
        return answer(&state, sees_code, Ok(())).await;
    };
    let port = address.rsplit_once(':').and_then(|(_, port)| port.parse::<u16>().ok()).unwrap_or(443);
    let done = serve(program, &[&format!("--https={port}"), "off"]).await;
    crate::nearby::changed();
    answer(&state, sees_code, done).await
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;

    /// Stands in for the `tailscale` program, with what the real one prints.
    struct Tailscale(std::path::PathBuf);

    impl Tailscale {
        fn new(script: &str) -> Self {
            let path = std::env::temp_dir().join(nb_core::new_id("nb-tailscale"));
            std::fs::write(&path, format!("#!/bin/sh\n[ $# = 0 ] && exit\n{script}\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            // A program that another test starts right now can still hold the file open for writing. Without words it does nothing.
            let is_busy = || std::process::Command::new(&path).output().is_err_and(|e| e.kind() == ErrorKind::ExecutableFileBusy);
            while is_busy() {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Self(path)
        }

        fn program(&self) -> &str {
            self.0.to_str().unwrap()
        }
    }

    impl Drop for Tailscale {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    const RUNNING: &str = r#"{"BackendState":"Running","Self":{"DNSName":"studio.tail1.ts.net.","HostName":"studio","UserID":7},"User":{"7":{"LoginName":"sam@example.com"}}}"#;

    fn served(address: &str, to: &str) -> Value {
        json!({ "TCP": { "7337": { "HTTPS": true } }, "Web": { address: { "Handlers": { "/": { "Proxy": to } } } } })
    }

    #[test]
    fn finds_the_address_that_leads_here() {
        let read = |serves: Value| read_serves(&serves, "studio.tail1.ts.net", 7337);
        assert_eq!(read(json!({})), (Step::Share, None));
        let ready = |address: &str| (Step::Ready, Some(address.to_string()));
        assert_eq!(read(served("studio.tail1.ts.net:7337", &way_here(7337))), ready("https://studio.tail1.ts.net:7337"));
        assert_eq!(read(served("studio.tail1.ts.net:443", &way_here(7337))), ready("https://studio.tail1.ts.net"));
        for old in ["http://127.0.0.1:7337", "http://localhost:7337/"] {
            assert_eq!(read(served("studio.tail1.ts.net:7337", old)), (Step::Share, None), "it can be shared again");
        }
        assert_eq!(read(served("studio.tail1.ts.net:7337", "http://127.0.0.1:3000")), (Step::PortTaken, None));
        assert_eq!(read(json!({ "TCP": { "7337": { "TCPForward": "127.0.0.1:22" } } })), (Step::PortTaken, None));
    }

    #[tokio::test]
    async fn says_which_step_comes_next() {
        assert_eq!(look("/nowhere/tailscale", 7337).await.step, Step::InstallTailscale);
        let stopped = Tailscale::new(r#"echo '{"BackendState":"NeedsLogin"}'"#);
        assert_eq!(look(stopped.program(), 7337).await.step, Step::StartTailscale);
        let broken = Tailscale::new("echo 'failed to connect to local tailscaled' >&2; exit 1");
        assert_eq!(look(broken.program(), 7337).await.step, Step::StartTailscale);

        let serves = served("studio.tail1.ts.net:7337", &way_here(7337));
        let shared = Tailscale::new(&format!("case $1 in status) echo '{RUNNING}';; serve) echo '{serves}';; esac"));
        let phone = look(shared.program(), 7337).await;
        assert_eq!((phone.step, phone.account.as_deref()), (Step::Ready, Some("sam@example.com")));
        let code = Code::of(phone.address.as_deref().unwrap()).unwrap();
        assert!(code.size >= 21 && code.path.starts_with("M0 0h7v1h-7z"), "{}", code.path);
        assert_eq!(look(shared.program(), 9000).await.step, Step::Share);
    }

    #[tokio::test]
    async fn an_address_from_before_gets_the_way_in_where_it_was() {
        let folder = std::env::temp_dir().join(nb_core::new_id("nb-serves"));
        std::fs::create_dir_all(&folder).unwrap();
        let ran = folder.join("ran");
        let mut serves = served("studio.tail1.ts.net:8443", "http://127.0.0.1:7337");
        serves["Web"]["studio.tail1.ts.net:3000"] = json!({ "Handlers": { "/": { "Proxy": "http://127.0.0.1:3000" } } });
        serves["Web"]["studio.tail1.ts.net:7337"] = json!({ "Handlers": { "/": { "Proxy": way_here(7337) } } });
        let shared = Tailscale::new(&format!("[ $2 = status ] && echo '{serves}' || echo \"$*\" >> {}", ran.display()));
        assert_eq!(renew(shared.program(), 7337).await, Ok(true));
        assert_eq!(std::fs::read_to_string(&ran).unwrap(), format!("serve --bg --https=8443 {}\n", way_here(7337)));
        let off = Tailscale::new("exit 1");
        assert_eq!(renew(off.program(), 7337).await, Ok(false), "Tailscale has not started yet");
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[tokio::test]
    async fn a_refusal_says_what_to_do() {
        let said = Tailscale::new(
            r#"[ "$*" = "serve --bg" ] && exit 0; echo "error: access denied: serve config denied. Use 'tailscale set --operator=me'" >&2; exit 1"#,
        );
        assert_eq!(serve(said.program(), &["--bg"]).await, Ok(()));
        assert!(serve(said.program(), &["off"]).await.unwrap_err().contains("set --operator"));
        let odd = Tailscale::new("echo; echo 'no such luck' >&2; exit 3");
        assert!(serve(odd.program(), &[]).await.unwrap_err().ends_with("no such luck"));
        assert!(serve("/nowhere/tailscale", &[]).await.unwrap_err().contains("could not be started"));
        let link = "https://login.tailscale.com/f/serve?node=n1";
        let off = Tailscale::new(&format!("echo 'Serve is not enabled on your tailnet.\nTo enable, visit:\n\n  {link}'; exit 1"));
        assert!(serve(off.program(), &[]).await.unwrap_err().contains(link));
    }
}
