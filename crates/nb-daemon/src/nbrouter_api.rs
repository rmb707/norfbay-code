//! `/api/nbrouter/*`, the optional NBRouter wallet, and the settings behind [`crate::web_pairing`].
//!
//! The account key stays in the macOS Keychain and no answer carries it. Keys and payments are
//! managed on the router's own page. Web access, `tailscale serve` and pairing tokens can only be
//! managed at this computer. The handlers check that themselves as well, so a mistake in
//! `access::guard` alone can't open them.

use crate::access::Caller;
use crate::web_pairing::{DEFAULT_TOKEN_DAYS, PairToken, PairedWebsite, Scope, TICKET_TTL, WebPairingStore};
use anyhow::{Context, Result, bail};
use axum::extract::{FromRequestParts, Path, Query, State};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Extension, Json, Router};
use chrono::{DateTime, Utc};
use nb_providers::nbrouter::{self, BalanceInfo, NBRouterClient, NBRouterHttpError, UsageReceipt, VoucherRedeemResult};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::sync::{Mutex, MutexGuard};

const DEFAULT_PORT: u16 = 7337;

#[derive(Clone)]
struct Api {
    web: Arc<WebPairingStore>,
    tailscale: Tailscale,
    wallet: Arc<Wallet>,
}

/// Every route here. Goes inside `access::guard`, which says who is asking.
pub fn routes<S: Clone + Send + Sync + 'static>(web: Arc<WebPairingStore>) -> Router<S> {
    let wallet = Wallet {
        data_dir: nb_core::nb_home_dir(),
        saved_key: Box::new(Keychain),
        offer_in_chat: Box::new(offer_in_chat),
        changing: Mutex::new(()),
    };
    routes_with(Api { web, tailscale: Tailscale::installed(), wallet: Arc::new(wallet) })
}

fn routes_with<S: Clone + Send + Sync + 'static>(api: Api) -> Router<S> {
    Router::new()
        .route("/api/nbrouter/status", get(status))
        .route("/api/nbrouter/config", put(set_router_url))
        .route("/api/nbrouter/accounts/import", post(import_account))
        .route("/api/nbrouter/key", delete(forget_key))
        .route("/api/nbrouter/vouchers/redeem", post(redeem_voucher))
        .route("/api/nbrouter/receipts", get(receipts))
        .route("/api/tailscale/web-access", get(web_access).put(set_web_access))
        .route("/api/tailscale/serve/enable", post(enable_serve))
        .route("/api/tailscale/pair-tokens", post(create_pair_token))
        .route("/api/tailscale/pair-tokens/{id}", delete(revoke_pair_token))
        .route("/api/tailscale/website-approval", get(website_to_approve).post(approve_website))
        .route("/api/tailscale/discover", get(discover))
        .route("/api/tailscale/answers", get(answers))
        .route("/api/auth/ws-ticket", post(ws_ticket))
        .with_state(api)
}

struct ApiError {
    status: StatusCode,
    code: Option<String>,
    message: String,
}

impl ApiError {
    fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self { status, code: None, message: message.into() }
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(error: anyhow::Error) -> Self {
        if let Some(refusal) = error.downcast_ref::<NBRouterHttpError>() {
            let outer = error.to_string();
            let message = if outer == refusal.to_string() { refusal.message.clone() } else { outer };
            // A 401 from here means that the website has to pair again, so the router's becomes a 502.
            let status = StatusCode::from_u16(refusal.status)
                .ok()
                .filter(|status| status.is_client_error() && *status != StatusCode::UNAUTHORIZED)
                .unwrap_or(StatusCode::BAD_GATEWAY);
            return Self { status, code: Some(refusal.code.clone()), message };
        }
        if error.downcast_ref::<reqwest::Error>().is_some() {
            return Self::new(StatusCode::BAD_GATEWAY, error.to_string());
        }
        Self::new(StatusCode::BAD_REQUEST, format!("{error:#}"))
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "ok": false, "error": self.message, "code": self.code }))).into_response()
    }
}

type Answer<T> = Result<Json<T>, ApiError>;

/// Admits only a program or window on this computer. A website paired with this computer runs in a
/// browser here too, so it is refused by its pairing.
struct ThisComputer;

impl<S: Send + Sync> FromRequestParts<S> for ThisComputer {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, ApiError> {
        if parts.extensions.get::<Caller>() == Some(&Caller::Local) {
            return Ok(Self);
        }
        Err(ApiError::new(StatusCode::FORBIDDEN, "This can only be done on the computer itself"))
    }
}

/// Admits the owner on this computer or on another of their Tailscale devices, which `access::guard`
/// has already checked, but never a website. Those devices can use this computer in full, so letting
/// them approve the website gives them nothing new.
struct Owner;

impl<S: Send + Sync> FromRequestParts<S> for Owner {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, ApiError> {
        if matches!(parts.extensions.get::<Caller>(), Some(Caller::Local | Caller::Tailnet { .. } | Caller::Linked { .. })) {
            return Ok(Self);
        }
        Err(ApiError::new(StatusCode::FORBIDDEN, "Only this computer's owner can allow a website"))
    }
}

fn done() -> Json<Value> {
    Json(json!({ "ok": true }))
}

// ---------------------------------------------------------------------------
// NBRouter wallet
// ---------------------------------------------------------------------------

/// Where the account key is kept. Each call starts a program, so they run off the async threads.
trait SavedKey: Send + Sync {
    fn load(&self) -> Option<String>;
    fn save(&self, key: &str) -> Result<()>;
    fn delete(&self) -> Result<()>;
    /// True when the key comes from the environment, where NB Code can't remove it.
    fn is_fixed(&self) -> bool;
}

struct Keychain;

impl SavedKey for Keychain {
    fn load(&self) -> Option<String> {
        nbrouter::resolve_api_key()
    }

    fn save(&self, key: &str) -> Result<()> {
        nbrouter::save_api_key_to_keychain(key)
    }

    fn delete(&self) -> Result<()> {
        nbrouter::delete_api_key_from_keychain()
    }

    fn is_fixed(&self) -> bool {
        std::env::var("NBROUTER_API_KEY").is_ok_and(|key| !key.trim().is_empty())
    }
}

/// Lists the router at this address among the chat providers, or takes NBRouter off the list.
fn offer_in_chat(router_url: Option<&str>) -> Result<()> {
    let mut settings = nb_core::edit_user_settings();
    settings.custom_providers.retain(|provider| provider.id != nbrouter::NBROUTER_PROVIDER_ID);
    settings.custom_providers.extend(router_url.map(nbrouter::nbrouter_provider));
    nb_core::save_user_settings(&settings)
}

type OfferInChat = dyn Fn(Option<&str>) -> Result<()> + Send + Sync;

struct Wallet {
    data_dir: PathBuf,
    saved_key: Box<dyn SavedKey>,
    offer_in_chat: Box<OfferInChat>,
    /// Held while the key or the router address changes, so that a new key never replaces another
    /// or ends up with a router it wasn't meant for.
    changing: Mutex<()>,
}

impl Wallet {
    async fn with_key<T: Send + 'static>(self: &Arc<Self>, work: impl FnOnce(&dyn SavedKey) -> T + Send + 'static) -> Result<T> {
        let wallet = self.clone();
        tokio::task::spawn_blocking(move || work(wallet.saved_key.as_ref())).await.context("the Keychain did not answer")
    }

    async fn key(self: &Arc<Self>) -> Result<Option<String>> {
        self.with_key(|saved| saved.load()).await
    }

    fn router_url(&self) -> String {
        nbrouter::load_configured_router_url(&self.data_dir)
    }

    fn client(&self) -> Result<NBRouterClient> {
        NBRouterClient::new(self.router_url())
    }

    /// The router and the key of the connected account.
    async fn account(self: &Arc<Self>) -> Result<(NBRouterClient, String), ApiError> {
        let Some(key) = self.key().await? else {
            return Err(ApiError::new(StatusCode::CONFLICT, "Connect an NBRouter key first"));
        };
        Ok((self.client()?, key))
    }

    /// Offers the router's models in chat, or takes them away. A failure is only logged: the key is
    /// saved or gone either way.
    fn list_models(&self, router_url: Option<&str>) {
        if let Err(e) = (self.offer_in_chat)(router_url) {
            tracing::warn!("could not update the NBRouter entry in the chat providers: {e:#}");
        }
    }

    /// Starts a change that is only safe while no key is connected.
    async fn change_unconnected(self: &Arc<Self>, refusal: &str) -> Result<MutexGuard<'_, ()>, ApiError> {
        let changing = self.changing.lock().await;
        match self.key().await? {
            Some(_) => Err(ApiError::new(StatusCode::CONFLICT, refusal)),
            None => Ok(changing),
        }
    }

    async fn status(self: &Arc<Self>) -> Result<WalletStatus, ApiError> {
        let client = self.client()?;
        let mut status = WalletStatus { configured: false, router_url: client.router_url().to_string(), key_prefix: None, balance: None };
        // Without an account nothing is sent to the router.
        if let Some(key) = self.key().await? {
            let balance = client.get_balance(&key).await;
            status.configured = true;
            status.key_prefix = Some(nbrouter::mask_key_prefix(&key));
            status.balance = balance.inspect_err(|e| tracing::warn!("no NBRouter balance: {e:#}")).ok();
        }
        Ok(status)
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct WalletStatus {
    configured: bool,
    router_url: String,
    key_prefix: Option<String>,
    balance: Option<BalanceInfo>,
}

async fn status(State(api): State<Api>) -> Answer<WalletStatus> {
    Ok(Json(api.wallet.status().await?))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConfigReq {
    router_url: String,
}

/// The saved key would go to whatever address is set here, so the two never change together.
async fn set_router_url(_: ThisComputer, State(api): State<Api>, Json(req): Json<ConfigReq>) -> Answer<Value> {
    let router_url = nbrouter::normalize_router_url(Some(&req.router_url))?;
    if router_url != api.wallet.router_url() {
        let refusal = "Disconnect this key before changing the router address, so it is never sent to another router";
        let _changing = api.wallet.change_unconnected(refusal).await?;
        nbrouter::save_configured_router_url(&api.wallet.data_dir, &router_url)?;
    }
    Ok(Json(json!({ "ok": true, "routerUrl": router_url })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImportReq {
    account_key: String,
}

async fn import_account(State(api): State<Api>, Json(req): Json<ImportReq>) -> Answer<WalletStatus> {
    let key = req.account_key.trim().to_string();
    {
        let _changing = api.wallet.change_unconnected("A key is already connected. Disconnect it first").await?;
        api.wallet.client()?.get_balance(&key).await?;
        api.wallet.with_key(move |saved| saved.save(&key)).await??;
        api.wallet.list_models(Some(&api.wallet.router_url()));
    }
    Ok(Json(api.wallet.status().await?))
}

async fn forget_key(State(api): State<Api>) -> Answer<Value> {
    if api.wallet.saved_key.is_fixed() {
        let reason = "This key comes from the NBROUTER_API_KEY setting. Remove that setting first";
        return Err(ApiError::new(StatusCode::CONFLICT, reason));
    }
    let _changing = api.wallet.changing.lock().await;
    api.wallet.with_key(|saved| saved.delete()).await??;
    api.wallet.list_models(None);
    Ok(done())
}

#[derive(Deserialize)]
struct RedeemReq {
    code: String,
}

async fn redeem_voucher(State(api): State<Api>, Json(req): Json<RedeemReq>) -> Answer<VoucherRedeemResult> {
    let (client, key) = api.wallet.account().await?;
    Ok(Json(client.redeem_voucher(&key, &req.code).await?))
}

#[derive(Serialize)]
struct Receipts {
    receipts: Vec<UsageReceipt>,
}

async fn receipts(State(api): State<Api>) -> Answer<Receipts> {
    let (client, key) = api.wallet.account().await?;
    Ok(Json(Receipts { receipts: client.list_receipts(&key).await? }))
}

// ---------------------------------------------------------------------------
// Web access and pairing
// ---------------------------------------------------------------------------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ActiveToken {
    id: String,
    label: String,
    scopes: Vec<Scope>,
    created_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
    last_used_at: Option<DateTime<Utc>>,
}

impl From<PairToken> for ActiveToken {
    fn from(token: PairToken) -> Self {
        Self {
            id: token.id,
            label: token.label,
            scopes: token.scopes,
            created_at: token.created_at,
            expires_at: token.expires_at,
            last_used_at: token.last_used_at,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct WebAccessState {
    enabled: bool,
    allowed_origin: String,
    tailscale_url: Option<String>,
    tailscale_serve_active: bool,
    active_tokens: Vec<ActiveToken>,
}

impl Api {
    async fn web_access_state(&self) -> WebAccessState {
        let config = self.web.config();
        let tailscale_url = self.tailscale.served_url().await;
        WebAccessState {
            enabled: config.enabled,
            allowed_origin: config.allowed_origin,
            tailscale_serve_active: tailscale_url.is_some(),
            tailscale_url,
            active_tokens: self.web.active_tokens().into_iter().map(ActiveToken::from).collect(),
        }
    }
}

async fn web_access(_: ThisComputer, State(api): State<Api>) -> Json<WebAccessState> {
    Json(api.web_access_state().await)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WebAccessReq {
    enabled: bool,
    allowed_origin: Option<String>,
}

async fn set_web_access(_: ThisComputer, State(api): State<Api>, Json(req): Json<WebAccessReq>) -> Answer<WebAccessState> {
    api.web.configure(Some(req.enabled), req.allowed_origin.as_deref())?;
    Ok(Json(api.web_access_state().await))
}

async fn enable_serve(_: ThisComputer, State(api): State<Api>) -> Answer<WebAccessState> {
    api.tailscale.serve().await?;
    Ok(Json(api.web_access_state().await))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PairTokenReq {
    label: String,
    ttl_days: Option<i64>,
    scopes: Option<Vec<Scope>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CreatedPairToken {
    id: String,
    label: String,
    token: String,
    expires_at: DateTime<Utc>,
    pair_url: Option<String>,
}

/// The link carries the token after `#`, which browsers don't send to the website's server.
fn pair_url(allowed_origin: &str, machine: &str, token: &str) -> String {
    let machine: String = reqwest::Url::parse_with_params("https://x/", [("connect", machine)])
        .ok()
        .and_then(|url| url.query().map(str::to_string))
        .unwrap_or_default();
    format!("{allowed_origin}/#{machine}&token={token}")
}

async fn create_pair_token(_: ThisComputer, State(api): State<Api>, Json(req): Json<PairTokenReq>) -> Answer<CreatedPairToken> {
    let scopes = req.scopes.unwrap_or_else(|| Scope::ALL.to_vec());
    let (token, record) = api.web.create_token(&req.label, &scopes, req.ttl_days.unwrap_or(DEFAULT_TOKEN_DAYS))?;
    let origin = api.web.config().allowed_origin;
    let pair_url = api.tailscale.served_url().await.map(|machine| pair_url(&origin, &machine, &token));
    Ok(Json(CreatedPairToken { id: record.id, label: record.label, token, expires_at: record.expires_at, pair_url }))
}

async fn website_to_approve(_: Owner, State(api): State<Api>) -> Json<Value> {
    Json(json!({ "website": api.web.config().allowed_origin }))
}

#[derive(Deserialize)]
struct ApprovalReq {
    label: String,
    /// The pairing this browser got here last time.
    replaces: Option<String>,
}

/// Pairs the website from this computer's own page, which only the owner can open. The answer names
/// the website, so the page sends the token there and nowhere a link asked for.
async fn approve_website(_: Owner, State(api): State<Api>, Json(req): Json<ApprovalReq>) -> Answer<Value> {
    let was_on = api.web.config().enabled;
    let website = api.web.configure(Some(true), None)?.allowed_origin;
    if let Some(id) = &req.replaces {
        api.web.revoke_token(id)?;
    }
    let made = api.web.create_token(&req.label, &Scope::ALL, DEFAULT_TOKEN_DAYS);
    if made.is_err() && !was_on {
        api.web.configure(Some(false), None)?;
    }
    let (token, record) = made?;
    Ok(Json(json!({ "website": website, "token": token, "id": record.id })))
}

async fn revoke_pair_token(_: ThisComputer, State(api): State<Api>, Path(id): Path<String>) -> Answer<Value> {
    if !api.web.revoke_token(&id)? {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "That pairing has already ended"));
    }
    Ok(done())
}

/// A website asks this to see whether its pairing is still good. Being let in is the whole answer.
async fn discover() -> Json<Value> {
    done()
}

#[derive(Deserialize)]
struct AnswersReq {
    url: String,
}

/// Whether anything answers at another computer's Tailscale address. NB Code's own page asks this way,
/// because it may only talk to the computer it came from.
async fn answers(_: Owner, Query(req): Query<AnswersReq>) -> Answer<Value> {
    let url = reqwest::Url::parse(&req.url).ok();
    let url = url.filter(|url| url.scheme() == "https" && url.host_str().is_some_and(|host| host.ends_with(".ts.net")));
    let url = url.ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "That isn't a Tailscale address"))?;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(6))
        .build()
        .context("could not look for that computer")?;
    let answer = match client.get(url).send().await {
        Ok(_) => "yes",
        Err(error) if error.is_timeout() => "silent",
        Err(_) => "refused",
    };
    Ok(Json(json!({ "answer": answer })))
}

#[derive(Deserialize)]
struct WsTicketReq {
    path: String,
}

async fn ws_ticket(State(api): State<Api>, website: Option<Extension<PairedWebsite>>, Json(req): Json<WsTicketReq>) -> Answer<Value> {
    let Some(Extension(website)) = website else {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "Only a paired website needs a connection ticket"));
    };
    let ticket = api.web.issue_ws_ticket(&website.token_id, &req.path)?;
    Ok(Json(json!({ "ticket": ticket, "path": req.path, "expiresInSecs": TICKET_TTL.as_secs() })))
}

// ---------------------------------------------------------------------------
// Tailscale
// ---------------------------------------------------------------------------

/// The Tailscale command line, and the port NB Code listens on.
#[derive(Clone)]
struct Tailscale {
    program: String,
    port: u16,
}

impl Tailscale {
    fn installed() -> Self {
        let program = ["/Applications/Tailscale.app/Contents/MacOS/Tailscale", "/usr/local/bin/tailscale", "/opt/homebrew/bin/tailscale"]
            .into_iter()
            .find(|path| std::path::Path::new(path).is_file())
            .unwrap_or("tailscale");
        let port = std::env::var("NB_CODE_BIND").ok().and_then(|bind| bind.rsplit(':').next()?.parse().ok());
        Self { program: program.into(), port: port.unwrap_or(DEFAULT_PORT) }
    }

    /// Runs one command. `serve` waits for someone to approve it on tailscale.com when the network
    /// doesn't allow it yet, so whatever it printed by the time limit becomes the error.
    async fn run(&self, args: &[&str], limit: Duration) -> Result<Vec<u8>> {
        let mut child = tokio::process::Command::new(&self.program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .context("Tailscale is not installed on this computer")?;
        let (mut stdout, mut stderr) = (child.stdout.take().context("no output")?, child.stderr.take().context("no output")?);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let finished = tokio::time::timeout(limit, async {
            tokio::try_join!(stdout.read_to_end(&mut out), stderr.read_to_end(&mut err))?;
            child.wait().await
        })
        .await;
        if let Ok(status) = finished
            && status.context("Tailscale did not answer")?.success()
        {
            return Ok(out);
        }
        out.extend(err);
        let said = String::from_utf8_lossy(&out).split_whitespace().collect::<Vec<_>>().join(" ");
        bail!("Tailscale could not do this: {}", if said.is_empty() { "it did not answer in time" } else { &said })
    }

    async fn serve_config(&self) -> Result<Value> {
        let raw = self.run(&["serve", "status", "--json"], Duration::from_secs(3)).await?;
        serde_json::from_slice(&raw).context("Tailscale gave an answer NB Code does not understand")
    }

    /// The private HTTPS address other devices open, or `None` while there isn't one.
    async fn served_url(&self) -> Option<String> {
        served_url(&self.serve_config().await.ok()?, self.port)
    }

    /// Gives NB Code a private HTTPS address, unless it has one. Never replaces another app's.
    async fn serve(&self) -> Result<()> {
        let config = self.serve_config().await?;
        if served_url(&config, self.port).is_some() {
            return Ok(());
        }
        if !config["TCP"]["443"].is_null() {
            bail!("Another app already uses this computer's Tailscale address. Turn that off in Tailscale first");
        }
        self.run(&["serve", "--bg", &crate::phone::way_here(self.port)], Duration::from_secs(20)).await?;
        if self.served_url().await.is_none() {
            bail!("Tailscale did not turn on the address. Check that Tailscale is connected, then try again");
        }
        Ok(())
    }
}

/// Finds the HTTPS address that leads to NB Code in `tailscale serve status --json`.
fn served_url(config: &Value, port: u16) -> Option<String> {
    let here = crate::phone::way_here(port);
    let (_, host, public) = config["Web"]
        .as_object()?
        .iter()
        .filter(|(_, site)| site["Handlers"]["/"]["Proxy"].as_str().is_some_and(|to| to.trim_end_matches('/') == here))
        .filter_map(|(address, _)| {
            let (host, public) = address.rsplit_once(':')?;
            let secure = config["TCP"][public]["HTTPS"] == true;
            secure.then_some((public != "443", host, public))
        })
        .min()?;
    Some(if public == "443" { format!("https://{host}") } else { format!("https://{host}:{public}") })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::phone::way_here;
    use axum::body::Body;
    use axum::extract::Request;
    use axum::http::Method;
    use axum::middleware::{Next, from_fn};
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Mutex as StdMutex;
    use tower::ServiceExt;

    const PORT: u16 = 7337;
    const KEY: &str = "nbr_sub_0123456789abcdef0123456789abcdef_secretsecretsecretsecretsecretse";

    /// Stands in for the Keychain, so tests never touch the real one.
    #[derive(Default)]
    struct MemoryKey {
        key: Arc<StdMutex<Option<String>>>,
        fixed: bool,
    }

    impl SavedKey for MemoryKey {
        fn load(&self) -> Option<String> {
            self.key.lock().unwrap().clone()
        }

        fn save(&self, key: &str) -> Result<()> {
            *self.key.lock().unwrap() = Some(key.into());
            Ok(())
        }

        fn delete(&self) -> Result<()> {
            *self.key.lock().unwrap() = None;
            Ok(())
        }

        fn is_fixed(&self) -> bool {
            self.fixed
        }
    }

    struct Fixture {
        api: Api,
        dir: PathBuf,
        key: Arc<StdMutex<Option<String>>>,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn served_at(address: &str, target: &str) -> Value {
        let port = address.rsplit(':').next().unwrap();
        json!({ "TCP": { port: { "HTTPS": true } }, "Web": { address: { "Handlers": { "/": { "Proxy": target } } } } })
    }

    /// A stand-in `tailscale` that reports `served` and, once `serve --bg` runs, `after`.
    fn fixture(served: &Value, after: &Value) -> Fixture {
        let dir = std::env::temp_dir().join(nb_core::new_id("nbrouter-api-test"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("now.json"), served.to_string()).unwrap();
        std::fs::write(dir.join("after.json"), after.to_string()).unwrap();
        let program = dir.join("tailscale");
        let script =
            "#!/bin/sh\ncd \"$(dirname \"$0\")\"\n[ \"$2\" = status ] && exec cat now.json\necho \"$@\" >> ran\ncp after.json now.json\n";
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        let web = WebPairingStore::open(dir.join("web-pairing.json"));
        let tailscale = Tailscale { program: program.to_str().unwrap().into(), port: PORT };
        let key = MemoryKey::default().key;
        let wallet = wallet(&dir, MemoryKey { key: key.clone(), fixed: false });
        Fixture { api: Api { web, tailscale, wallet }, dir, key }
    }

    fn wallet(dir: &std::path::Path, saved_key: MemoryKey) -> Arc<Wallet> {
        let offered = dir.join("offered");
        let offer_in_chat = Box::new(move |url: Option<&str>| Ok(std::fs::write(&offered, url.unwrap_or("nothing"))?));
        Arc::new(Wallet { data_dir: dir.into(), saved_key: Box::new(saved_key), offer_in_chat, changing: Mutex::new(()) })
    }

    /// The router offered in chat, `"nothing"` once it was taken off the list.
    fn offered(f: &Fixture) -> Option<String> {
        std::fs::read_to_string(f.dir.join("offered")).ok()
    }

    fn plain() -> Fixture {
        fixture(&json!({}), &json!({}))
    }

    fn request(method: Method, path: &str, body: &Value) -> Request {
        let builder = Request::builder().method(method).uri(path).header("content-type", "application/json");
        builder.body(Body::from(body.to_string())).unwrap()
    }

    async fn answer(response: Response) -> (StatusCode, Value) {
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
        (status, serde_json::from_slice(&body).unwrap_or_default())
    }

    async fn call(f: &Fixture, caller: Option<Caller>, method: Method, path: &str, body: Value) -> (StatusCode, Value) {
        let mut req = request(method, path, &body);
        if let Some(caller) = caller {
            req.extensions_mut().insert(caller);
        }
        answer(routes_with::<()>(f.api.clone()).oneshot(req).await.unwrap()).await
    }

    async fn local(f: &Fixture, method: Method, path: &str, body: Value) -> (StatusCode, Value) {
        call(f, Some(Caller::Local), method, path, body).await
    }

    fn owner_elsewhere() -> Caller {
        Caller::Tailnet { login: "owner@example.com".into(), address: "100.64.0.9".into() }
    }

    /// Sends a request as the configured website does, through the pairing check.
    async fn from_website(f: &Fixture, token: &str, method: Method, path: &str, body: Value) -> (StatusCode, Value) {
        let web = f.api.web.clone();
        let origin = web.config().allowed_origin;
        let app = routes_with::<()>(f.api.clone()).layer(from_fn(move |mut req: Request, next: Next| {
            let (web, origin) = (web.clone(), origin.clone());
            async move {
                req.extensions_mut().insert(Caller::Local);
                crate::web_pairing::admit(web, &Caller::Local, &origin, std::future::ready(Ok(None)), req, next).await
            }
        }));
        let mut req = request(method, path, &body);
        req.headers_mut().insert("x-nb-pair-token", token.parse().unwrap());
        answer(app.oneshot(req).await.unwrap()).await
    }

    fn computer_only() -> [(Method, &'static str, Value); 5] {
        [
            (Method::GET, "/api/tailscale/web-access", json!({})),
            (Method::PUT, "/api/tailscale/web-access", json!({ "enabled": true })),
            (Method::POST, "/api/tailscale/serve/enable", json!({})),
            (Method::POST, "/api/tailscale/pair-tokens", json!({ "label": "x" })),
            (Method::DELETE, "/api/tailscale/pair-tokens/pair_1", json!({})),
        ]
    }

    #[tokio::test]
    async fn the_owner_can_approve_the_website_from_any_device_but_no_website_can() {
        let f = plain();
        let path = "/api/tailscale/website-approval";
        let ask = json!({ "label": "Phone" });
        assert_eq!(call(&f, None, Method::POST, path, ask.clone()).await.0, StatusCode::FORBIDDEN);
        assert_ne!(call(&f, Some(Caller::Local), Method::POST, path, json!({ "label": " " })).await.0, StatusCode::OK);
        assert!(!f.api.web.config().enabled, "a refused approval changes nothing");
        for caller in [Caller::Local, owner_elsewhere()] {
            let (_, shown) = call(&f, Some(caller.clone()), Method::GET, path, json!({})).await;
            let (status, given) = call(&f, Some(caller), Method::POST, path, ask.clone()).await;
            assert_eq!((status, &given["website"]), (StatusCode::OK, &shown["website"]));
            let token = given["token"].as_str().unwrap();
            assert_eq!(from_website(&f, token, Method::GET, "/api/tailscale/discover", json!({})).await.0, StatusCode::OK);
            for method in [Method::GET, Method::POST] {
                assert_eq!(from_website(&f, token, method, path, ask.clone()).await.0, StatusCode::FORBIDDEN);
            }
        }
        let [old, other] = &f.api.web.active_tokens()[..] else { panic!("each approval makes one pairing") };
        let again = json!({ "label": "Phone", "replaces": old.id });
        let (_, given) = call(&f, Some(owner_elsewhere()), Method::POST, path, again).await;
        let left: Vec<String> = f.api.web.active_tokens().into_iter().map(|t| t.id).collect();
        assert_eq!(left, [other.id.as_str(), given["id"].as_str().unwrap()], "the same browser keeps one pairing");

        f.api.web.configure(Some(false), None).unwrap();
        let _ = call(&f, Some(Caller::Local), Method::POST, path, ask).await;
        assert_eq!(f.api.web.active_tokens().len(), 1, "allowing one browser doesn't bring back the others");
    }

    #[tokio::test]
    async fn looks_only_for_tailscale_computers_and_only_for_the_owner() {
        let f = plain();
        for url in ["https://example.com", "http://mac.example.ts.net", "https://ts.net.example.com", "file:///etc/passwd", "x"] {
            let path = format!("/api/tailscale/answers?url={url}");
            assert_eq!(local(&f, Method::GET, &path, json!({})).await.0, StatusCode::BAD_REQUEST, "{url}");
            assert_eq!(call(&f, Some(Caller::Website), Method::GET, &path, json!({})).await.0, StatusCode::FORBIDDEN, "{url}");
        }
    }

    #[tokio::test]
    async fn pairing_is_managed_only_at_this_computer() {
        let f = plain();
        for (method, path, body) in computer_only() {
            for caller in [Some(owner_elsewhere()), None] {
                let (status, answer) = call(&f, caller.clone(), method.clone(), path, body.clone()).await;
                assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path} {caller:?}");
                assert_eq!(answer["ok"], false);
            }
        }
        assert!(!f.api.web.config().enabled);
        assert!(!f.dir.join("ran").exists(), "a refused caller must not run tailscale");
    }

    #[tokio::test]
    async fn a_paired_website_on_this_computer_cannot_manage_pairing() {
        let f = plain();
        f.api.web.configure(Some(true), None).unwrap();
        let (token, _) = f.api.web.create_token("Laptop", &Scope::ALL, 30).unwrap();
        for (method, path, body) in computer_only() {
            let (status, _) = from_website(&f, &token, method.clone(), path, body).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}");
        }
        assert_eq!(f.api.web.active_tokens().len(), 1);
    }

    #[tokio::test]
    async fn web_access_is_off_until_it_is_turned_on_here() {
        let f = plain();
        let off = json!({
            "enabled": false,
            "allowedOrigin": "https://code.norfbay.ai",
            "tailscaleUrl": null,
            "tailscaleServeActive": false,
            "activeTokens": [],
        });
        assert_eq!(local(&f, Method::GET, "/api/tailscale/web-access", json!({})).await, (StatusCode::OK, off));

        let bad = json!({ "enabled": true, "allowedOrigin": "https://*.norfbay.ai" });
        assert_eq!(local(&f, Method::PUT, "/api/tailscale/web-access", bad).await.0, StatusCode::BAD_REQUEST);
        assert!(!f.api.web.config().enabled);

        let (status, on) = local(&f, Method::PUT, "/api/tailscale/web-access", json!({ "enabled": true })).await;
        assert_eq!((status, &on["enabled"]), (StatusCode::OK, &json!(true)));
    }

    #[tokio::test]
    async fn a_pairing_is_made_listed_and_revoked() {
        let f = fixture(&served_at("mac.tail1.ts.net:443", &way_here(PORT)), &json!({}));
        let tokens = "/api/tailscale/pair-tokens";
        assert_eq!(local(&f, Method::POST, tokens, json!({ "label": "Laptop" })).await.0, StatusCode::BAD_REQUEST);
        f.api.web.configure(Some(true), None).unwrap();
        assert_eq!(
            local(&f, Method::POST, tokens, json!({ "label": "x", "scopes": ["everything"] })).await.0,
            StatusCode::UNPROCESSABLE_ENTITY
        );

        let made = json!({ "label": "Laptop", "ttlDays": 7, "scopes": ["workspace:read"] });
        let (status, created) = local(&f, Method::POST, tokens, made).await;
        assert_eq!(status, StatusCode::OK);
        let token = created["token"].as_str().unwrap();
        let link = format!("https://code.norfbay.ai/#connect=https%3A%2F%2Fmac.tail1.ts.net&token={token}");
        assert_eq!(created["pairUrl"], link);

        let (_, state) = local(&f, Method::GET, "/api/tailscale/web-access", json!({})).await;
        assert!(!state.to_string().contains(token), "a token is shown only once");
        let listed = &state["activeTokens"][0];
        assert_eq!(listed["scopes"], json!(["workspace:read"]));
        assert_eq!(listed["expiresAt"], created["expiresAt"]);
        assert!(listed["createdAt"].is_string() && listed["lastUsedAt"].is_null());
        assert!(!state.to_string().to_lowercase().contains("hash"));

        let path = format!("{tokens}/{}", created["id"].as_str().unwrap());
        assert_eq!(local(&f, Method::DELETE, &path, json!({})).await, (StatusCode::OK, json!({ "ok": true })));
        assert_eq!(local(&f, Method::DELETE, &path, json!({})).await.0, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn a_paired_website_gets_single_use_tickets_for_known_connections() {
        let f = plain();
        f.api.web.configure(Some(true), None).unwrap();
        let (token, record) = f.api.web.create_token("Laptop", &[Scope::Read], 30).unwrap();
        let path = "/api/events/ws";
        let (status, issued) = from_website(&f, &token, Method::POST, "/api/auth/ws-ticket", json!({ "path": path })).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!((&issued["path"], &issued["expiresInSecs"]), (&json!(path), &json!(60)));
        let ticket = issued["ticket"].as_str().unwrap();
        assert_eq!(f.api.web.consume_ws_ticket(ticket, path).unwrap(), record.id);
        assert!(f.api.web.consume_ws_ticket(ticket, path).is_err());

        for unknown in ["/api/projects", "/api/secrets/run", "https://evil.example/api/events/ws", ""] {
            let asked = json!({ "path": unknown });
            let (status, _) = from_website(&f, &token, Method::POST, "/api/auth/ws-ticket", asked).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{unknown}");
        }
        let unpaired = from_website(&f, "nb_pair_guess", Method::POST, "/api/auth/ws-ticket", json!({ "path": path })).await;
        assert_eq!(unpaired.0, StatusCode::UNAUTHORIZED);
        assert_eq!(local(&f, Method::POST, "/api/auth/ws-ticket", json!({ "path": path })).await.0, StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn discover_says_nothing_private() {
        let f = fixture(&served_at("mac.tail1.ts.net:7337", &way_here(PORT)), &json!({}));
        let (status, found) = call(&f, Some(owner_elsewhere()), Method::GET, "/api/tailscale/discover", json!({})).await;
        assert_eq!((status, found), (StatusCode::OK, json!({ "ok": true })));
    }

    #[tokio::test]
    async fn serve_is_turned_on_once_and_never_takes_over_another_app() {
        let here = served_at("mac.tail1.ts.net:443", &way_here(PORT));
        let enable = "/api/tailscale/serve/enable";

        let f = fixture(&json!({}), &here);
        for _ in 0..2 {
            let (status, state) = local(&f, Method::POST, enable, json!({})).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(state["tailscaleUrl"], "https://mac.tail1.ts.net");
            assert_eq!(state["tailscaleServeActive"], true);
        }
        assert_eq!(std::fs::read_to_string(f.dir.join("ran")).unwrap(), format!("serve --bg {}\n", way_here(PORT)));

        let f = fixture(&served_at("mac.tail1.ts.net:443", "http://127.0.0.1:3000"), &here);
        assert_eq!(local(&f, Method::POST, enable, json!({})).await.0, StatusCode::BAD_REQUEST);
        assert!(!f.dir.join("ran").exists());

        let f = plain();
        assert_eq!(local(&f, Method::POST, enable, json!({})).await.0, StatusCode::BAD_REQUEST, "it had no effect");
    }

    #[test]
    fn only_a_secure_address_that_leads_here_counts() {
        let config = |address: &str, target: &str| served_url(&served_at(address, target), PORT);
        assert_eq!(config("m.ts.net:443", &way_here(PORT)).as_deref(), Some("https://m.ts.net"));
        for other in ["http://127.0.0.1:7337", "http://127.0.0.1:7337/other", &way_here(3000)] {
            assert_eq!(config("m.ts.net:443", other), None, "{other}");
        }
        let mut insecure = served_at("m.ts.net:80", &way_here(PORT));
        insecure["TCP"] = json!({ "80": { "HTTP": true } });
        assert_eq!(served_url(&insecure, PORT), None);
        assert_eq!(served_url(&Value::Null, PORT), None);
    }

    #[tokio::test]
    async fn a_command_that_waits_for_approval_reports_what_it_said() {
        let shell = Tailscale { program: "/bin/sh".into(), port: PORT };
        let waiting = ["-c", "echo visit https://login.tailscale.com/f/serve; exec sleep 30"];
        let error = shell.run(&waiting, Duration::from_millis(500)).await.unwrap_err();
        assert!(error.to_string().contains("https://login.tailscale.com/f/serve"), "{error}");
        let missing = Tailscale { program: "/nonexistent/tailscale".into(), port: PORT };
        assert_eq!(missing.served_url().await, None);
    }

    /// A small NBRouter that knows one account and records each request it gets.
    async fn router(f: &Fixture) -> Arc<StdMutex<Vec<String>>> {
        let seen = Arc::new(StdMutex::new(Vec::new()));
        let log = seen.clone();
        let app = Router::new().fallback(move |req: Request| {
            let log = log.clone();
            async move {
                let (parts, body) = req.into_parts();
                let body = axum::body::to_bytes(body, 1 << 20).await.unwrap();
                let route = format!("{} {}", parts.method, parts.uri.path());
                log.lock().unwrap().push(format!("{route} {}", String::from_utf8_lossy(&body)));
                let known = parts.headers.get("authorization").is_some_and(|v| *v == format!("Bearer {KEY}"));
                let (status, reply) = match route.as_str() {
                    _ if !known => (401, json!({ "error": { "code": "invalid_api_key", "message": "API key is invalid" } })),
                    "GET /v1/billing/balance" => (200, json!({ "user_id": "a", "topup_code": "a", "balanceUsd": "4.50000000" })),
                    "GET /v1/billing/usage" => (200, json!({ "data": [] })),
                    "POST /v1/vouchers/redeem" => (200, json!({ "redeemed": true, "amountUsd": "5", "newBalanceUsd": "9.5" })),
                    _ => (404, json!({ "error": { "code": "not_found", "message": "No route" } })),
                };
                (StatusCode::from_u16(status).unwrap(), Json(reply))
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });
        nbrouter::save_configured_router_url(&f.dir, &url).unwrap();
        seen
    }

    #[tokio::test]
    async fn without_an_account_nothing_is_sent_to_the_router() {
        let f = plain();
        let seen = router(&f).await;
        let (code, status) = local(&f, Method::GET, "/api/nbrouter/status", json!({})).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!((&status["configured"], &status["balance"]), (&json!(false), &Value::Null));
        assert!(status["routerUrl"].as_str().unwrap().starts_with("http://127.0.0.1:"));
        assert_eq!(local(&f, Method::GET, "/api/nbrouter/receipts", json!({})).await.0, StatusCode::CONFLICT);
        assert!(seen.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn of_two_keys_sent_at_once_only_one_is_kept() {
        let f = plain();
        router(&f).await;
        let import = || local(&f, Method::POST, "/api/nbrouter/accounts/import", json!({ "accountKey": KEY }));
        let ((first, status), (second, _)) = tokio::join!(import(), import());
        assert_eq!((first, second), (StatusCode::OK, StatusCode::CONFLICT));
        assert_eq!(f.key.lock().unwrap().as_deref(), Some(KEY));
        assert_eq!((&status["balance"]["balanceUsd"], &status["balance"]["accountId"]), (&json!(4.5), &json!("a")));
        assert!(!status.to_string().contains(KEY) && !status.to_string().contains("secret"));
    }

    #[tokio::test]
    async fn only_a_key_the_router_accepts_is_saved() {
        let f = plain();
        router(&f).await;
        let import = |key: &str| local(&f, Method::POST, "/api/nbrouter/accounts/import", json!({ "accountKey": key }));
        let (code, answer) = import(&KEY.replace("secret", "guess0")).await;
        assert_eq!((code, &answer["code"]), (StatusCode::BAD_GATEWAY, &json!("invalid_api_key")));
        assert_eq!((f.key.lock().unwrap().clone(), offered(&f)), (None, None));
        let (code, status) = import(&format!(" {KEY}\n")).await;
        assert_eq!((code, &status["configured"]), (StatusCode::OK, &json!(true)));
        assert_eq!(f.key.lock().unwrap().as_deref(), Some(KEY));
        assert_eq!(offered(&f), Some(f.api.wallet.router_url()), "its models can be picked in chat");
        assert_eq!(import(KEY).await.0, StatusCode::CONFLICT);

        assert_eq!(local(&f, Method::DELETE, "/api/nbrouter/key", json!({})).await.0, StatusCode::OK);
        assert_eq!((f.key.lock().unwrap().clone(), offered(&f).as_deref()), (None, Some("nothing")));
    }

    #[tokio::test]
    async fn a_key_is_connected_even_if_its_models_cannot_be_listed() {
        let mut f = plain();
        router(&f).await;
        let saved_key = Box::new(MemoryKey { key: f.key.clone(), fixed: false });
        let offer_in_chat = Box::new(|_: Option<&str>| bail!("the disk is full"));
        f.api.wallet = Arc::new(Wallet { data_dir: f.dir.clone(), saved_key, offer_in_chat, changing: Mutex::new(()) });
        let (code, status) = local(&f, Method::POST, "/api/nbrouter/accounts/import", json!({ "accountKey": KEY })).await;
        assert_eq!((code, &status["configured"]), (StatusCode::OK, &json!(true)));
        assert_eq!(f.key.lock().unwrap().as_deref(), Some(KEY));
    }

    #[tokio::test]
    async fn a_connected_key_is_never_sent_to_another_router() {
        let f = plain();
        router(&f).await;
        let set = |url: &str| local(&f, Method::PUT, "/api/nbrouter/config", json!({ "routerUrl": url }));
        let current = f.api.wallet.router_url();
        *f.key.lock().unwrap() = Some(KEY.into());
        assert_eq!(set("https://evil.example").await.0, StatusCode::CONFLICT);
        assert_eq!(f.api.wallet.router_url(), current);
        assert_eq!(set(&current).await, (StatusCode::OK, json!({ "ok": true, "routerUrl": current })));

        *f.key.lock().unwrap() = None;
        let (body, path) = (json!({ "routerUrl": "https://evil.example" }), "/api/nbrouter/config");
        f.api.web.configure(Some(true), None).unwrap();
        let (token, _) = f.api.web.create_token("Laptop", &Scope::ALL, 1).unwrap();
        assert_eq!(from_website(&f, &token, Method::PUT, path, body.clone()).await.0, StatusCode::FORBIDDEN);
        assert_eq!(call(&f, Some(owner_elsewhere()), Method::PUT, path, body).await.0, StatusCode::FORBIDDEN);
        assert_eq!(f.api.wallet.router_url(), current, "the next key would go there");
        assert_eq!(set("http://router.example").await.0, StatusCode::BAD_REQUEST);
        assert_eq!(set("https://router.example/v1/").await.1["routerUrl"], "https://router.example");
    }

    #[tokio::test]
    async fn a_key_from_the_environment_is_left_alone() {
        let mut f = plain();
        let seen = router(&f).await;
        *f.key.lock().unwrap() = Some(KEY.into());
        f.api.wallet = wallet(&f.dir, MemoryKey { key: f.key.clone(), fixed: true });
        assert_eq!(local(&f, Method::DELETE, "/api/nbrouter/key", json!({})).await.0, StatusCode::CONFLICT);
        assert!(f.key.lock().unwrap().is_some() && seen.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn wallet_calls_reach_the_router_and_answer_as_the_app_expects() {
        let f = plain();
        let seen = router(&f).await;
        *f.key.lock().unwrap() = Some(KEY.into());
        let redeemed = local(&f, Method::POST, "/api/nbrouter/vouchers/redeem", json!({ "code": "nbv_1" })).await;
        assert_eq!(redeemed, (StatusCode::OK, json!({ "creditedUsd": 5.0, "balanceUsd": 9.5 })));
        assert_eq!(local(&f, Method::GET, "/api/nbrouter/receipts", json!({})).await.1, json!({ "receipts": [] }));
        assert_eq!(*seen.lock().unwrap(), [r#"POST /v1/vouchers/redeem {"voucher_code":"nbv_1"}"#, "GET /v1/billing/usage "]);
    }

    #[tokio::test]
    async fn an_unreachable_router_is_reported_and_status_still_works() {
        let f = plain();
        nbrouter::save_configured_router_url(&f.dir, "http://127.0.0.1:1").unwrap();
        *f.key.lock().unwrap() = Some(KEY.into());
        let (code, answer) = local(&f, Method::GET, "/api/nbrouter/receipts", json!({})).await;
        assert_eq!((code, &answer["error"]), (StatusCode::BAD_GATEWAY, &json!("Could not reach the router")));
        let (code, status) = local(&f, Method::GET, "/api/nbrouter/status", json!({})).await;
        assert_eq!((code, &status["configured"], &status["balance"]), (StatusCode::OK, &json!(true), &Value::Null));
    }
}
