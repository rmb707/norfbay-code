//! Client for an NBRouter deployment: encrypted chat requests, account wallet and voice.
//!
//! - A chat is encrypted on this device for the machine that runs the model, and so is its reply. The
//!   router can't read either (see `machine_seal`). Recordings and text for speech rely on TLS alone.
//! - The account key lives only in the environment or the macOS Keychain. The config file on disk
//!   holds the router URL and nothing else.
//! - A key only spends credit. Accounts, payments and keys are managed on the router's own page.
//! - The router speaks snake_case JSON with money as decimal strings. The types returned here
//!   serialize to camelCase with numbers, as the app's web contracts expect.

use crate::machine_seal::{self, MACHINES, SealedChat};
use anyhow::{Context, Result, anyhow, bail};
use chrono::{NaiveDateTime, Utc};
use nb_core::{ProviderDriverKind, ProviderInstanceConfig};
use reqwest::header::{CONTENT_TYPE, HeaderMap};
use reqwest::{Client, Method, RequestBuilder, Response, Url};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::LazyLock;
use std::time::Duration;

pub const DEFAULT_NBROUTER_URL: &str = "https://router.norfbay.ai";
/// ID of the NBRouter entry in the provider list.
pub const NBROUTER_PROVIDER_ID: &str = "nbrouter";

const CONFIG_FILE: &str = "nbrouter-config.json";
const API_KEY_ENV: &str = "NBROUTER_API_KEY";
const KEYCHAIN_SERVICE: &str = "nbrouter-api-key";
const KEYCHAIN_ACCOUNT: &str = "default";
const SECURITY_BIN: &str = "/usr/bin/security";
const KEYCHAIN_ITEM_NOT_FOUND: i32 = 44;

/// How long a reply may get when nobody chose a limit, and the longest the router allows.
const REPLY_TOKENS: u64 = 32_768;
const MAX_REPLY_TOKENS: u64 = 65_536;
/// The router's line at the end of a reply that it cut because the credit ran out.
pub(crate) const CUT_NOTICE: &str = ": cut at the token limit";
/// Good with code and tools.
const DEFAULT_MODEL: &str = "near/qwen3.8-27b";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const AUDIO_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_AUDIO_BYTES: usize = 25 * 1024 * 1024;
const STT_MODEL: &str = "nb/stt-private";
const TTS_MODEL: &str = "nb/tts-private";
/// Cloud voice is only offered at this level, and the router never goes below the one it is asked for.
const VOICE_TIER: (&str, &str) = ("X-NB-Privacy-Tier", "zdr_speed");

/// One dollar in the router's fixed-point ledger units (NUMERIC(18, 8)).
const USD_UNITS: f64 = 100_000_000.0;
const MAX_USD: f64 = 9_999_999_999.0;

// ---------------------------------------------------------------------------
// Router URL
// ---------------------------------------------------------------------------

/// Validates a router URL and returns it without a trailing slash or `/v1` suffix.
/// Only HTTPS is accepted, except plain HTTP to this computer for local development.
pub fn normalize_router_url(url: Option<&str>) -> Result<String> {
    let raw = url.map(str::trim).filter(|s| !s.is_empty()).unwrap_or(DEFAULT_NBROUTER_URL);
    let parsed = Url::parse(raw).map_err(|e| anyhow!("Router URL is not valid: {e}"))?;
    let host = parsed.host_str().unwrap_or_default();
    match parsed.scheme() {
        "https" => {}
        "http" if matches!(host, "127.0.0.1" | "localhost") => {}
        _ => bail!("Router URL must start with https:// (http:// works only for this computer)"),
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        bail!("Router URL must not contain a user name or password");
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        bail!("Router URL must not contain a query or fragment");
    }
    let trimmed = parsed.as_str().trim_end_matches('/');
    Ok(trimmed.strip_suffix("/v1").unwrap_or(trimmed).trim_end_matches('/').to_string())
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RouterConfigFile {
    router_url: String,
}

/// Returns the saved router URL, or the default when none is saved or the file is unusable.
pub fn load_configured_router_url(data_dir: &Path) -> String {
    std::fs::read(data_dir.join(CONFIG_FILE))
        .ok()
        .and_then(|raw| serde_json::from_slice::<RouterConfigFile>(&raw).ok())
        .and_then(|cfg| normalize_router_url(Some(&cfg.router_url)).ok())
        .unwrap_or_else(|| DEFAULT_NBROUTER_URL.to_string())
}

/// Validates and saves the router URL, returning the normalized form. No secret is ever written.
pub fn save_configured_router_url(data_dir: &Path, url: &str) -> Result<String> {
    let router_url = normalize_router_url(Some(url))?;
    std::fs::create_dir_all(data_dir).context("could not create the NB Code data folder")?;
    let body = serde_json::to_vec_pretty(&RouterConfigFile { router_url: router_url.clone() })?;
    let staged = data_dir.join(format!("{CONFIG_FILE}.{}.tmp", std::process::id()));
    std::fs::write(&staged, body).context("could not write the router settings")?;
    std::fs::rename(&staged, data_dir.join(CONFIG_FILE)).context("could not save the router settings")?;
    Ok(router_url)
}

/// The provider entry to add once someone connects an account. Nothing adds it by default.
pub fn nbrouter_provider(router_url: &str) -> ProviderInstanceConfig {
    ProviderInstanceConfig {
        id: NBROUTER_PROVIDER_ID.into(),
        display_name: "NBRouter".into(),
        driver: ProviderDriverKind::OpenAiCompat,
        enabled: true,
        is_open_weight: true,
        provider_tier: "open_router".into(),
        base_url: Some(format!("{router_url}/v1")),
        binary_path: None,
        home_path: None,
        default_model: DEFAULT_MODEL.into(),
        allowed_models: MACHINES.iter().map(|machine| machine.id.clone()).collect(),
        extra_body: None,
        api_key_ref: Some(format!("keychain:{KEYCHAIN_SERVICE}")),
    }
}

// ---------------------------------------------------------------------------
// Account key (environment or macOS Keychain)
// ---------------------------------------------------------------------------

fn is_key_charset(key: &str) -> bool {
    key.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn validate_account_key(key: &str) -> Result<&str> {
    let key = key.trim();
    let secret = key.strip_prefix("nbr_acct_").or_else(|| key.strip_prefix("nbr_sub_"));
    match secret {
        Some(s) if s.len() >= 32 && key.len() <= 256 && is_key_charset(key) => Ok(key),
        _ => bail!("That is not an NBRouter key. Keys start with nbr_sub_."),
    }
}

/// Finds the account key in `NBROUTER_API_KEY` first, then in the macOS Keychain.
pub fn resolve_api_key() -> Option<String> {
    std::env::var(API_KEY_ENV)
        .ok()
        .map(|k| k.trim().to_string())
        .filter(|k| k.starts_with("nbr_") && is_key_charset(k))
        .or_else(|| read_keychain(KEYCHAIN_SERVICE))
}

/// The account key, unless the provider entry was changed to point away from the saved router.
pub fn key_for_provider(provider: &ProviderInstanceConfig) -> Option<String> {
    is_saved_router(provider, &nb_core::nb_home_dir()).then(resolve_api_key).flatten()
}

fn is_saved_router(provider: &ProviderInstanceConfig, data_dir: &Path) -> bool {
    let url = provider.base_url.as_deref().and_then(|url| normalize_router_url(Some(url)).ok());
    url.is_some_and(|url| url == load_configured_router_url(data_dir))
}

/// Saves the account key to the macOS Keychain and reads it back to confirm.
/// This replaces any key already saved.
pub fn save_api_key_to_keychain(key: &str) -> Result<()> {
    write_keychain(KEYCHAIN_SERVICE, validate_account_key(key)?)
}

/// Removes the saved account key. Succeeds when there was none.
pub fn delete_api_key_from_keychain() -> Result<()> {
    delete_keychain(KEYCHAIN_SERVICE)
}

/// Shortens a key for display. Shows the type and the first 7 characters of the account ID,
/// never any part of the secret.
pub fn mask_key_prefix(key: &str) -> String {
    let key = key.trim();
    for prefix in ["nbr_acct_", "nbr_sub_"] {
        let Some(rest) = key.strip_prefix(prefix) else { continue };
        let account_id = rest.split_once('_').map(|(id, _)| id);
        return match account_id {
            Some(id) if id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()) => {
                format!("{prefix}{}…", &id[..7])
            }
            _ => format!("{prefix}…"),
        };
    }
    "…".to_string()
}

fn read_keychain(service: &str) -> Option<String> {
    let out = Command::new(SECURITY_BIN)
        .args(["find-generic-password", "-s", service, "-a", KEYCHAIN_ACCOUNT, "-w"])
        .stdin(Stdio::null())
        .output()
        .ok()?;
    let key = String::from_utf8(out.stdout).ok()?;
    (out.status.success() && !key.trim().is_empty()).then(|| key.trim().to_string())
}

/// `key` must already be validated: its limited character set is what makes it safe to place
/// in the command line below.
fn write_keychain(service: &str, key: &str) -> Result<()> {
    // Interactive mode takes the command on stdin, so the key never shows up in `ps`.
    let mut child = Command::new(SECURITY_BIN)
        .arg("-i")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("macOS Keychain is not available on this computer")?;
    let sent = child
        .stdin
        .take()
        .context("could not reach the macOS Keychain")?
        .write_all(format!("add-generic-password -U -s {service} -a {KEYCHAIN_ACCOUNT} -w {key}\n").as_bytes());
    child.wait().context("macOS Keychain did not respond")?;
    sent.context("could not reach the macOS Keychain")?;
    if read_keychain(service).as_deref() != Some(key) {
        bail!("The key could not be saved to the macOS Keychain");
    }
    Ok(())
}

fn delete_keychain(service: &str) -> Result<()> {
    let status = Command::new(SECURITY_BIN)
        .args(["delete-generic-password", "-s", service, "-a", KEYCHAIN_ACCOUNT])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .context("macOS Keychain is not available on this computer")?;
    if status.success() || status.code() == Some(KEYCHAIN_ITEM_NOT_FOUND) {
        return Ok(());
    }
    bail!("The key could not be removed from the macOS Keychain (exit {:?})", status.code())
}

// ---------------------------------------------------------------------------
// Encrypted chat
// ---------------------------------------------------------------------------

/// Whether an entry of the router's `/models` list is a model that this app can encrypt for. Its key ships with the
/// app, and the router has to name the same one.
pub(crate) fn is_sealed(item: &Value) -> bool {
    let key = item["id"].as_str().and_then(machine_seal::machine).map(|machine| machine.key.as_str());
    key.is_some() && item.pointer("/nbrouter/sealed/machine_key").and_then(Value::as_str) == key
}

/// Encrypts a chat request for the machine that runs `model`, and says how long the reply may get, which the router
/// can't see for itself.
pub(crate) fn seal_chat(mut body: Map<String, Value>, model: &str) -> Result<SealedChat> {
    /// Machines remember recent prompts to answer sooner. This keeps ours apart from everyone else's.
    static CACHE_SALT: LazyLock<String> = LazyLock::new(|| uuid::Uuid::new_v4().to_string());
    let machine = machine_seal::machine(model)
        .with_context(|| format!("NB Code can't encrypt messages for {model}, so nothing was sent. Choose another model."))?;
    let limit = body.get("max_tokens").and_then(Value::as_u64).unwrap_or(REPLY_TOKENS).min(MAX_REPLY_TOKENS);
    body.insert("max_tokens".into(), json!(limit));
    body.insert("store".into(), json!(false));
    body.insert("cache_salt".into(), json!(*CACHE_SALT));
    let mut chat = machine_seal::seal(body, machine).context("The message could not be encrypted, so nothing was sent")?;
    chat.headers.push(("X-NB-Max-Tokens", limit.to_string()));
    Ok(chat)
}

/// Maps a router tier to the app's `tee` / `zdr` / `standard`. Only hardware-enclave routes
/// count as `tee`.
fn app_privacy_tier(router_tier: &str) -> &'static str {
    match router_tier {
        "tee_e2ee" => "tee",
        "sovereign" | "zdr_uncensored" | "zdr_speed" => "zdr",
        _ => "standard",
    }
}

// ---------------------------------------------------------------------------
// Wire helpers
// ---------------------------------------------------------------------------

/// Parses an exact decimal USD amount with up to 8 decimals into ledger units.
fn parse_usd_units(raw: &str) -> Option<i64> {
    let raw = raw.trim();
    let (negative, digits) = match raw.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, raw),
    };
    let (whole, frac) = digits.split_once('.').unwrap_or((digits, "0"));
    let all_digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !all_digits(whole) || !all_digits(frac) || frac.len() > 8 {
        return None;
    }
    let units = format!("{whole}{frac:0<8}").parse::<i64>().ok()?;
    Some(if negative { -units } else { units })
}

/// A USD amount sent as a decimal string or a plain JSON number.
#[derive(Clone, Copy)]
struct Usd(i64);

impl Usd {
    fn dollars(self) -> f64 {
        self.0 as f64 / USD_UNITS
    }
}

impl<'de> Deserialize<'de> for Usd {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(d)?;
        let units = match &value {
            Value::String(s) => parse_usd_units(s),
            Value::Number(n) => n.as_f64().filter(|v| v.abs() <= MAX_USD).map(|v| (v * USD_UNITS).round() as i64),
            _ => None,
        };
        units.map(Usd).ok_or_else(|| serde::de::Error::custom("invalid USD amount"))
    }
}

/// A count sent as a decimal string or a plain JSON number.
fn count<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    let value = Value::deserialize(d)?;
    value.as_u64().or_else(|| value.as_str().and_then(|s| s.parse().ok())).ok_or_else(|| serde::de::Error::custom("invalid count"))
}

/// The router stores UTC times without a zone, which browsers would read as local time.
fn utc_timestamp(raw: &str) -> String {
    NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S%.f")
        .map(|t| t.and_utc().to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true))
        .unwrap_or_else(|_| raw.to_string())
}

#[derive(Deserialize)]
struct DataList<T> {
    data: Vec<T>,
}

/// An error reply from the router. Callers can `downcast_ref` to it from `anyhow::Error`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NBRouterHttpError {
    pub status: u16,
    pub code: String,
    pub message: String,
}

impl std::fmt::Display for NBRouterHttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} (HTTP {})", self.message, self.status)
    }
}

impl std::error::Error for NBRouterHttpError {}

async fn send_checked(req: RequestBuilder) -> Result<Response> {
    let resp = req.send().await.context("Could not reach the router")?;
    let status = resp.status();
    if status.is_success() {
        return Ok(resp);
    }
    let body: Value = resp.json().await.unwrap_or_default();
    let field = |name: &str| body["error"][name].as_str().map(|s| s.chars().take(300).collect::<String>());
    Err(NBRouterHttpError {
        status: status.as_u16(),
        code: field("code").unwrap_or_else(|| "http_error".into()),
        message: field("message").unwrap_or_else(|| "The router refused the request".into()),
    }
    .into())
}

async fn send_json<T: serde::de::DeserializeOwned>(req: RequestBuilder) -> Result<T> {
    send_checked(req).await?.json().await.context("The router sent a reply NB Code does not understand")
}

/// What the router reports about how it handled one request.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NBRouterReceiptMeta {
    pub attestation_verified: bool,
    pub zdr_verified: bool,
    pub privacy_tier: Option<String>,
    pub ledger_id: Option<String>,
    pub cost_usd: Option<f64>,
    pub wholesale_cost_usd: Option<f64>,
    pub provider: Option<String>,
    pub model: Option<String>,
}

/// Reads the `X-NB-*` response headers. Streaming replies carry no cost headers.
pub fn parse_nbrouter_headers(headers: &HeaderMap) -> NBRouterReceiptMeta {
    let text = |name: &str| headers.get(name).and_then(|v| v.to_str().ok()).map(str::trim).filter(|s| !s.is_empty()).map(String::from);
    let flag = |name: &str| text(name).is_some_and(|v| v == "true");
    let usd = |name: &str| text(name).and_then(|v| parse_usd_units(&v)).map(|u| Usd(u).dollars());
    NBRouterReceiptMeta {
        attestation_verified: flag("X-NB-Attestation-Verified"),
        zdr_verified: flag("X-NB-ZDR-Verified"),
        privacy_tier: text("X-NB-Privacy-Tier"),
        ledger_id: text("X-NB-Ledger-ID"),
        cost_usd: usd("X-NB-Cost-USD"),
        wholesale_cost_usd: usd("X-NB-Wholesale-Cost-USD"),
        provider: text("X-NB-Provider"),
        model: text("X-NB-Model"),
    }
}

// ---------------------------------------------------------------------------
// Client types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BalanceInfo {
    pub account_id: String,
    pub balance_usd: f64,
    /// Exact balance in millionths of a cent.
    pub balance_micro_cents: i64,
    pub lifetime_deposited_usd: Option<f64>,
    pub lifetime_spent_usd: Option<f64>,
    pub topup_code: Option<String>,
    pub checkout_urls: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VoucherRedeemResult {
    pub credited_usd: f64,
    pub balance_usd: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageReceipt {
    pub id: String,
    pub created_at: String,
    pub model: String,
    pub provider: String,
    pub privacy_tier: String,
    pub attested: bool,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_cost_usd: f64,
}

// ---------------------------------------------------------------------------
// Client
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct NBRouterClient {
    router_url: String,
    http: Client,
}

impl NBRouterClient {
    pub fn new(router_url: String) -> Result<Self> {
        let http = Client::builder()
            .tcp_nodelay(true)
            .connect_timeout(Duration::from_secs(10))
            // A redirect could carry a prompt, recording or voucher to another host.
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .context("could not start the router connection")?;
        Ok(Self { router_url: normalize_router_url(Some(&router_url))?, http })
    }

    pub fn router_url(&self) -> &str {
        &self.router_url
    }

    /// Starts a request to `{router_url}/v1/{segments}`, percent-encoding each segment.
    fn request(&self, method: Method, segments: &[&str]) -> Result<RequestBuilder> {
        let mut url = Url::parse(&self.router_url)?;
        url.path_segments_mut().map_err(|()| anyhow!("Router URL cannot have a path"))?.pop_if_empty().push("v1").extend(segments);
        Ok(self.http.request(method, url).timeout(REQUEST_TIMEOUT))
    }

    fn authed(&self, method: Method, segments: &[&str], api_key: &str) -> Result<RequestBuilder> {
        Ok(self.request(method, segments)?.bearer_auth(api_key.trim()))
    }

    pub async fn get_balance(&self, api_key: &str) -> Result<BalanceInfo> {
        #[derive(Deserialize)]
        struct Wire {
            user_id: String,
            topup_code: Option<String>,
            #[serde(default)]
            checkout_urls: BTreeMap<String, String>,
            #[serde(rename = "balanceUsd")]
            balance: Usd,
            #[serde(default, rename = "lifetimeDepositedUsd")]
            deposited: Option<Usd>,
            #[serde(default, rename = "lifetimeSpentUsd")]
            spent: Option<Usd>,
        }
        let wire: Wire = send_json(self.authed(Method::GET, &["billing", "balance"], api_key)?).await?;
        Ok(BalanceInfo {
            account_id: wire.user_id,
            balance_usd: wire.balance.dollars(),
            balance_micro_cents: wire.balance.0,
            lifetime_deposited_usd: wire.deposited.map(Usd::dollars),
            lifetime_spent_usd: wire.spent.map(Usd::dollars),
            topup_code: wire.topup_code,
            checkout_urls: wire.checkout_urls,
        })
    }

    /// Converts a wallet balance to the shape shown beside the other providers' balances.
    pub fn to_provider_balance(provider_id: &str, display_name: &str, bal: &BalanceInfo) -> crate::usage::ProviderBalance {
        let mut out = crate::usage::ProviderBalance {
            provider_id: provider_id.to_string(),
            display_name: display_name.to_string(),
            currency: "USD".into(),
            available: Some(bal.balance_usd),
            total_credits: bal.lifetime_deposited_usd,
            total_usage: bal.lifetime_spent_usd,
            usage_daily: None,
            usage_weekly: None,
            limit: None,
            limit_remaining: None,
            is_free_tier: None,
            remaining_percent: None,
            status: "unknown".into(),
            source: "nbrouter".into(),
            observed_at: Utc::now().to_rfc3339(),
            error: None,
            spending: None,
        };
        crate::usage::finalize_balance(&mut out);
        out
    }

    pub async fn redeem_voucher(&self, api_key: &str, voucher_code: &str) -> Result<VoucherRedeemResult> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire {
            amount_usd: Usd,
            new_balance_usd: Usd,
        }
        let req = self.authed(Method::POST, &["vouchers", "redeem"], api_key)?.json(&json!({ "voucher_code": voucher_code.trim() }));
        let wire: Wire = send_json(req).await?;
        Ok(VoucherRedeemResult { credited_usd: wire.amount_usd.dollars(), balance_usd: wire.new_balance_usd.dollars() })
    }

    /// Lists the account's 50 most recent requests, newest first.
    pub async fn list_receipts(&self, api_key: &str) -> Result<Vec<UsageReceipt>> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire {
            request_id: String,
            created_at: String,
            routed_model: String,
            routed_provider: String,
            privacy_tier: String,
            attestation_verified: bool,
            #[serde(deserialize_with = "count")]
            prompt_tokens: u64,
            #[serde(deserialize_with = "count")]
            completion_tokens: u64,
            billed_cost_usd: Usd,
        }
        let list: DataList<Wire> = send_json(self.authed(Method::GET, &["billing", "usage"], api_key)?).await?;
        Ok(list
            .data
            .into_iter()
            .map(|w| UsageReceipt {
                id: w.request_id,
                created_at: utc_timestamp(&w.created_at),
                model: w.routed_model,
                provider: w.routed_provider,
                privacy_tier: app_privacy_tier(&w.privacy_tier).to_string(),
                attested: w.attestation_verified,
                prompt_tokens: w.prompt_tokens,
                completion_tokens: w.completion_tokens,
                total_cost_usd: w.billed_cost_usd.dollars(),
            })
            .collect())
    }

    /// Transcribes a WAV recording, the only kind the router takes. `language` is passed along as a hint, which it may
    /// ignore. Audio travels over TLS, not inside an encrypted envelope.
    pub async fn transcribe_audio(&self, api_key: &str, wav: Vec<u8>, language: Option<&str>) -> Result<String> {
        if wav.is_empty() {
            bail!("The recording is empty");
        }
        if wav.len() > MAX_AUDIO_BYTES {
            bail!("The recording is too long. The router takes about 13 minutes");
        }
        let mut req = self
            .authed(Method::POST, &["audio", "transcriptions"], api_key)?
            .timeout(AUDIO_TIMEOUT)
            .header(CONTENT_TYPE, "audio/wav")
            .header("X-NB-Model", STT_MODEL)
            .header(VOICE_TIER.0, VOICE_TIER.1)
            .body(wav);
        if let Some(language) = language.map(str::trim).filter(|l| !l.is_empty()) {
            req = req.query(&[("language", language)]);
        }
        let reply: Value = send_json(req).await?;
        reply["text"]
            .as_str()
            .or_else(|| reply["results"]["channels"][0]["alternatives"][0]["transcript"].as_str())
            .map(|text| text.trim().to_string())
            .context("The router sent a transcription without any text")
    }

    /// Turns text into speech, returning the audio and its MIME type. The text travels over TLS,
    /// not inside an encrypted envelope.
    pub async fn synthesize_speech(&self, api_key: &str, text: &str, voice: Option<&str>) -> Result<(Vec<u8>, String)> {
        let mut body = json!({ "model": TTS_MODEL, "input": text, "response_format": "mp3" });
        if let Some(voice) = voice.map(str::trim).filter(|v| !v.is_empty()) {
            body["voice"] = json!(voice);
        }
        let req =
            self.authed(Method::POST, &["audio", "speech"], api_key)?.timeout(AUDIO_TIMEOUT).header(VOICE_TIER.0, VOICE_TIER.1).json(&body);
        let resp = send_checked(req).await?;
        let mime_type = resp.headers().get(CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("audio/mpeg").to_string();
        let audio = resp.bytes().await.context("The router stopped sending audio")?;
        if audio.is_empty() {
            bail!("The router sent no audio");
        }
        Ok((audio.to_vec(), mime_type))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    const ACCOUNT_KEY: &str = "nbr_sub_0123456789abcdef0123456789abcdef_Zm9vYmFyYmF6cXV4Zm9vYmFyYmF6cXV4Zm9vYmFyYmE";

    // --- Encrypted chat ---------------------------------------------------

    #[test]
    fn a_chat_is_sealed_with_a_limit_that_the_router_can_read() {
        for (asked, limit) in [(None, "32768"), (Some(500), "500"), (Some(900_000), "65536")] {
            let mut body = Map::from_iter([("messages".into(), json!([{ "role": "user", "content": "secret prompt" }]))]);
            body.extend(asked.map(|asked| ("max_tokens".to_string(), json!(asked))));
            let chat = seal_chat(body, DEFAULT_MODEL).unwrap();
            assert_eq!(chat.headers.last().unwrap(), &("X-NB-Max-Tokens", limit.to_string()));
            assert_eq!(chat.body["model"], "Qwen/Qwen3.8-27B");
            assert!(!chat.body.to_string().contains("secret prompt"));
        }
        let refused = seal_chat(Map::new(), "nb/code-private").err().unwrap();
        assert_eq!(refused.to_string(), "NB Code can't encrypt messages for nb/code-private, so nothing was sent. Choose another model.");
    }

    #[test]
    fn only_models_with_the_key_that_ships_with_the_app_are_offered() {
        let named = |id: &str, key: &str| is_sealed(&json!({ "id": id, "nbrouter": { "sealed": { "machine_key": key } } }));
        let [one, two] = [&MACHINES[0], &MACHINES[1]];
        assert!(named(&one.id, &one.key));
        assert!(!named(&one.id, &two.key) && !named(&one.id, "") && !named("near/new", &one.key));
        assert!(!is_sealed(&json!({ "id": one.id })) && !is_sealed(&json!({ "id": "nb/auto-private" })));

        let provider = nbrouter_provider(DEFAULT_NBROUTER_URL);
        assert!(provider.allowed_models.contains(&provider.default_model));
        assert!(provider.allowed_models.iter().all(|model| machine_seal::machine(model).is_some()));
    }

    #[test]
    fn an_edited_provider_entry_does_not_get_the_account_key() {
        let dir = std::env::temp_dir().join(nb_core::new_id("nbrouter-provider-test"));
        let mut provider = nbrouter_provider(DEFAULT_NBROUTER_URL);
        assert!(is_saved_router(&provider, &dir));
        for url in
            [Some("https://evil.example/v1"), Some("https://router.norfbay.ai.evil.example/v1"), Some("http://router.norfbay.ai/v1"), None]
        {
            provider.base_url = url.map(String::from);
            assert!(!is_saved_router(&provider, &dir), "{url:?}");
        }
        save_configured_router_url(&dir, "https://router.example").unwrap();
        assert!(is_saved_router(&nbrouter_provider("https://router.example"), &dir));
        assert!(!is_saved_router(&nbrouter_provider(DEFAULT_NBROUTER_URL), &dir));
        std::fs::remove_dir_all(dir).unwrap();
    }

    // --- URL, key and parsing helpers ---------------------------------------

    #[test]
    fn router_url_rules() {
        let ok = |u| normalize_router_url(Some(u)).unwrap();
        assert_eq!(normalize_router_url(None).unwrap(), DEFAULT_NBROUTER_URL);
        assert_eq!(ok("  "), DEFAULT_NBROUTER_URL);
        assert_eq!(ok("https://Router.Example.com/"), "https://router.example.com");
        assert_eq!(ok("https://router.example.com/v1/"), "https://router.example.com");
        assert_eq!(ok("http://127.0.0.1:8787/"), "http://127.0.0.1:8787");
        assert_eq!(ok("http://localhost:8787"), "http://localhost:8787");
        for bad in [
            "http://router.example.com",
            "http://localhost.example.com",
            "http://localhost@example.com",
            "https://user:pw@example.com",
            "https://example.com/?a=1",
            "https://example.com/#a",
            "file:///etc/passwd",
            "router.example.com",
        ] {
            assert!(normalize_router_url(Some(bad)).is_err(), "{bad} should be refused");
        }
    }

    #[test]
    fn router_url_is_saved_and_a_bad_file_falls_back() {
        let dir = std::env::temp_dir().join(nb_core::new_id("nbrouter-test"));
        assert_eq!(load_configured_router_url(&dir), DEFAULT_NBROUTER_URL);
        assert!(save_configured_router_url(&dir, "http://example.com").is_err());
        assert_eq!(save_configured_router_url(&dir, "https://example.com/").unwrap(), "https://example.com");
        assert_eq!(load_configured_router_url(&dir), "https://example.com");
        let saved: Value = serde_json::from_slice(&std::fs::read(dir.join(CONFIG_FILE)).unwrap()).unwrap();
        assert_eq!(saved, json!({ "routerUrl": "https://example.com" }));
        let provider = nbrouter_provider(&load_configured_router_url(&dir));
        assert_eq!(provider.base_url.as_deref(), Some("https://example.com/v1"));
        assert!(provider.allowed_models.contains(&provider.default_model));
        std::fs::write(dir.join(CONFIG_FILE), r#"{"routerUrl":"http://example.com"}"#).unwrap();
        assert_eq!(load_configured_router_url(&dir), DEFAULT_NBROUTER_URL);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn account_keys_are_validated_and_masked() {
        assert_eq!(validate_account_key(&format!(" {ACCOUNT_KEY}\n")).unwrap(), ACCOUNT_KEY);
        let older = ACCOUNT_KEY.replace("nbr_sub_", "nbr_acct_");
        assert_eq!(validate_account_key(&older).unwrap(), older);
        for bad in [
            "",
            "sk-abc",
            "nbr_acct_",
            "nbr_live_0123456789abcdef0123456789abcdef_Zm9vYmFyYmF6cXV4",
            "nbr_acct_0123456789abcdef0123456789abcdef -w x\ndelete-keychain",
        ] {
            assert!(validate_account_key(bad).is_err(), "{bad:?} should be refused");
        }
        assert_eq!(mask_key_prefix(ACCOUNT_KEY), "nbr_sub_0123456…");
        assert_eq!(mask_key_prefix(&older), "nbr_acct_0123456…");
        assert_eq!(mask_key_prefix("nbr_sub_secretwithoutaccount"), "nbr_sub_…");
        assert_eq!(mask_key_prefix("some-other-secret"), "…");
    }

    /// Writes a throwaway item to the login Keychain, so it only runs when asked for.
    #[test]
    #[ignore = "uses the real macOS Keychain"]
    fn keychain_roundtrip() {
        let service = nb_core::new_id("nbrouter-keychain-test");
        assert_eq!(read_keychain(&service), None);
        write_keychain(&service, ACCOUNT_KEY).unwrap();
        let replacement = format!("{ACCOUNT_KEY}2");
        write_keychain(&service, &replacement).unwrap();
        assert_eq!(read_keychain(&service).as_deref(), Some(replacement.as_str()));
        delete_keychain(&service).unwrap();
        assert_eq!(read_keychain(&service), None);
        delete_keychain(&service).unwrap();
    }

    #[test]
    fn usd_amounts_parse_exactly() {
        assert_eq!(parse_usd_units("12.34567891"), Some(1_234_567_891));
        assert_eq!(parse_usd_units("0.00000001"), Some(1));
        assert_eq!(parse_usd_units("-1.5"), Some(-150_000_000));
        assert_eq!(parse_usd_units("7"), Some(700_000_000));
        for bad in ["", "-", ".5", "1.", "1e3", "1.123456789", "NaN", "--1", "1,000"] {
            assert_eq!(parse_usd_units(bad), None, "{bad:?} should be refused");
        }
        assert_eq!(serde_json::from_value::<Usd>(json!(2.5)).ok().map(|u| u.0), Some(250_000_000));
    }

    #[test]
    fn receipt_headers_are_read() {
        let mut headers = HeaderMap::new();
        assert_eq!(parse_nbrouter_headers(&headers), NBRouterReceiptMeta::default());
        for (name, value) in [
            ("x-nb-attestation-verified", "true"),
            ("x-nb-zdr-verified", "true"),
            ("x-nb-privacy-tier", "tee_e2ee"),
            ("x-nb-ledger-id", "ledger-1"),
            ("x-nb-cost-usd", "0.00012500"),
            ("x-nb-wholesale-cost-usd", "0.00010000"),
            ("x-nb-provider", "near_ai"),
            ("x-nb-model", "near/qwen3.8-27b"),
        ] {
            headers.insert(name, value.parse().unwrap());
        }
        assert_eq!(
            serde_json::to_value(parse_nbrouter_headers(&headers)).unwrap(),
            json!({
                "attestationVerified": true, "zdrVerified": true, "privacyTier": "tee_e2ee",
                "ledgerId": "ledger-1", "costUsd": 0.000125, "wholesaleCostUsd": 0.0001,
                "provider": "near_ai", "model": "near/qwen3.8-27b"
            })
        );
        headers.insert("x-nb-attestation-verified", "false".parse().unwrap());
        assert!(!parse_nbrouter_headers(&headers).attestation_verified);
    }

    #[test]
    fn privacy_tiers_never_map_to_something_stronger() {
        assert_eq!(app_privacy_tier("tee_e2ee"), "tee");
        assert_eq!(app_privacy_tier("zdr_speed"), "zdr");
        assert_eq!(app_privacy_tier("something_new"), "standard");
    }

    // --- HTTP -----------------------------------------------------------------

    #[derive(Debug, Clone)]
    struct Seen {
        line: String,
        head: String,
        body: Vec<u8>,
    }

    impl Seen {
        fn json(&self) -> Value {
            serde_json::from_slice(&self.body).unwrap()
        }
    }

    /// Answers one request per canned reply, in order, and records what arrived.
    async fn fake_router(replies: Vec<(u16, &str, Vec<u8>)>) -> (NBRouterClient, Arc<Mutex<Vec<Seen>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        let replies: Vec<_> = replies.into_iter().map(|(s, t, b)| (s, t.to_string(), b)).collect();
        tokio::spawn(async move {
            for (status, mime, body) in replies {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut raw = Vec::new();
                let head_end = loop {
                    assert!(sock.read_buf(&mut raw).await.unwrap() > 0, "request ended early");
                    if let Some(at) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        break at + 4;
                    }
                };
                let head = String::from_utf8(raw[..head_end].to_vec()).unwrap().to_ascii_lowercase();
                let length = head.lines().find_map(|l| l.strip_prefix("content-length: ")).map_or(0, |v| v.parse::<usize>().unwrap());
                while raw.len() < head_end + length {
                    assert!(sock.read_buf(&mut raw).await.unwrap() > 0, "body ended early");
                }
                log.lock().unwrap().push(Seen {
                    line: String::from_utf8_lossy(&raw).lines().next().unwrap().to_string(),
                    head,
                    body: raw[head_end..].to_vec(),
                });
                let reply_head =
                    format!("HTTP/1.1 {status} X\r\ncontent-type: {mime}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", body.len());
                sock.write_all(reply_head.as_bytes()).await.unwrap();
                sock.write_all(&body).await.unwrap();
            }
        });
        (NBRouterClient::new(url).unwrap(), seen)
    }

    fn reply(status: u16, body: Value) -> (u16, &'static str, Vec<u8>) {
        (status, "application/json", body.to_string().into_bytes())
    }

    #[tokio::test]
    async fn balance_matches_the_web_contract() {
        let (client, seen) = fake_router(vec![
            reply(
                200,
                json!({
                    "user_id": "acct", "topup_code": "r4nd0m", "plan_tier": "payg_anon", "markup_bps": 181,
                    "balanceUsd": "7.50000001", "overdraftUsd": "0.00000000",
                    "lifetimeDepositedUsd": "10.00000000", "lifetimeSpentUsd": "2.49999999"
                }),
            ),
            reply(200, json!({ "user_id": "acct", "balanceUsd": "lots" })),
        ])
        .await;
        let balance = client.get_balance(ACCOUNT_KEY).await.unwrap();
        assert_eq!(
            serde_json::to_value(&balance).unwrap(),
            json!({
                "accountId": "acct", "balanceUsd": 7.50000001, "balanceMicroCents": 750_000_001,
                "lifetimeDepositedUsd": 10.0, "lifetimeSpentUsd": 2.49999999,
                "topupCode": "r4nd0m", "checkoutUrls": {}
            })
        );
        assert!(client.get_balance(ACCOUNT_KEY).await.is_err(), "a bad amount must not read as $0");

        let shown = NBRouterClient::to_provider_balance("nbrouter", "NBRouter", &balance);
        assert_eq!((shown.available, shown.total_credits), (Some(7.50000001), Some(10.0)));
        assert_eq!((shown.status.as_str(), shown.source.as_str()), ("healthy", "nbrouter"));
        assert_eq!(shown.remaining_percent.map(f64::round), Some(75.0));

        let seen = seen.lock().unwrap();
        assert_eq!(seen[0].line, "GET /v1/billing/balance HTTP/1.1");
        assert!(seen[0].head.contains(&format!("authorization: bearer {}", ACCOUNT_KEY.to_ascii_lowercase())));
    }

    #[tokio::test]
    async fn vouchers_and_receipts() {
        let (client, seen) = fake_router(vec![
            reply(200, json!({ "redeemed": true, "amountUsd": "25.00000000", "newBalanceUsd": "32.50000000" })),
            reply(
                200,
                json!({ "user_id": "acct", "count": 1, "data": [{
                "requestId": "led-1", "modality": "chat", "routedProvider": "near_ai", "routedModel": "near/qwen3.8-27b",
                "privacyTier": "tee_e2ee", "attestationVerified": true, "promptTokens": "120",
                "cachedTokens": "0", "completionTokens": "30", "billedCostUsd": "0.00012300",
                "createdAt": "2026-12-21 18:30:00"
            }] }),
            ),
            reply(404, json!({ "error": { "code": "voucher_invalid_or_used", "message": "Voucher invalid" } })),
        ])
        .await;
        let redeemed = client.redeem_voucher(ACCOUNT_KEY, " nbv_abc ").await.unwrap();
        assert_eq!(serde_json::to_value(redeemed).unwrap(), json!({ "creditedUsd": 25.0, "balanceUsd": 32.5 }));
        assert_eq!(seen.lock().unwrap()[0].json(), json!({ "voucher_code": "nbv_abc" }));
        assert_eq!(
            serde_json::to_value(client.list_receipts(ACCOUNT_KEY).await.unwrap()).unwrap(),
            json!([{
                "id": "led-1", "createdAt": "2026-12-21T18:30:00Z", "model": "near/qwen3.8-27b",
                "provider": "near_ai", "privacyTier": "tee", "attested": true,
                "promptTokens": 120, "completionTokens": 30, "totalCostUsd": 0.000123
            }])
        );
        let err = client.redeem_voucher(ACCOUNT_KEY, "nbv_used").await.unwrap_err();
        let http = err.downcast_ref::<NBRouterHttpError>().unwrap();
        assert_eq!((http.status, http.code.as_str()), (404, "voucher_invalid_or_used"));
    }

    #[tokio::test]
    async fn voice() {
        let (client, seen) = fake_router(vec![
            reply(200, json!({ "text": " hello " })),
            reply(200, json!({ "results": { "channels": [{ "alternatives": [{ "transcript": "hi" }] }] } })),
            reply(200, json!({ "unexpected": 1 })),
            (200, "audio/mpeg", vec![1, 2, 3]),
        ])
        .await;
        let audio = vec![0u8, 255, 7];
        assert_eq!(client.transcribe_audio(ACCOUNT_KEY, audio.clone(), Some("en")).await.unwrap(), "hello");
        assert_eq!(client.transcribe_audio(ACCOUNT_KEY, audio.clone(), None).await.unwrap(), "hi");
        assert!(client.transcribe_audio(ACCOUNT_KEY, audio.clone(), None).await.is_err());
        assert!(client.transcribe_audio(ACCOUNT_KEY, Vec::new(), None).await.is_err());
        let (spoken, mime) = client.synthesize_speech(ACCOUNT_KEY, "Hello", Some(" ")).await.unwrap();
        assert_eq!((spoken, mime.as_str()), (vec![1, 2, 3], "audio/mpeg"));

        let seen = seen.lock().unwrap();
        assert_eq!(seen[0].line, "POST /v1/audio/transcriptions?language=en HTTP/1.1");
        assert!(seen[0].head.contains("content-type: audio/wav"));
        assert_eq!(seen[0].body, audio);
        assert!(seen.iter().all(|request| request.head.contains("x-nb-privacy-tier: zdr_speed")));
        assert_eq!(seen[3].json(), json!({ "model": "nb/tts-private", "input": "Hello", "response_format": "mp3" }));
    }

    #[tokio::test]
    async fn redirects_are_not_followed() {
        let (client, _) = fake_router(vec![reply(307, json!({}))]).await;
        let err = client.redeem_voucher(ACCOUNT_KEY, "nbv_abc").await.unwrap_err();
        assert_eq!(err.downcast_ref::<NBRouterHttpError>().unwrap().status, 307);
    }
}
