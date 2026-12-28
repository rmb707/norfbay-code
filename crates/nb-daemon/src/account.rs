//! NorfBay account sign-in, keychain storage for refresh token and P-256 identity key, saved linked devices,
//! and `/api/account` endpoints used by Settings -> Phone and tablet.

use crate::access::{ByAgent, Caller};
use crate::activity::{self, Entry};
use crate::api::fail;
use crate::company_sign_in::{self as oidc, Begun, Person, Refusal, Service};
use crate::link::{self, Command, LinkState, Live, Timing};
use crate::link_crypto::Identity;
use crate::orchestrator::AppState;
use anyhow::{Context, Result};
use axum::body::Bytes;
use axum::extract::{Extension, FromRequestParts, Path as UrlPath, Query};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use chrono::{DateTime, TimeDelta, Utc};
use nb_core::keychain;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;
use tokio::sync::{broadcast, mpsc, watch};

pub const CALLBACK: &str = "/api/account/callback";
pub const CLIENT_ID: &str = "405438044854812684";
const DEFAULT_ISSUER: &str = "https://auth.norfbay.com";
const KEYCHAIN: (&str, &str) = ("dev.nbcode.account", "account");
const SIGN_IN_LIFE: Duration = Duration::from_secs(900);
const LAST_SEEN_STEP: TimeDelta = TimeDelta::minutes(10);
const TOKEN_REFRESH_LEAD_SECS: i64 = 60;
const ONLY_A_PERSON: &str = "Only a person can change this, in their own window.";
const ONLY_THIS_COMPUTER: &str = "This can only be done on the computer that runs NB Code.";

/// Whether NB Code offers a NorfBay account. It stays off until the relay runs and code.norfbay.ai has the page for it.
/// Turn it on together with `LINK_OFFERED` in `apps/web/src/link/auth.ts`.
const OFFERED: bool = false;

static ACCOUNT: OnceLock<Arc<Account>> = OnceLock::new();

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The OIDC issuer, using `NB_LINK_ISSUER` only when it points to this computer.
pub fn issuer() -> String {
    std::env::var("NB_LINK_ISSUER")
        .ok()
        .and_then(|raw| link::local_override_url(&raw, &["http", "https"]))
        .unwrap_or_else(|| DEFAULT_ISSUER.into())
}

fn oidc_service(issuer: String) -> Service {
    Service { issuer, client_id: CLIENT_ID.into(), ..Default::default() }
}

fn own_file() -> PathBuf {
    nb_core::nb_home_dir().join("account.json")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedIn {
    pub issuer: String,
    pub sub: String,
    pub name: String,
    pub email: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedDevice {
    pub id: String,
    /// Base64 of the 65-byte uncompressed P-256 identity key.
    pub key: String,
    pub name: String,
    pub account_issuer: String,
    pub account_sub: String,
    pub allowed_at: DateTime<Utc>,
    pub last_seen: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    account: Option<SignedIn>,
    link_on: bool,
    devices: Vec<SavedDevice>,
}

/// Secrets kept only in the system keychain (or private file when there is no keychain).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Kept {
    refresh_token: Option<String>,
    /// Base64 of PKCS#8 P-256 identity key.
    identity_key: Option<String>,
}

#[derive(Debug, Clone)]
struct CachedToken {
    raw: String,
    exp: i64,
}

#[derive(Debug)]
pub enum TokenError {
    /// Refresh failed permanently (e.g. revoked or invalid_grant): user has to sign in again.
    Permanent(String),
    /// Network or temporary server failure: keep retrying with backoff.
    Transient(String),
}

enum SecretStore {
    Keychain,
    #[cfg(test)]
    Memory(Mutex<Option<String>>),
}

impl SecretStore {
    fn read(&self) -> Result<Option<String>> {
        match self {
            Self::Keychain => keychain::read(KEYCHAIN.0, Some(KEYCHAIN.1)),
            #[cfg(test)]
            Self::Memory(slot) => Ok(lock(slot).clone()),
        }
    }

    fn write(&self, value: &str) -> Result<()> {
        match self {
            Self::Keychain => keychain::write(KEYCHAIN.0, KEYCHAIN.1, value),
            #[cfg(test)]
            Self::Memory(slot) => {
                *lock(slot) = Some(value.to_string());
                Ok(())
            }
        }
    }

    fn delete(&self) -> Result<()> {
        match self {
            Self::Keychain => keychain::delete(KEYCHAIN.0, None).map(|_| ()),
            #[cfg(test)]
            Self::Memory(slot) => {
                *lock(slot) = None;
                Ok(())
            }
        }
    }
}

pub struct Account {
    file: PathBuf,
    secrets: Arc<SecretStore>,
    saved: Mutex<Saved>,
    kept: Mutex<Kept>,
    token: Mutex<Option<CachedToken>>,
    begun: Mutex<Vec<(Instant, Begun)>>,
    events: broadcast::Sender<Arc<Value>>,
    pub live: Arc<Mutex<Live>>,
    cmd_tx: mpsc::UnboundedSender<Command>,
    sync_tx: watch::Sender<u64>,
    /// Told when a device that was allowed no longer is.
    devices_changed: watch::Sender<()>,
    /// Handshakes with unknown keys in the last minute, over all connections.
    pub unknown_starts: Mutex<VecDeque<(Instant, [u8; 16])>>,
    shutdown_tx: watch::Sender<bool>,
    pub timing: Timing,
    relay_override: Option<String>,
    issuer_override: Option<String>,
    server_override: Option<reqwest::Url>,
}

fn read_saved(file: &Path) -> Option<Saved> {
    match std::fs::read(file) {
        Ok(raw) => match serde_json::from_slice(&raw) {
            Ok(saved) => Some(saved),
            Err(e) => {
                tracing::error!("{} is damaged, so NorfBay sign-in starts fresh: {e}", file.display());
                None
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            tracing::error!("{} could not be read: {e}", file.display());
            None
        }
    }
}

impl Account {
    fn create(
        file: PathBuf,
        secrets: SecretStore,
        events: broadcast::Sender<Arc<Value>>,
        timing: Timing,
        relay_override: Option<String>,
        issuer_override: Option<String>,
        server_override: Option<reqwest::Url>,
    ) -> (Arc<Self>, mpsc::UnboundedReceiver<Command>, watch::Receiver<u64>, watch::Receiver<bool>) {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (sync_tx, sync_rx) = watch::channel(0u64);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let account = Arc::new(Self {
            file,
            secrets: Arc::new(secrets),
            saved: Mutex::default(),
            kept: Mutex::default(),
            token: Mutex::default(),
            begun: Mutex::default(),
            events,
            live: Arc::new(Mutex::new(Live::default())),
            cmd_tx,
            sync_tx,
            devices_changed: watch::Sender::new(()),
            unknown_starts: Mutex::default(),
            shutdown_tx,
            timing,
            relay_override,
            issuer_override,
            server_override,
        });
        (account, cmd_rx, sync_rx, shutdown_rx)
    }

    async fn load_from_disk(&self) {
        let Some(saved) = read_saved(&self.file) else {
            return;
        };
        let has_account = saved.account.is_some();
        *lock(&self.saved) = saved;
        if !has_account {
            return;
        }
        // Only touch the keychain when an account is actually saved.
        let secrets = self.secrets.clone();
        let read = tokio::task::spawn_blocking(move || secrets.read()).await;
        match read.map_err(anyhow::Error::from).and_then(|res| res) {
            Ok(Some(raw)) => match serde_json::from_str::<Kept>(&raw) {
                Ok(kept) => *lock(&self.kept) = kept,
                Err(e) => tracing::error!("the saved NorfBay account secrets can't be read, so sign-in is needed again: {e}"),
            },
            Ok(None) => {}
            Err(e) => tracing::error!("the keychain could not be asked for the NorfBay account: {e:#}"),
        }
    }

    fn bump_sync(&self) {
        let next = *self.sync_tx.borrow() + 1;
        let _ = self.sync_tx.send(next);
    }

    pub fn notify_changed(&self) {
        let _ = self.events.send(Arc::new(json!({ "event": { "type": "account_changed" } })));
    }

    pub fn is_link_wanted(&self) -> bool {
        let saved = lock(&self.saved);
        saved.account.is_some() && saved.link_on
    }

    pub fn relay_url(&self) -> String {
        self.relay_override.clone().unwrap_or_else(link::relay_url)
    }

    /// A relay on this computer, which only tests have, is there to be used.
    fn is_offered(&self) -> bool {
        OFFERED || self.relay_url() != link::DEFAULT_RELAY
    }

    fn issuer_url(&self) -> String {
        self.issuer_override.clone().unwrap_or_else(issuer)
    }

    pub fn server_address(&self) -> reqwest::Url {
        if let Some(url) = &self.server_override {
            return url.clone();
        }
        let raw = std::env::var("NB_CODE_INTERNAL_URL")
            .unwrap_or_else(|_| format!("http://127.0.0.1:{}", nb_providers::shell_policy::own_port()));
        reqwest::Url::parse(&raw).unwrap_or_else(|_| reqwest::Url::parse("http://127.0.0.1:7337").expect("valid loopback url"))
    }

    fn callback_url(&self) -> String {
        let port = self
            .server_override
            .as_ref()
            .and_then(|url| url.port())
            .map(|p| p.to_string())
            .unwrap_or_else(nb_providers::shell_policy::own_port);
        format!("http://localhost:{port}{CALLBACK}")
    }

    pub fn identity(&self) -> Result<Identity> {
        let encoded = lock(&self.kept).identity_key.clone().context("This computer has no link key yet. Sign in again.")?;
        let raw = BASE64.decode(encoded).context("The saved link key can't be read. Sign in again.")?;
        Identity::read(&raw)
    }

    /// Returns a fresh ID token, refreshing via the keychain refresh token if needed.
    pub async fn fresh_id_token(&self, force_refresh: bool) -> Result<String, TokenError> {
        let now = Utc::now().timestamp();
        if !force_refresh
            && let Some(cached) = lock(&self.token).clone()
            && now + TOKEN_REFRESH_LEAD_SECS < cached.exp
        {
            return Ok(cached.raw);
        }
        let Some(signed_in) = lock(&self.saved).account.clone() else {
            return Err(TokenError::Permanent("Sign in with your NorfBay account first.".into()));
        };
        let Some(refresh) = lock(&self.kept).refresh_token.clone() else {
            return Err(TokenError::Permanent("Your NorfBay sign-in expired. Sign in again.".into()));
        };
        let service = oidc_service(signed_in.issuer.clone());
        let person = Person { id: signed_in.sub.clone(), email: signed_in.email.clone(), name: signed_in.name.clone() };
        match oidc::still_allowed(&service, &person, &refresh).await {
            Ok(proof) => {
                if let Some(new_refresh) = proof.refresh {
                    let (used, rotated) = (refresh.clone(), new_refresh.clone());
                    let _ = self
                        .update_secrets(move |kept| {
                            if kept.refresh_token.as_deref() == Some(used.as_str()) {
                                kept.refresh_token = Some(rotated);
                            }
                        })
                        .await;
                    // Signed out or in again while NorfBay was asked: nobody keeps the new token, so it is taken back.
                    if lock(&self.kept).refresh_token.as_deref() != Some(new_refresh.as_str()) {
                        let _ = oidc::revoke(&service, &new_refresh).await;
                    }
                }
                let still =
                    lock(&self.saved).account.as_ref().is_some_and(|now| now.issuer == signed_in.issuer && now.sub == signed_in.sub);
                if !still {
                    return Err(TokenError::Transient("The NorfBay sign-in changed. Trying again.".into()));
                }
                if let Some(updated) = proof.person {
                    let mut saved = lock(&self.saved);
                    if let Some(acc) = &mut saved.account
                        && acc.issuer == signed_in.issuer
                        && acc.sub == signed_in.sub
                        && (acc.name != updated.name || acc.email != updated.email)
                    {
                        acc.name = updated.name;
                        acc.email = updated.email;
                        let _ = nb_core::files::write(&self.file, &*saved);
                    }
                }
                let (Some(raw), Some(exp)) = (proof.id_token, proof.id_token_exp) else {
                    return Err(TokenError::Permanent("NorfBay didn't return a sign-in token. Sign in again.".into()));
                };
                *lock(&self.token) = Some(CachedToken { raw: raw.clone(), exp });
                Ok(raw)
            }
            Err(Refusal::No(_)) => {
                *lock(&self.token) = None;
                Err(TokenError::Permanent("Your NorfBay sign-in expired. Sign in again.".into()))
            }
            Err(Refusal::Unknown(e)) => Err(TokenError::Transient(format!("Couldn't reach NorfBay to refresh sign-in: {e:#}"))),
        }
    }

    /// Checks whether `device_id` with uncompressed key `key` is allowed for the currently signed-in account.
    pub fn is_allowed_device(&self, device_id: &str, key: &[u8]) -> Option<String> {
        let encoded = BASE64.encode(key);
        let mut saved = lock(&self.saved);
        let acc = saved.account.clone()?;
        let device = saved
            .devices
            .iter_mut()
            .find(|d| d.id == device_id && d.key == encoded && d.account_issuer == acc.issuer && d.account_sub == acc.sub)?;
        let now = Utc::now();
        let name = device.name.clone();
        if device.last_seen.is_none_or(|seen| now - seen >= LAST_SEEN_STEP) {
            device.last_seen = Some(now);
            if let Err(e) = nb_core::files::write(&self.file, &*saved) {
                tracing::warn!("could not save linked device last_seen: {e:#}");
            }
        }
        Some(name)
    }

    pub fn rename_device(&self, device_id: &str, name: &str) {
        let mut changed = false;
        {
            let mut saved = lock(&self.saved);
            if let Some(device) = saved.devices.iter_mut().find(|d| d.id == device_id)
                && device.name != name
            {
                device.name = name.to_string();
                let _ = nb_core::files::write(&self.file, &*saved);
                changed = true;
            }
        }
        if changed {
            self.notify_changed();
        }
    }

    #[cfg(test)]
    pub(crate) fn let_in(&self, id: &str, name: &str) {
        let (id, name, key) = (id.to_string(), name.to_string(), String::new());
        let (account_issuer, account_sub) = Default::default();
        lock(&self.saved).devices.push(SavedDevice { id, key, name, account_issuer, account_sub, allowed_at: Utc::now(), last_seen: None });
    }

    /// The device with this ID, while the owner lets it use this computer.
    pub fn linked_device(self: &Arc<Self>, id: &str) -> Option<LinkedDevice> {
        let name = lock(&self.saved).devices.iter().find(|device| device.id == id)?.name.clone();
        Some(LinkedDevice { id: id.to_string(), name, account: self.clone() })
    }

    async fn update_secrets(&self, change: impl FnOnce(&mut Kept) + Send + 'static) -> Result<()> {
        // One at a time, and the copy in memory first: it must not be written over by an older one.
        static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let _turn = TURN.lock().await;
        let written = {
            let mut kept = lock(&self.kept);
            change(&mut kept);
            kept.clone()
        };
        let secrets = self.secrets.clone();
        tokio::task::spawn_blocking(move || {
            if written.refresh_token.is_none() && written.identity_key.is_none() {
                secrets.delete()
            } else {
                secrets.write(&serde_json::to_string(&written)?)
            }
        })
        .await??;
        Ok(())
    }

    pub fn snapshot(&self) -> Value {
        let saved = lock(&self.saved).clone();
        let (state, problem, waiting, online_ids) = {
            let mut live = lock(&self.live);
            live.prune_waiting(self.timing.waiting_limit);
            let waiting: Vec<Value> =
                live.waiting.iter().map(|w| json!({ "id": w.id, "name": w.name, "code": w.code, "asked_at": w.asked_at })).collect();
            let online: Vec<String> = live.online.iter().filter(|(_, s)| !s.is_empty()).map(|(id, _)| id.clone()).collect();
            (live.state, live.problem.clone(), waiting, online)
        };
        let signed_in = saved.account.is_some();
        let devices: Vec<Value> = saved
            .account
            .as_ref()
            .map(|acc| {
                saved
                    .devices
                    .iter()
                    .filter(|d| d.account_issuer == acc.issuer && d.account_sub == acc.sub)
                    .map(|d| {
                        json!({
                            "id": d.id,
                            "name": d.name,
                            "allowed_at": d.allowed_at,
                            "last_seen": d.last_seen,
                            "online": online_ids.iter().any(|id| id == &d.id),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        json!({
            "offered": self.is_offered(),
            "signed_in": signed_in,
            "name": saved.account.as_ref().map(|a| a.name.as_str()),
            "email": saved.account.as_ref().map(|a| a.email.as_str()),
            "link": {
                "on": signed_in && saved.link_on,
                "state": if signed_in && saved.link_on { state.as_str() } else { LinkState::Off.as_str() },
                "problem": if signed_in && saved.link_on { problem } else { None },
            },
            "waiting": if signed_in && saved.link_on { waiting } else { Vec::new() },
            "devices": devices,
        })
    }

    pub async fn begin_sign_in(&self, open: bool) -> Result<String, Response> {
        if !self.is_offered() {
            return Err(fail(StatusCode::CONFLICT, "Signing in with NorfBay isn't open yet."));
        }
        let service = oidc_service(self.issuer_url());
        let back = self.callback_url();
        let (begun, url) = oidc::begin(service, back)
            .await
            .map_err(|e| fail(StatusCode::BAD_GATEWAY, format!("NorfBay sign-in can't be reached: {e:#}.")))?;
        if open {
            let Some(web_url) = crate::opener::web_address(&url) else {
                return Err(fail(StatusCode::BAD_GATEWAY, "The sign-in page can't be opened."));
            };
            if let Err(e) = crate::opener::open_web(&web_url).await {
                return Err(fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")));
            }
        }
        let mut pending = lock(&self.begun);
        pending.retain(|(at, _)| at.elapsed() < SIGN_IN_LIFE);
        if pending.len() >= 5 {
            pending.remove(0);
        }
        pending.push((Instant::now(), begun));
        Ok(url)
    }

    pub async fn handle_callback(&self, caller: Caller, back: Back) -> Response {
        let begun = {
            let mut pending = lock(&self.begun);
            pending.retain(|(at, _)| at.elapsed() < SIGN_IN_LIFE);
            let pos = pending.iter().position(|(_, b)| b.state == back.state);
            pos.map(|idx| pending.remove(idx).1)
        };
        let Some(begun) = begun.filter(|_| caller == Caller::Local) else {
            return page(StatusCode::BAD_REQUEST, "This sign-in is no longer open", "Go back to NB Code and sign in again.");
        };
        let result = match (&back.code, &back.error) {
            (Some(code), None) => oidc::finish_proof(&begun, code).await,
            (_, said) => {
                let why = back.error_description.as_ref().or(said.as_ref()).map_or("it gave no reason", String::as_str);
                Err(Refusal::No(anyhow::anyhow!("{}", why.chars().take(300).collect::<String>())))
            }
        };
        let (person, proof) = match result {
            Ok(found) => found,
            Err(Refusal::No(why) | Refusal::Unknown(why)) => {
                let why = format!("{why:#}");
                activity::note(Entry {
                    kind: "sign_in",
                    what: "NorfBay sign-in refused".into(),
                    detail: why.clone(),
                    ok: false,
                    ..Entry::of("")
                });
                return page(StatusCode::FORBIDDEN, "Signing in didn't work", &why);
            }
        };
        let (Some(id_token), Some(id_token_exp)) = (proof.id_token, proof.id_token_exp) else {
            return page(StatusCode::FORBIDDEN, "Signing in didn't work", "NorfBay didn't return a sign-in token.");
        };

        let existing_key = lock(&self.kept).identity_key.clone();
        let identity_key = match existing_key {
            Some(key) => key,
            None => match Identity::generate() {
                Ok(raw) => BASE64.encode(raw),
                Err(e) => {
                    return page(StatusCode::INTERNAL_SERVER_ERROR, "Signing in didn't work", &format!("{e:#}"));
                }
            },
        };
        let refresh = proof.refresh;
        if let Err(e) = self
            .update_secrets(move |kept| {
                kept.refresh_token = refresh;
                kept.identity_key = Some(identity_key);
            })
            .await
        {
            return page(StatusCode::INTERNAL_SERVER_ERROR, "Signing in didn't work", &format!("It could not be saved: {e:#}"));
        }

        let new_account = SignedIn {
            issuer: begun.service.issuer.clone(),
            sub: person.id.clone(),
            name: person.name.clone(),
            email: person.email.clone(),
        };
        let save_result = {
            let mut saved = lock(&self.saved);
            let same_account = saved.account.as_ref().is_some_and(|prev| prev.issuer == new_account.issuer && prev.sub == new_account.sub);
            if !same_account {
                saved.devices.clear();
                self.devices_changed.send_replace(());
            }
            saved.account = Some(new_account);
            // Signing in turns the link on.
            saved.link_on = true;
            nb_core::files::write(&self.file, &*saved)
        };
        if let Err(e) = save_result {
            return page(StatusCode::INTERNAL_SERVER_ERROR, "Signing in didn't work", &format!("It could not be saved: {e:#}"));
        }

        *lock(&self.token) = Some(CachedToken { raw: id_token, exp: id_token_exp });
        self.bump_sync();
        self.notify_changed();
        activity::note(Entry { kind: "sign_in", what: "Signed in to NorfBay".into(), ..Entry::of(&person.email) });
        page(StatusCode::OK, &format!("Hello {}", person.name), "You're signed in. You can close this page and go back to NB Code.")
    }

    pub async fn sign_out(&self) -> Value {
        let prev_account = lock(&self.saved).account.clone();
        let prev_refresh = lock(&self.kept).refresh_token.clone();
        *lock(&self.saved) = Saved::default();
        *lock(&self.token) = None;
        {
            let mut live = lock(&self.live);
            live.state = LinkState::Off;
            live.problem = None;
            live.waiting.clear();
            live.online.clear();
        }
        self.bump_sync();
        self.devices_changed.send_replace(());

        let _ = std::fs::remove_file(&self.file);
        // The version before holds the same email address and device names.
        let _ = std::fs::remove_file(self.file.with_extension("previous.json"));
        if let Err(e) = self
            .update_secrets(|kept| {
                kept.refresh_token = None;
                kept.identity_key = None;
            })
            .await
        {
            tracing::warn!("could not clear NorfBay account from keychain: {e:#}");
        }
        if let (Some(acc), Some(refresh)) = (&prev_account, &prev_refresh)
            && let Err(e) = oidc::revoke(&oidc_service(acc.issuer.clone()), refresh).await
        {
            tracing::info!("could not revoke NorfBay refresh token: {e:#}");
        }
        self.notify_changed();
        if let Some(acc) = prev_account {
            activity::note(Entry { kind: "sign_in", what: "Signed out of NorfBay".into(), ..Entry::of(&acc.email) });
        }
        self.snapshot()
    }

    pub fn set_link_on(&self, on: bool) -> Result<Value, Response> {
        let written = {
            let mut saved = lock(&self.saved);
            if on && saved.account.is_none() {
                return Err(fail(StatusCode::CONFLICT, "Sign in with your NorfBay account first."));
            }
            saved.link_on = on;
            nb_core::files::write(&self.file, &*saved)
        };
        if !on {
            let mut live = lock(&self.live);
            live.state = LinkState::Off;
            live.problem = None;
            live.waiting.clear();
            live.online.clear();
        }
        self.bump_sync();
        self.notify_changed();
        match written {
            Ok(()) => Ok(self.snapshot()),
            Err(e) => Err(fail(StatusCode::INTERNAL_SERVER_ERROR, format!("Could not save link setting: {e:#}"))),
        }
    }

    pub fn allow_device(&self, id: &str, code: &str) -> Result<Value, Response> {
        let cleaned: String = code.chars().filter(|c| !c.is_whitespace()).collect();
        let waiting = {
            let mut live = lock(&self.live);
            live.prune_waiting(self.timing.waiting_limit);
            let Some(pos) = live.waiting.iter().position(|w| w.id == id) else {
                return Err(fail(StatusCode::CONFLICT, "That device is no longer waiting. Open NB Code there again."));
            };
            let matches = cleaned.len() == 6
                && cleaned.bytes().all(|b| b.is_ascii_digit())
                && bool::from(cleaned.as_bytes().ct_eq(live.waiting[pos].code.as_bytes()));
            if !matches {
                return Err(fail(StatusCode::FORBIDDEN, "That code doesn't match the one on the device."));
            }
            live.waiting.remove(pos)
        };

        let now = Utc::now();
        {
            let mut saved = lock(&self.saved);
            let Some(acc) = saved.account.clone() else {
                return Err(fail(StatusCode::CONFLICT, "Sign in with your NorfBay account first."));
            };
            saved.devices.retain(|d| d.id != waiting.id);
            saved.devices.push(SavedDevice {
                id: waiting.id.clone(),
                key: BASE64.encode(&waiting.key),
                name: waiting.name.clone(),
                account_issuer: acc.issuer,
                account_sub: acc.sub,
                allowed_at: now,
                last_seen: Some(now),
            });
            if let Err(e) = nb_core::files::write(&self.file, &*saved) {
                return Err(fail(StatusCode::INTERNAL_SERVER_ERROR, format!("Could not save allowed device: {e:#}")));
            }
        }
        lock(&self.live).online.entry(waiting.id.clone()).or_default().insert(waiting.session);
        let _ = self.cmd_tx.send(Command::Allow { session: waiting.session, device_id: waiting.id });
        self.notify_changed();
        Ok(self.snapshot())
    }

    pub fn remove_device(&self, id: &str) -> Result<Value, Response> {
        {
            let mut live = lock(&self.live);
            live.waiting.retain(|w| w.id != id);
            live.online.remove(id);
        }
        let written = {
            let mut saved = lock(&self.saved);
            let before = saved.devices.len();
            saved.devices.retain(|d| d.id != id);
            if saved.devices.len() == before { Ok(()) } else { nb_core::files::write(&self.file, &*saved) }
        };
        self.devices_changed.send_replace(());
        let _ = self.cmd_tx.send(Command::CloseDevice(id.to_string()));
        self.notify_changed();
        match written {
            Ok(()) => Ok(self.snapshot()),
            Err(e) => Err(fail(StatusCode::INTERNAL_SERVER_ERROR, format!("Could not save devices: {e:#}"))),
        }
    }

    fn device_ids(&self) -> Vec<String> {
        lock(&self.saved).devices.iter().map(|device| device.id.clone()).collect()
    }

    pub fn shut_down(&self) {
        let _ = self.shutdown_tx.send(true);
    }
}

/// Initializes the NorfBay account store and starts the background link supervisor.
pub async fn open(events: broadcast::Sender<Arc<Value>>) {
    let (account, cmd_rx, sync_rx, shutdown_rx) =
        Account::create(own_file(), SecretStore::Keychain, events, Timing::default(), None, None, None);
    account.load_from_disk().await;
    let _ = ACCOUNT.set(account.clone());
    tokio::spawn(link::run(account, cmd_rx, sync_rx, shutdown_rx));
}

pub fn shut_down() {
    if let Some(account) = ACCOUNT.get() {
        account.shut_down();
    }
}

/// Goes with each request of a linked device, so its open connections end when it is removed.
#[derive(Clone)]
pub struct LinkedDevice {
    pub id: String,
    pub name: String,
    account: Arc<Account>,
}

impl LinkedDevice {
    pub async fn ended(&self) {
        let mut changes = self.account.devices_changed.subscribe();
        while lock(&self.account.saved).devices.iter().any(|device| device.id == self.id) {
            if changes.changed().await.is_err() {
                return;
            }
        }
    }
}

/// Nothing goes on to a device that may no longer use this computer.
fn forget_notifications(app: Option<&Arc<AppState>>, account: &Account, before: Vec<String>) {
    let Some(app) = app else { return };
    let now = account.device_ids();
    for id in before.iter().filter(|id| !now.contains(id)) {
        if let Err(e) = app.alerts.forget_node(id) {
            tracing::warn!("could not turn off notifications of a removed device: {e:#}");
        }
    }
}

/// The account of this computer, once it was opened.
pub fn here() -> Option<Arc<Account>> {
    ACCOUNT.get().cloned()
}

/// The account that a request is about, and the app it is part of.
struct Here {
    account: Arc<Account>,
    app: Option<Arc<AppState>>,
}

impl FromRequestParts<Arc<AppState>> for Here {
    type Rejection = Response;

    async fn from_request_parts(_: &mut Parts, app: &Arc<AppState>) -> Result<Self, Response> {
        let account = ACCOUNT.get().ok_or_else(|| fail(StatusCode::SERVICE_UNAVAILABLE, "NorfBay account is starting up."))?;
        Ok(Self { account: account.clone(), app: Some(app.clone()) })
    }
}

/// Tests have several accounts at once, and no app around them.
#[cfg(test)]
impl FromRequestParts<Arc<Account>> for Here {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(_: &mut Parts, account: &Arc<Account>) -> Result<Self, Self::Rejection> {
        Ok(Self { account: account.clone(), app: None })
    }
}

fn require_local_person(caller: &Caller, ByAgent(by_agent): ByAgent) -> Result<(), Response> {
    if *caller != Caller::Local {
        return Err(fail(StatusCode::FORBIDDEN, ONLY_THIS_COMPUTER));
    }
    if by_agent {
        return Err(fail(StatusCode::FORBIDDEN, ONLY_A_PERSON));
    }
    Ok(())
}

pub fn routes() -> Router<Arc<AppState>> {
    routes_of()
}

fn routes_of<S: Clone + Send + Sync + 'static>() -> Router<S>
where
    Here: FromRequestParts<S>,
{
    Router::new()
        .route("/api/account", get(get_api))
        .route("/api/account/sign-in", post(sign_in_api).delete(sign_out_api))
        .route(CALLBACK, get(callback_api))
        .route("/api/account/link", put(link_api))
        .route("/api/account/devices/{id}/allow", post(allow_api))
        .route("/api/account/devices/{id}", delete(remove_api))
}

#[derive(Default, Deserialize)]
struct BeginReq {
    #[serde(default)]
    open: bool,
}

#[derive(Deserialize)]
pub struct Back {
    #[serde(default)]
    pub state: String,
    pub code: Option<String>,
    pub error: Option<String>,
    pub error_description: Option<String>,
}

#[derive(Deserialize)]
struct LinkReq {
    on: bool,
}

#[derive(Deserialize)]
struct AllowReq {
    code: String,
}

async fn get_api(Here { account, .. }: Here, Extension(caller): Extension<Caller>, ByAgent(by_agent): ByAgent) -> Json<Value> {
    let mut now = account.snapshot();
    if caller != Caller::Local || by_agent {
        for waiting in now["waiting"].as_array_mut().into_iter().flatten() {
            waiting.as_object_mut().map(|device| device.remove("code"));
        }
    }
    Json(now)
}

async fn sign_in_api(Here { account, .. }: Here, Extension(caller): Extension<Caller>, by: ByAgent, body: Bytes) -> Response {
    if let Err(refused) = require_local_person(&caller, by) {
        return refused;
    }
    let req: BeginReq = if body.is_empty() {
        BeginReq::default()
    } else {
        match serde_json::from_slice(&body) {
            Ok(req) => req,
            Err(_) => return fail(StatusCode::BAD_REQUEST, "Invalid sign-in request."),
        }
    };
    match account.begin_sign_in(req.open).await {
        Ok(url) => Json(json!({ "url": url })).into_response(),
        Err(err) => err,
    }
}

async fn callback_api(Here { account, app }: Here, Extension(caller): Extension<Caller>, Query(back): Query<Back>) -> Response {
    let before = account.device_ids();
    let answer = account.handle_callback(caller, back).await;
    forget_notifications(app.as_ref(), &account, before);
    answer
}

async fn sign_out_api(Here { account, app }: Here, Extension(caller): Extension<Caller>, by: ByAgent) -> Response {
    if let Err(refused) = require_local_person(&caller, by) {
        return refused;
    }
    let before = account.device_ids();
    let answer = account.sign_out().await;
    forget_notifications(app.as_ref(), &account, before);
    Json(answer).into_response()
}

async fn link_api(Here { account, .. }: Here, Extension(caller): Extension<Caller>, by: ByAgent, Json(req): Json<LinkReq>) -> Response {
    if let Err(refused) = require_local_person(&caller, by) {
        return refused;
    }
    match account.set_link_on(req.on) {
        Ok(snap) => Json(snap).into_response(),
        Err(err) => err,
    }
}

async fn allow_api(
    Here { account, .. }: Here,
    Extension(caller): Extension<Caller>,
    by: ByAgent,
    UrlPath(id): UrlPath<String>,
    Json(req): Json<AllowReq>,
) -> Response {
    if let Err(refused) = require_local_person(&caller, by) {
        return refused;
    }
    match account.allow_device(&id, &req.code) {
        Ok(snap) => Json(snap).into_response(),
        Err(err) => err,
    }
}

async fn remove_api(
    Here { account, app }: Here,
    Extension(caller): Extension<Caller>,
    by: ByAgent,
    UrlPath(id): UrlPath<String>,
) -> Response {
    if let Err(refused) = require_local_person(&caller, by) {
        return refused;
    }
    let before = account.device_ids();
    let answer = account.remove_device(&id);
    forget_notifications(app.as_ref(), &account, before);
    match answer {
        Ok(snap) => Json(snap).into_response(),
        Err(err) => err,
    }
}

fn page(status: StatusCode, title: &str, text: &str) -> Response {
    let safe = |text: &str| text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;");
    let html = format!(
        "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <title>NB Code</title><style>:root{{color-scheme:light dark}}body{{font:16px/1.5 system-ui;display:grid;place-items:center;\
         min-height:90vh;margin:0;padding:24px}}main{{max-width:400px}}h1{{font-size:20px}}</style>\
         <main><h1>{}</h1><p>{}</p></main></html>",
        safe(title),
        safe(text)
    );
    (status, [("referrer-policy", "no-referrer"), ("cache-control", "no-store")], Html(html)).into_response()
}

#[cfg(test)]
pub(crate) fn test_routes(account: Arc<Account>) -> Router {
    routes_of().with_state(account)
}

#[cfg(test)]
pub(crate) fn new_for_test(
    file: PathBuf,
    events: broadcast::Sender<Arc<Value>>,
    timing: Timing,
    relay: String,
    issuer: String,
    server: reqwest::Url,
) -> (Arc<Account>, mpsc::UnboundedReceiver<Command>, watch::Receiver<u64>, watch::Receiver<bool>) {
    Account::create(file, SecretStore::Memory(Mutex::new(None)), events, timing, Some(relay), Some(issuer), Some(server))
}
