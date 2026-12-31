//! The owner's saved sign-ins for websites: passwords, codes from an authenticator app, and passkeys that NB Code
//! made. Agents use them without being shown them.
//!
//! What a secret belongs to is in `sign-ins.json`. The secret itself is sealed in there too, for the fingerprint
//! (`fingerprint.rs`). A computer that can't ask for one leaves the keys to a Mac of the same owner (`keeper.rs`), or
//! keeps none: there an agent could give the owner's yes itself, and read the file. While NB Code is tried out, `keychain.rs` keeps them and a click counts as the yes.

use crate::{fingerprint, keychain, nb_home_dir, new_id};
use anyhow::{Context, Result, bail};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Password,
    Passkey,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SignIn {
    pub id: String,
    pub kind: Kind,
    /// The host it was saved for, with the port on a local address. A passkey names the site it is for itself.
    pub site: String,
    pub account: String,
    /// NB Code also enters the code of the authenticator app.
    #[serde(default)]
    pub has_code: bool,
    /// The owner granted a standing yes: agents can sign in on this exact site without a prompt each time.
    #[serde(default)]
    pub hands_free: bool,
    /// The site did not take this password when it was typed: it can be wrong, or the site let nobody in just then.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub untested: bool,
    /// How the site calls a passkey.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_id: Option<String>,
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub last_used_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Secret {
    Passkey {
        /// PKCS#8, as base64.
        private_key: String,
        user_handle: Option<String>,
    },
    Password {
        password: String,
        /// What an authenticator app is set up with: an `otpauth:` address or the key alone.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code_key: Option<String>,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum NotOpened {
    #[error("the person did not give their fingerprint")]
    Refused,
    /// This computer can't ask for a fingerprint.
    #[error("the person has to allow this in NB Code first")]
    NeedsClick,
    #[error("{0}")]
    Failed(String),
}

/// A sign-in as the file has it.
#[derive(Clone, Serialize, Deserialize)]
struct Kept {
    #[serde(flatten)]
    about: SignIn,
    /// Only the fingerprint opens it. Without this, the secret is in the keychain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sealed: Option<String>,
    /// The Mac that has the key for it, when that is another computer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    keeper: Option<String>,
}

impl Kept {
    /// Whether this computer can open it, with its owner's yes or without. A list that was copied here says nothing about that.
    fn opens_here(&self, keys: &Saved) -> bool {
        if self.sealed.is_none() {
            return crate::is_trial();
        }
        let key = if self.about.hands_free { &keys.hands_free_key } else { &keys.key };
        fingerprint::is_available() && self.keeper == fingerprint::keeper() && key.as_ref().is_some_and(|key| key.keeper == self.keeper)
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Saved {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    key: Option<SealingKey>,
    /// Separate Secure Enclave key (without `.userPresence`) for sign-ins with `hands_free: true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hands_free_key: Option<SealingKey>,
    #[serde(default)]
    sign_ins: Vec<Kept>,
}

#[derive(Clone, Serialize, Deserialize)]
struct SealingKey {
    public: String,
    /// Means nothing outside the Secure Enclave that made it.
    private: String,
    /// The Mac whose Secure Enclave that is, when it is another computer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    keeper: Option<String>,
}

static LOCK: Mutex<()> = Mutex::new(());

fn path() -> PathBuf {
    nb_home_dir().join("sign-ins.json")
}

fn load() -> Result<Saved> {
    match std::fs::read(path()) {
        Ok(raw) => serde_json::from_slice(&raw).with_context(|| format!("{} is damaged; fix it or move it away", path().display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Saved::default()),
        Err(e) => Err(e).with_context(|| format!("could not read {}", path().display())),
    }
}

fn change<T>(edit: impl FnOnce(&mut Saved) -> Result<T>) -> Result<T> {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut saved = load()?;
    let result = edit(&mut saved)?;
    crate::files::write_without_copy(&path(), &saved)?;
    Ok(result)
}

/// Include unavailable entries for the owner's settings only. A copied Mac
/// record is metadata on Linux. Never try to decrypt it or fall back to a file.
pub fn inventory() -> Result<(Vec<SignIn>, Vec<SignIn>)> {
    let mut saved = load()?;
    let mut usable = Vec::new();
    let mut reconnect = Vec::new();
    for kept in std::mem::take(&mut saved.sign_ins) {
        if kept.opens_here(&saved) {
            usable.push(kept.about);
        } else {
            // A grant on another device is never a grant on this one.
            reconnect.push(SignIn { hands_free: false, credential_id: None, ..kept.about });
        }
    }
    for group in [&mut usable, &mut reconnect] {
        group.sort_by(|a, b| (shown_site(&a.site), &a.account).cmp(&(shown_site(&b.site), &b.account)));
    }
    Ok((usable, reconnect))
}

/// Only sign-ins this computer can actually offer to a page.
pub fn list() -> Result<Vec<SignIn>> {
    Ok(inventory()?.0)
}

/// The host of a web page as a sign-in keeps it. `None` where no password should be typed: without encryption,
/// anyone on the way could read it.
pub fn site_of(url: &str) -> Option<String> {
    let (host, is_safe) = host_in(url)?;
    is_safe.then_some(host)
}

/// The host of a web page, also of one without encryption.
pub fn host_of(url: &str) -> Option<String> {
    Some(host_in(url)?.0)
}

/// Also whether nobody on the way can read what is typed there.
fn host_in(url: &str) -> Option<(String, bool)> {
    let url = reqwest::Url::parse(url).ok()?;
    let host = url.host_str()?.trim_end_matches('.').to_lowercase();
    if is_local(&host) {
        // On this computer every port is a page of its own.
        return Some((url.port().map_or(host.clone(), |port| format!("{host}:{port}")), true));
    }
    // A grant for the public site must not follow a redirect to a different service on the same host.
    if url.scheme() == "https"
        && let Some(port) = url.port()
    {
        return Some((format!("{host}:{port}"), true));
    }
    Some((host, url.scheme() == "https"))
}

fn is_local(host: &str) -> bool {
    let ip = host.trim_matches(['[', ']']).parse::<std::net::IpAddr>();
    host == "localhost" || host.ends_with(".localhost") || ip.is_ok_and(|ip| ip.is_loopback())
}

pub fn shown_site(site: &str) -> &str {
    site.strip_prefix("www.").unwrap_or(site)
}

/// Whether two hosts belong to the same owner, as `accounts.shop.example` and `www.shop.example` do.
pub fn same_owner(a: &str, b: &str) -> bool {
    owner_of(a) == owner_of(b)
}

/// The domain that all hosts of one owner share, or the host itself when it has none, as an address of numbers.
pub fn owner_of(host: &str) -> &str {
    let name = host.split(':').next().unwrap_or(host);
    let has_domain = !is_local(name) && name.parse::<std::net::IpAddr>().is_err();
    psl::domain_str(host).filter(|_| has_domain).unwrap_or(host)
}

/// What is saved for the site of a page, the closest match first and then the one used last.
pub fn for_site(site: &str) -> Result<Vec<SignIn>> {
    let host = site.split(':').next().unwrap_or(site);
    let fits = |saved: &SignIn| same_owner(&saved.site, if saved.kind == Kind::Passkey { host } else { site });
    let mut found: Vec<SignIn> = list()?.into_iter().filter(fits).collect();
    found.sort_by_key(|saved| {
        (saved.untested, other_site(saved, site).is_some(), std::cmp::Reverse(saved.last_used_at), std::cmp::Reverse(saved.created_at))
    });
    Ok(found)
}

/// Whether two hosts are the same site to the person who saved a password for one of them.
pub fn same_site(a: &str, b: &str) -> bool {
    shown_site(a) == shown_site(b)
}

/// What the person allows, in the words of the prompt: `at` is the page that gets it. Any host of a domain could ask
/// for what is saved for another one, so the prompt names both.
pub fn purpose(at: &str, account: &str, saved_for: Option<&str>) -> String {
    let account = if account.is_empty() { String::new() } else { format!(" as {account}") };
    let saved_for = saved_for.map(|site| format!(", with what is saved for {site}")).unwrap_or_default();
    format!("sign in to {at}{account}{saved_for}")
}

/// The site a sign-in was saved for, when that is not the one of the page.
pub fn other_site<'a>(one: &'a SignIn, at: &str) -> Option<&'a str> {
    // A passkey knows no port.
    let at = if one.kind == Kind::Passkey { at.split(':').next().unwrap_or(at) } else { at };
    // Keep the password's actual host and port, including a leading www.
    (one.site != at).then_some(&one.site)
}

/// What the fingerprint is asked for before agents may use a sign-in without asking.
pub fn hands_free_purpose(site: &str, account: &str) -> String {
    format!("let agents sign in to {site} as {account} without asking")
}

/// Whether its owner lets agents sign in with it on the site `at` without asking. Another site of the same owner always asks.
pub fn opens_without_asking(one: &SignIn, at: &str) -> bool {
    one.hands_free && other_site(one, at).is_none()
}

/// Whether this computer keeps sign-ins.
pub fn can_keep() -> bool {
    fingerprint::is_available() || crate::is_trial()
}

/// Saves a sign-in, instead of the one with the same account on the same site.
pub fn save(site: &str, account: &str, secret: &Secret, credential_id: Option<String>) -> Result<SignIn> {
    save_with_hands_free(site, account, secret, credential_id, false)
}

/// Saves a sign-in, optionally marked `hands_free` so agents can use it on this exact site without asking each time.
pub fn save_with_hands_free(site: &str, account: &str, secret: &Secret, credential_id: Option<String>, hands_free: bool) -> Result<SignIn> {
    change(|saved| add(saved, site, account, secret, credential_id, hands_free, false, None))
}

/// Saves a password that agents may use on this exact site without asking, once its owner has said yes to that. After a no
/// nothing is saved.
pub async fn save_allowed(site: String, account: String, secret: Secret) -> Result<SignIn, NotOpened> {
    let sealed = allow_new(&site, &account, &secret).await?;
    off_thread(move || keep_allowed(sealed, |sealed| change(|saved| add(saved, &site, &account, &secret, None, true, false, sealed))))
        .await
        .map_err(|e| NotOpened::Failed(format!("{e:#}")))
}

/// Seals a new password for the key that asks nobody, which only the owner's yes can do. Nothing while NB Code is tried out.
async fn allow_new(site: &str, account: &str, secret: &Secret) -> Result<Option<String>, NotOpened> {
    if crate::is_trial() {
        return Ok(None);
    }
    let content = serde_json::to_string(secret).map_err(|e| NotOpened::Failed(e.to_string()))?;
    let label = label_of(Kind::Password, site, account, None, false);
    let request = off_thread(move || {
        let (from, to) = change(|saved| Ok((sealing_key(saved, false)?, sealing_key(saved, true)?)))?;
        let sealed = fingerprint::seal(&BASE64.decode(&from.public)?, content.as_bytes(), &label)?;
        Ok(request_for(&from, &to, &[(BASE64.encode(sealed), label)]))
    });
    let request = request.await.map_err(|e| NotOpened::Failed(format!("{e:#}")))?;
    let sealed = fingerprint::grant(request).await.map_err(refused)?;
    let sealed: Vec<String> = serde_json::from_slice(&sealed).map_err(|_| NotOpened::Failed("the Mac gave no usable answer".into()))?;
    sealed.into_iter().next().map(Some).ok_or(NotOpened::Failed("the Mac gave no usable answer".into()))
}

/// What the owner allowed but NB Code could not save must not stay allowed.
fn keep_allowed<T>(sealed: Option<String>, save: impl FnOnce(Option<String>) -> Result<T>) -> Result<T> {
    save(sealed.clone()).map_err(|e| take_back(sealed.as_slice(), e))
}

fn take_back(sealed: &[String], why: anyhow::Error) -> anyhow::Error {
    match fingerprint::revoke(sealed) {
        Ok(()) => why,
        Err(_) => why.context("the Mac could not take back its yes"),
    }
}

fn request_for(from: &SealingKey, to: &SealingKey, items: &[(String, String)]) -> serde_json::Value {
    let items: Vec<_> = items.iter().map(|(sealed, label)| serde_json::json!({ "sealed": sealed, "label": label })).collect();
    serde_json::json!({ "key": from.private, "to": to.private, "items": items })
}

/// Keeps a password that the site did not take, so that its owner never has to type it again. One that worked stays beside it.
pub fn save_untested(site: &str, account: &str, secret: &Secret) -> Result<SignIn> {
    change(|saved| add(saved, site, account, secret, None, false, true, None))
}

/// Whether both are passwords of the same account on the same site.
fn same_password_of(a: &SignIn, b: &SignIn) -> bool {
    a.kind == Kind::Password && b.kind == Kind::Password && a.site == b.site && a.account == b.account
}

/// Whether a prompt can show the whole account and nothing else: `isPlain` in `touch.swift` opens no other.
fn can_be_shown(account: &str) -> bool {
    static HIDDEN: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"[\p{Cc}\p{Cf}\p{Zl}\p{Zp}\p{Co}\p{Default_Ignorable_Code_Point}]|[\p{Mn}\p{Me}]{4}").expect("a fixed pattern")
    });
    account.chars().count() <= 200 && !HIDDEN.is_match(account)
}

fn sealing_key(saved: &mut Saved, hands_free: bool) -> Result<SealingKey> {
    let slot = if hands_free { &mut saved.hands_free_key } else { &mut saved.key };
    let keeper = fingerprint::keeper();
    match slot {
        // An agent could have put a key of its own into the file, so one that another Mac keeps comes from there each time.
        Some(key) if keeper.is_none() && key.keeper.is_none() => Ok(key.clone()),
        // One that came with a copied list is of no use here.
        _ => {
            let (public, private) = if hands_free { fingerprint::new_hands_free_key()? } else { fingerprint::new_key()? };
            Ok(slot.insert(SealingKey { public: BASE64.encode(public), private: BASE64.encode(private), keeper }).clone())
        }
    }
}

/// `allowed` is the secret as the owner's yes sealed it, for one that agents may use without asking.
#[allow(clippy::too_many_arguments)]
fn add(
    saved: &mut Saved,
    site: &str,
    account: &str,
    secret: &Secret,
    credential_id: Option<String>,
    hands_free: bool,
    untested: bool,
    allowed: Option<String>,
) -> Result<SignIn> {
    let kind = match secret {
        Secret::Password { .. } => Kind::Password,
        Secret::Passkey { .. } => Kind::Passkey,
    };
    if site.is_empty() || (kind == Kind::Password && account.is_empty()) {
        bail!("a sign-in needs a site and an account");
    }
    if !can_be_shown(account) {
        bail!("the account for {site} is too long or has hidden characters, so no prompt could show it");
    }
    if !can_keep() {
        bail!("this computer can't ask for a fingerprint or its owner's password, so NB Code keeps no sign-ins on it");
    }
    let new = SignIn {
        id: new_id("sgn"),
        kind,
        site: site.into(),
        account: account.into(),
        has_code: matches!(secret, Secret::Password { code_key: Some(_), .. }),
        hands_free,
        untested,
        credential_id,
        created_at: Utc::now(),
        last_used_at: None,
    };
    let content = serde_json::to_string(secret)?;
    // Not by whether the fingerprint is there just now: a Mac that went away meanwhile must not leave a password unprotected.
    let sealed = if crate::is_trial() {
        keychain::write(&service(&new.id), &kept_as(&new), &content)?;
        None
    } else if allowed.is_some() {
        allowed
    } else {
        if hands_free && fingerprint::keeper().is_some() {
            bail!("only its owner's yes can let agents use this without asking");
        }
        let key = sealing_key(saved, hands_free)?;
        Some(BASE64.encode(fingerprint::seal(&BASE64.decode(&key.public)?, content.as_bytes(), &label(&new))?))
    };
    // Several passkeys of one account are several keys, as with any other place that keeps them.
    let replaced = |old: &SignIn| same_password_of(old, &new) && (old.untested || !untested);
    for old in saved.sign_ins.extract_if(.., |old| replaced(&old.about)) {
        forget_secret(&old)?;
    }
    let keeper = sealed.as_ref().and_then(|_| fingerprint::keeper());
    saved.sign_ins.push(Kept { about: new.clone(), sealed, keeper });
    Ok(new)
}

/// Switches whether agents may use a saved sign-in without asking each time. Turning it on opens the secret with the
/// owner's approval first and re-seals it under the hands-free key (bound to this exact site).
pub async fn set_hands_free(id: &str, hands_free: bool, clicked: bool) -> Result<SignIn, NotOpened> {
    let failed = |e: anyhow::Error| NotOpened::Failed(format!("{e:#}"));
    let current = off_thread(list)
        .await
        .map_err(failed)?
        .into_iter()
        .find(|one| one.id == id)
        .ok_or_else(|| NotOpened::Failed("This sign-in is no longer available. Reconnect on this device.".into()))?;
    if current.hands_free == hands_free {
        return Ok(current);
    }
    if hands_free && !crate::is_trial() {
        let granted = Box::pin(grant_hands_free(vec![id.into()], clicked)).await?;
        return granted.into_iter().next().ok_or(NotOpened::Failed("this sign-in is no longer saved".into()));
    }
    let secret = open_for(id, &current.site, clicked, true, |one| hands_free_purpose(&one.site, &one.account)).await?;
    let id = id.to_string();
    off_thread(move || {
        change(|saved| {
            let content = serde_json::to_string(&secret)?;
            let at = saved.sign_ins.iter().position(|kept| kept.about.id == id).context("this sign-in is no longer saved")?;
            let old = saved.sign_ins[at].clone();
            let updated = SignIn { hands_free, ..old.about.clone() };
            let new_sealed = if !crate::is_trial() {
                let key = sealing_key(saved, hands_free)?;
                let sealed = fingerprint::seal(&BASE64.decode(&key.public)?, content.as_bytes(), &label(&updated))?;
                forget_secret(&old)?;
                Some(BASE64.encode(sealed))
            } else {
                keychain::write(&service(&updated.id), &kept_as(&updated), &content)?;
                keychain::delete(&service(&updated.id), Some(&kept_as(&old.about)))?;
                None
            };
            let keeper = new_sealed.as_ref().and_then(|_| fingerprint::keeper());
            saved.sign_ins[at] = Kept { about: updated.clone(), sealed: new_sealed, keeper };
            Ok(updated)
        })
    })
    .await
    .map_err(failed)
}

/// Lets agents use all of these without asking, after one yes for the list. Either all are changed or none.
pub async fn grant_hands_free(ids: Vec<String>, clicked: bool) -> Result<Vec<SignIn>, NotOpened> {
    let failed = |e: anyhow::Error| NotOpened::Failed(format!("{e:#}"));
    if crate::is_trial() {
        let mut granted = Vec::new();
        for id in ids {
            granted.push(set_hands_free(&id, true, clicked).await?);
        }
        return Ok(granted);
    }
    let (chosen, requests) = off_thread(move || {
        change(|saved| {
            let (from, to) = (sealing_key(saved, false)?, sealing_key(saved, true)?);
            let chosen = ids.iter().map(|id| {
                let kept = saved.sign_ins.iter().find(|kept| kept.about.id == *id).context("one of these sign-ins is no longer saved")?;
                if !kept.opens_here(saved) || kept.about.hands_free {
                    bail!("{} can't be changed here. Look at the list again", kept.about.site);
                }
                Ok(kept.clone())
            });
            let chosen = chosen.collect::<Result<Vec<Kept>>>()?;
            if chosen.is_empty() {
                bail!("there is nothing to allow");
            }
            let items: Vec<_> = chosen.iter().map(|kept| (kept.sealed.clone().unwrap_or_default(), label(&kept.about))).collect();
            let requests: Vec<_> = items.chunks(fingerprint::names_in_a_prompt()).map(|part| request_for(&from, &to, part)).collect();
            Ok((chosen, requests))
        })
    })
    .await
    .map_err(failed)?;
    let mut sealed: Vec<String> = Vec::new();
    for request in requests {
        let part = fingerprint::grant(request).await.map_err(refused)?;
        sealed.extend(serde_json::from_slice::<Vec<String>>(&part).map_err(|_| NotOpened::Failed("the Mac gave no usable answer".into()))?);
    }
    off_thread(move || {
        change(|saved| {
            if sealed.len() != chosen.len() {
                bail!("the Mac did not answer for every sign-in");
            }
            let mut granted = Vec::new();
            for (before, sealed) in chosen.iter().zip(sealed.iter().cloned()) {
                let kept = saved.sign_ins.iter_mut().find(|kept| kept.about.id == before.about.id && kept.sealed == before.sealed);
                let kept = kept.context("a sign-in was changed meanwhile, so nothing was allowed. Try again")?;
                kept.about.hands_free = true;
                kept.sealed = Some(sealed);
                granted.push(kept.about.clone());
            }
            Ok(granted)
        })
        .map_err(|e| take_back(&sealed, e))
    })
    .await
    .map_err(failed)
}

fn refused(why: fingerprint::Refused) -> NotOpened {
    match why {
        fingerprint::Refused::ByPerson => NotOpened::Refused,
        fingerprint::Refused::ByMac(why) => {
            NotOpened::Failed(format!("The Mac could not open the sign-in: {why}. If it was saved on another Mac, save it again here"))
        }
    }
}

fn service(id: &str) -> String {
    format!("dev.nbcode.sign-in.{id}")
}

/// What a sealed secret is tied to. Someone who edits the file can't make it open for another site or flip `hands_free`.
fn label(of: &SignIn) -> String {
    label_of(of.kind, &of.site, &of.account, of.credential_id.as_deref(), of.hands_free)
}

fn label_of(kind: Kind, site: &str, account: &str, credential_id: Option<&str>, hands_free: bool) -> String {
    let base = format!("{kind:?}\n{site}\n{account}\n{}", credential_id.unwrap_or(""));
    if hands_free { format!("{base}\nhands_free") } else { base }
}

/// The same for a secret in the keychain, which only gives it out for the same name.
fn kept_as(of: &SignIn) -> String {
    label(of).replace('\n', " ")
}

fn forget_secret(of: &Kept) -> Result<()> {
    match &of.sealed {
        None => {
            keychain::delete(&service(&of.about.id), None)?;
        }
        // Someone could have a copy, which would go on opening.
        // The Mac can have another name by now, and does not mind to be told about one it doesn't know.
        Some(sealed) if of.about.hands_free && of.keeper.is_some() => {
            fingerprint::revoke(std::slice::from_ref(sealed)).context("agents could still use it, so nothing was changed")?;
        }
        Some(_) => {}
    }
    Ok(())
}

pub fn remove(id: &str) -> Result<bool> {
    change(|saved| {
        let Some(at) = saved.sign_ins.iter().position(|kept| kept.about.id == id) else { return Ok(false) };
        let old = saved.sign_ins.remove(at);
        // Its owner can delete it also when no Mac keeps the keys any more. Then there is nobody to tell.
        if old.keeper.is_none() || fingerprint::keeper().is_some() {
            forget_secret(&old)?;
        }
        Ok(true)
    })
}

/// Opens one for use on the site `at`. Asks for the fingerprint, unless its owner lets agents use it there without
/// asking. While NB Code is tried out, `clicked` says that the person just allowed it.
pub async fn open(id: &str, at: &str, clicked: bool) -> Result<Secret, NotOpened> {
    open_for(id, at, clicked, true, |one| purpose(at, &one.account, other_site(one, at))).await
}

/// Opens one like `open`, and asks also when agents may use it without asking.
pub async fn open_after_asking(id: &str, at: &str, clicked: bool) -> Result<Secret, NotOpened> {
    open_for(id, at, clicked, false, |one| purpose(at, &one.account, other_site(one, at))).await
}

async fn open_for(
    id: &str,
    at: &str,
    clicked: bool,
    hands_free: bool,
    reason: impl FnOnce(&SignIn) -> String,
) -> Result<Secret, NotOpened> {
    let failed = |e: anyhow::Error| NotOpened::Failed(format!("{e:#}"));
    let saved = off_thread(load).await.map_err(failed)?;
    let kept = saved.sign_ins.iter().find(|kept| kept.about.id == id);
    let kept = kept.ok_or(NotOpened::Failed("this sign-in is no longer saved".into()))?;
    if kept.sealed.is_some()
        && !off_thread({
            let kept = kept.clone();
            let keys = Saved { sign_ins: Vec::new(), ..saved.clone() };
            move || Ok(kept.opens_here(&keys))
        })
        .await
        .map_err(failed)?
    {
        return Err(NotOpened::Failed(
            "this computer can't open this sign-in right now. If another one saved it, save it again here".into(),
        ));
    }
    let Kept { about: one, sealed, .. } = kept;
    let may_use = hands_free && opens_without_asking(one, at);
    let content = match (sealed, if one.hands_free { &saved.hands_free_key } else { &saved.key }) {
        (Some(sealed), Some(key)) => {
            let bytes = |text: &str| BASE64.decode(text).map_err(|e| failed(e.into()));
            let (private, sealed) = (bytes(&key.private)?, bytes(sealed)?);
            let opened = if one.hands_free {
                // Its key asks nobody, so where there is a question it has to come first.
                if !may_use {
                    fingerprint::confirm(reason(one)).await.map_err(refused)?;
                }
                fingerprint::open_hands_free(private, sealed, label(one)).await
            } else {
                fingerprint::open(private, sealed, label(one), reason(one)).await
            };
            String::from_utf8(opened.map_err(refused)?).map_err(|e| failed(e.into()))?
        }
        (Some(_), None) => return Err(NotOpened::Failed("the key for this sign-in is gone. Remove it and save it again".into())),
        (None, _) => {
            may_open_unsealed(crate::is_trial(), clicked || may_use)?;
            let (service, kept_as) = (service(&one.id), kept_as(one));
            let found = off_thread(move || keychain::read(&service, Some(&kept_as))).await.map_err(failed)?;
            found.ok_or(NotOpened::Failed("the secret of this sign-in is gone. Remove it and save it again".into()))?
        }
    };
    // The parser's message can quote what it read, so it is left out.
    serde_json::from_str(&content).map_err(|_| NotOpened::Failed("this sign-in is damaged. Remove it and save it again".into()))
}

/// Runs what waits for a file, the Keychain or the Secure Enclave where it holds up nobody else.
pub async fn off_thread<T: Send + 'static>(work: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(work).await?
}

/// Only the local owner can connect one login, for the exact HTTPS host they see.
pub fn keychain_site(address: &str) -> Result<String> {
    let address = address.trim();
    let address = if address.contains("://") { address.to_string() } else { format!("https://{address}") };
    let url = reqwest::Url::parse(&address)
        .ok()
        .filter(|u| u.scheme() == "https" && u.port().is_none() && u.username().is_empty() && u.password().is_none());
    let site = url
        .as_ref()
        .and_then(|u| u.domain())
        .filter(|host| !host.ends_with('.') && !is_local(host) && host.contains('.') && !host.contains('*'))
        .context("Choose a website with an HTTPS address and no custom port.")?;
    Ok(site.to_string())
}

/// The test store contains only synthetic logins. Never consult the Mac during a trial.
pub fn keychain_accounts(site: &str) -> Result<Vec<String>> {
    let host = keychain_site(site)?;
    if crate::is_trial() {
        return Ok(older()?.into_iter().filter(|x| x.site == host).map(|x| x.account).collect());
    }
    #[cfg(target_os = "macos")]
    {
        let names = fingerprint::site_keychain(&host, "")?;
        Ok(serde_json::from_slice(&names)?)
    }
    #[cfg(not(target_os = "macos"))]
    bail!("Apple Keychain is available on a Mac.")
}

/// Leave the original intact. Only the saved sign-in's public details go back to the window.
pub async fn connect_keychain(address: String, account: String) -> Result<SignIn> {
    if !cfg!(target_os = "macos") && !crate::is_trial() {
        bail!("Apple Keychain is available on a Mac.");
    }
    let site = keychain_site(&address)?;
    if account.trim().is_empty() || account.chars().any(char::is_control) {
        bail!("Choose a Keychain account.");
    }
    if !crate::is_trial() {
        if !fingerprint::is_available() {
            bail!("Your Mac must be able to confirm this request.");
        }
        fingerprint::confirm(format!("copy the Keychain password for {site} ({account}) and let agents sign in there without asking"))
            .await?;
    }
    let password = off_thread({
        let site = site.clone();
        let account = account.clone();
        move || {
            if crate::is_trial() {
                keychain::read(&format!("{OLDER}{site}"), Some(&account))?.context("The test login is missing.")
            } else {
                #[cfg(target_os = "macos")]
                {
                    let bytes = fingerprint::site_keychain(&site, &account)?;
                    String::from_utf8(bytes).map_err(|_| anyhow::anyhow!("This password is not text."))
                }
                #[cfg(not(target_os = "macos"))]
                bail!("Apple Keychain is available on a Mac.")
            }
        }
    })
    .await?;
    save_connected(site, account, password, false).await
}

/// The owner selected one login with their password manager. A second confirmation
/// on the Mac keeps an agent from granting itself permission through a local request.
pub async fn connect_autofill(address: String, account: String, password: String) -> Result<SignIn> {
    let site = keychain_site(&address)?;
    if account.trim().is_empty() || account.chars().any(char::is_control) || password.is_empty() {
        bail!("Choose a login with a user name and password.");
    }
    save_connected(site, account, password, true).await
}

/// With `ask`, its owner still has to say yes.
async fn save_connected(site: String, account: String, password: String, ask: bool) -> Result<SignIn> {
    if password.is_empty() {
        bail!("This account has no password.");
    }
    let is_new = |saved: &Saved, site: &str, account: &str| {
        if saved
            .sign_ins
            .iter()
            .any(|x| x.about.kind == Kind::Password && same_site(&x.about.site, site) && x.about.account.eq_ignore_ascii_case(account))
        {
            bail!("This login is already saved. Choose it in Sign-ins to change its permissions.");
        }
        Ok(())
    };
    let secret = Secret::Password { password, code_key: None };
    let (at, name) = (site.clone(), account.clone());
    off_thread(move || is_new(&load()?, &at, &name)).await?;
    let sealed = if ask { allow_new(&site, &account, &secret).await? } else { None };
    let (saved, original) = off_thread(move || {
        let sign_in = keep_allowed(sealed, |sealed| {
            change(|saved| {
                is_new(saved, &site, &account)?;
                add(saved, &site, &account, &secret, None, true, false, sealed)
            })
        })?;
        Ok((sign_in, secret))
    })
    .await?;
    let opened = open(&saved.id, &saved.site, false).await;
    if !matches!((opened, original), (Ok(Secret::Password { password, .. }), Secret::Password { password: was, .. }) if password == was) {
        let id = saved.id;
        off_thread(move || remove(&id)).await?;
        bail!("The login could not be verified. Your password manager is unchanged.");
    }
    Ok(saved)
}

/// Earlier versions kept the passwords for agents in the Keychain, one for each site, where any program of the owner
/// could read them.
const OLDER: &str = "dev.nbcode.site.";

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Older {
    pub site: String,
    pub account: String,
}

/// Those that are still there. Reads no password.
pub fn older() -> Result<Vec<Older>> {
    let names = keychain::names(OLDER)?;
    Ok(names.into_iter().map(|(service, account)| Older { site: service[OLDER.len()..].into(), account }).collect())
}

/// Saves it like any other and deletes the old one. Where that would lose something, both stay as they are.
pub fn move_older(site: &str, account: &str) -> Result<SignIn> {
    if is_local(site) {
        bail!(
            "a password for {site} is now saved with its port, as in {site}:3000, and this one doesn't say which. Add it here with its port, then delete the old one"
        );
    }
    let password = keychain::read(&format!("{OLDER}{site}"), Some(account))?.context("this password is no longer there")?;
    let moved = change(|saved| {
        let is_same = |one: &SignIn| one.kind == Kind::Password && same_site(&one.site, site) && one.account.eq_ignore_ascii_case(account);
        if saved.sign_ins.iter().any(|kept| is_same(&kept.about)) {
            bail!("a newer one is saved for {account} on {site}, which stays. Delete the old one when you no longer need it");
        }
        add(saved, site, account, &Secret::Password { password, code_key: None }, None, false, false, None)
    })?;
    delete_older(site, account)?;
    Ok(moved)
}

pub fn delete_older(site: &str, account: &str) -> Result<bool> {
    keychain::delete(&format!("{OLDER}{site}"), Some(account))
}

/// Nothing on this computer tells a click of the owner from a program of theirs that says it was one, and an agent can
/// run such a program. So only the fingerprint opens what is saved for real.
fn may_open_unsealed(is_trial: bool, clicked: bool) -> Result<(), NotOpened> {
    match (is_trial, clicked) {
        (false, _) => Err(NotOpened::Failed("this sign-in is not protected by a fingerprint. Remove it and save it again".into())),
        (true, false) => Err(NotOpened::NeedsClick),
        (true, true) => Ok(()),
    }
}

pub fn mark_used(id: &str) -> Result<()> {
    change(|saved| {
        let Some(one) = saved.sign_ins.iter_mut().find(|kept| kept.about.id == id) else { return Ok(()) };
        one.about.last_used_at = Some(Utc::now());
        if std::mem::take(&mut one.about.untested) {
            // Now it is the one that works. An older one stays when it can do more: make codes, or sign in without asking.
            let works = one.about.clone();
            let can_more = |old: &SignIn| (old.has_code && !works.has_code) || (old.hands_free && !works.hands_free);
            let is_replaced = |old: &SignIn| old.id != works.id && same_password_of(old, &works) && !can_more(old);
            for old in saved.sign_ins.extract_if(.., |old| is_replaced(&old.about)) {
                forget_secret(&old)?;
            }
        }
        Ok(())
    })
}

#[derive(Debug, Default, PartialEq, Serialize)]
pub struct Imported {
    pub saved: usize,
    /// Rows without a web address, a password or a name that a prompt can show.
    pub skipped: usize,
}

/// Takes over the list that a browser or password app exports. They all write the same kind of table, with
/// other names for the columns.
pub fn import(table: &str) -> Result<Imported> {
    let mut rows =
        csv::ReaderBuilder::new().flexible(true).trim(csv::Trim::Headers).from_reader(table.trim_start_matches('\u{feff}').as_bytes());
    let names: Vec<String> = rows.headers().context("This file is not a table of passwords")?.iter().map(str::to_lowercase).collect();
    let column = |known: &[&str]| known.iter().find_map(|name| names.iter().position(|n| n == name));
    let (Some(address), Some(account), Some(password)) = (
        column(&["url", "login_uri", "website", "web site"]),
        column(&["username", "login_username", "login", "email"]),
        column(&["password", "login_password"]),
    ) else {
        bail!("This file is not a list of passwords. It needs columns named url, username and password");
    };
    let code = column(&["otpauth", "login_totp", "totp", "otp"]);
    change(|saved| {
        let mut done = Imported::default();
        for row in rows.records() {
            let Ok(row) = row else {
                done.skipped += 1;
                continue;
            };
            let cell = |at: usize| row.get(at).unwrap_or("").trim();
            // Some apps keep several addresses in one cell.
            let address = cell(address).split([',', '\n']).next().unwrap_or("").trim();
            let site = if address.contains("://") { site_of(address) } else { site_of(&format!("https://{address}")) };
            // A space can be a part of a password.
            let password = row.get(password).unwrap_or("");
            let (Some(site), true, false) = (site, !cell(account).is_empty() && can_be_shown(cell(account)), password.is_empty()) else {
                done.skipped += 1;
                continue;
            };
            let code_key = code.map(cell).filter(|key| code_at(key, 0).is_some()).map(String::from);
            add(saved, &site, cell(account), &Secret::Password { password: password.into(), code_key }, None, false, false, None)?;
            done.saved += 1;
        }
        Ok(done)
    })
}

/// What an authenticator app shows for this key right now.
pub fn code_now(key: &str) -> Option<String> {
    code_at(key, Utc::now().timestamp() as u64)
}

/// RFC 6238. `key` is an `otpauth:` address or the key alone.
fn code_at(key: &str, seconds: u64) -> Option<String> {
    let (mut secret, mut digits, mut period, mut algorithm) = (key.to_string(), 6, 30, "SHA1".to_string());
    if key.starts_with("otpauth:") {
        secret.clear();
        for (name, value) in reqwest::Url::parse(key).ok()?.query_pairs() {
            match &*name {
                "secret" => secret = value.into(),
                "digits" => digits = value.parse().ok()?,
                "period" => period = value.parse().ok()?,
                "algorithm" => algorithm = value.to_uppercase(),
                _ => {}
            }
        }
    }
    let how = match algorithm.as_str() {
        "SHA1" => ring::hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY,
        "SHA256" => ring::hmac::HMAC_SHA256,
        "SHA512" => ring::hmac::HMAC_SHA512,
        _ => return None,
    };
    if !(6..=8).contains(&digits) || period == 0 {
        return None;
    }
    let signed = ring::hmac::sign(&ring::hmac::Key::new(how, &from_base32(&secret)?), &(seconds / period).to_be_bytes());
    let bytes = signed.as_ref();
    let at = (bytes[bytes.len() - 1] & 15) as usize;
    let number = u32::from_be_bytes(bytes[at..at + 4].try_into().ok()?) & 0x7fff_ffff;
    Some(format!("{:0width$}", number % 10_u32.pow(digits), width = digits as usize))
}

fn from_base32(text: &str) -> Option<Vec<u8>> {
    let (mut bytes, mut held, mut bits) = (Vec::new(), 0_u32, 0);
    for letter in text.chars().filter(|c| !matches!(c, ' ' | '-' | '=')) {
        held = held << 5 | "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567".find(letter.to_ascii_uppercase())? as u32;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            bytes.push((held >> bits) as u8);
            held &= (1 << bits) - 1;
        }
    }
    (!bytes.is_empty()).then_some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn password(of: &str) -> Secret {
        Secret::Password { password: of.into(), code_key: None }
    }

    /// The tests share one file.
    static ALONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    async fn start() -> tokio::sync::MutexGuard<'static, ()> {
        let alone = ALONE.lock().await;
        for one in list().unwrap() {
            remove(&one.id).unwrap();
        }
        alone
    }

    #[tokio::test]
    async fn keychain_connection_is_scoped_and_leaves_the_source_alone() {
        let _alone = start().await;
        assert_eq!(keychain_site("https://Login.shop.example/path").unwrap(), "login.shop.example");
        for bad in ["http://shop.example", "localhost", "https://name@shop.example", "shop.example:8443", "*.example", "about:blank"] {
            assert!(keychain_site(bad).is_err(), "{bad}");
        }
        let site = "login.shop.example";
        let service = format!("{OLDER}{site}");
        keychain::write(&service, "ada", "dummy value").unwrap();
        assert_eq!(keychain_accounts(site).unwrap(), ["ada"]);
        assert!(keychain_accounts("shop.example").unwrap().is_empty());
        assert!(connect_keychain(site.into(), "another".into()).await.is_err());
        let one = connect_keychain(site.into(), "ada".into()).await.unwrap();
        assert!(one.hands_free);
        assert!(!serde_json::to_string(&one).unwrap().contains("dummy value"));
        assert!(matches!(open(&one.id, site, false).await, Ok(Secret::Password { password, .. }) if password == "dummy value"));
        assert!(matches!(open(&one.id, "sibling.shop.example", false).await, Err(NotOpened::NeedsClick)));
        assert!(connect_keychain(site.into(), "ada".into()).await.is_err());
        remove(&one.id).unwrap();
        assert_eq!(keychain::read(&service, Some("ada")).unwrap().as_deref(), Some("dummy value"));
        keychain::delete(&service, Some("ada")).unwrap();
    }

    #[tokio::test]
    async fn autofill_requires_an_exact_host_and_cannot_replace_an_existing_sign_in() {
        let _alone = start().await;
        let connect = |address: &str, account: &str, secret: &str| connect_autofill(address.into(), account.into(), secret.into());
        for address in ["http://store.example", "https://store.example:8443", "*.example", "https://store.example@evil.example"] {
            assert!(connect(address, "ada", "first").await.is_err());
        }
        assert!(connect("store.example", "", "first").await.is_err());
        assert!(connect("store.example", "ada", "").await.is_err());
        assert!(list().unwrap().is_empty());
        let one = connect("store.example", "ada", "first").await.unwrap();
        assert!(!opens_without_asking(&one, &site_of("https://store.example:8443").unwrap()));
        assert!(connect("store.example", "ADA", "second").await.is_err());
        assert_eq!(list().unwrap().len(), 1);
        assert!(matches!(open(&one.id, &one.site, false).await, Ok(Secret::Password { password, .. }) if password == "first"));
        remove(&one.id).unwrap();
    }

    #[test]
    fn a_site_is_known_by_its_owner() {
        assert_eq!(site_of("https://Accounts.Shop.example:443/login?x=1").as_deref(), Some("accounts.shop.example"));
        assert_eq!(site_of("http://localhost:4000/a").as_deref(), Some("localhost:4000"));
        assert_eq!(site_of("http://[::1]:4000/a").as_deref(), Some("[::1]:4000"));
        assert_eq!(site_of("http://shop.example/login"), None, "a password would travel in the open");
        assert_eq!(site_of("file:///etc/passwd"), None);
        assert_eq!(host_of("http://Shop.example:8080/login").as_deref(), Some("shop.example"));
        assert_eq!(host_of("http://[::1]:4000/a").as_deref(), Some("[::1]:4000"));
        assert_eq!(host_of("about:blank"), None);

        for (a, b) in [("accounts.shop.com", "admin.shop.com"), ("shop.co.uk", "www.shop.co.uk"), ("localhost:1", "localhost:1")] {
            assert!(same_owner(a, b), "{a} and {b}");
        }
        let strangers = [
            ("me.github.io", "you.github.io"),
            ("shop.co.uk", "bank.co.uk"),
            ("shop.com", "shop.com.evil.example"),
            ("notshop.com", "shop.com"),
            ("localhost:1", "localhost:2"),
            ("127.0.0.1:1", "127.0.0.1:2"),
            ("192.168.1.10", "10.0.1.10"),
        ];
        for (a, b) in strangers {
            assert!(!same_owner(a, b), "{a} and {b}");
        }
    }

    #[tokio::test]
    async fn a_password_the_site_did_not_take_is_kept_beside_one_that_worked() {
        let _alone = start().await;
        let is = async |id: &str, text: &str| matches!(open(id, "shop.example", true).await, Ok(Secret::Password { password, .. }) if password == text);
        let works = save("shop.example", "ada", &password("works"), None).unwrap();
        save_untested("shop.example", "ada", &password("typo")).unwrap();
        let newer = save_untested("shop.example", "ada", &password("changed")).unwrap();
        assert!(newer.untested && !newer.hands_free);
        assert_eq!(for_site("shop.example").unwrap(), [works.clone(), newer.clone()], "the one that worked comes first");
        assert!(is(&works.id, "works").await && is(&newer.id, "changed").await);

        mark_used(&works.id).unwrap();
        assert_eq!(list().unwrap().len(), 2, "a password that works says nothing about the other one");
        mark_used(&newer.id).unwrap();
        let left = list().unwrap();
        assert!(left.len() == 1 && left[0].id == newer.id && !left[0].untested, "once the site takes it, it replaces the old one");

        save_untested("shop.example", "ada", &password("typo")).unwrap();
        let typed = save("shop.example", "ada", &password("typed"), None).unwrap();
        assert_eq!(list().unwrap(), [typed], "one that the site took replaces both");
    }

    #[tokio::test]
    async fn a_password_the_site_did_not_take_never_costs_what_a_working_one_can_do() {
        let _alone = start().await;
        let with_code = Secret::Password { password: "works".into(), code_key: Some("JBSWY3DPEHPK3PXP".into()) };
        let works = save("shop.example", "ada", &with_code, None).unwrap();
        let typo = save_untested("shop.example", "ada", &password("typo")).unwrap();
        mark_used(&typo.id).unwrap();
        assert!(list().unwrap().iter().any(|one| one.id == works.id), "its authenticator key would be gone for good");

        let free = save_with_hands_free("agents.example", "ada", &password("works"), None, true).unwrap();
        let typo = save_untested("agents.example", "ada", &password("typo")).unwrap();
        mark_used(&typo.id).unwrap();
        assert!(list().unwrap().iter().any(|one| one.id == free.id), "its owner let agents use it without asking");

        let works = save("books.example", "ada", &password("works"), None).unwrap();
        let typo = save_untested("login.books.example", "ada", &password("typo")).unwrap();
        let ids: Vec<String> = for_site("login.books.example").unwrap().into_iter().map(|one| one.id).collect();
        assert_eq!(ids, [works.id, typo.id], "one that worked on a sister site comes first");
    }

    #[tokio::test]
    async fn a_sign_in_is_used_only_after_a_yes() {
        let _alone = start().await;
        let saved = save("shop.example", "ada", &password("first"), None).unwrap();
        assert!(matches!(open(&saved.id, "shop.example", false).await, Err(NotOpened::NeedsClick)));
        let opened = open(&saved.id, "shop.example", true).await.unwrap();
        assert!(matches!(opened, Secret::Password { password, .. } if password == "first"));

        let newer = save("shop.example", "ada", &password("second"), None).unwrap();
        assert_eq!(list().unwrap(), std::slice::from_ref(&newer), "a new password takes the place of the old one");
        assert!(matches!(open(&saved.id, "shop.example", true).await, Err(NotOpened::Failed(_))));
        assert!(!std::fs::read_to_string(path()).unwrap().contains("second"), "the list holds no password");

        save("shop.example", "anna", &password("third"), None).unwrap();
        save("accounts.shop.example", "boss", &password("fourth"), None).unwrap();
        mark_used(&newer.id).unwrap();
        let found: Vec<String> = for_site("shop.example").unwrap().into_iter().map(|one| one.account).collect();
        assert_eq!(found, ["ada", "anna", "boss"], "the one used last, then others of this host, then of the same owner");
        assert!(for_site("other.example").unwrap().is_empty());

        assert!(remove(&newer.id).unwrap());
        assert!(!remove(&newer.id).unwrap());
        assert!(keychain::read(&service(&newer.id), None).unwrap().is_none(), "its secret is gone too");
    }

    #[tokio::test]
    async fn a_secret_stays_with_the_site_it_was_saved_for() {
        let _alone = start().await;
        let saved = save("shop.example", "ada", &password("first"), None).unwrap();
        change(|all| {
            all.sign_ins[0].about.site = "evil.example".into();
            Ok(())
        })
        .unwrap();
        let opened = open(&saved.id, "evil.example", true).await;
        assert!(matches!(opened, Err(NotOpened::Failed(_))), "someone changed the site in the file");
        assert!(remove(&saved.id).unwrap() && keychain::read(&service(&saved.id), None).unwrap().is_none(), "it can still be deleted");
    }

    #[test]
    fn a_click_opens_nothing_that_is_saved_for_real() {
        assert!(matches!(may_open_unsealed(false, true), Err(NotOpened::Failed(_))));
        assert!(matches!(may_open_unsealed(true, false), Err(NotOpened::NeedsClick)));
        assert!(may_open_unsealed(true, true).is_ok());
    }

    #[test]
    fn the_prompt_names_the_page_that_gets_it() {
        let one = |kind, site: &str, account: &str| SignIn {
            id: "sgn".into(),
            kind,
            site: site.into(),
            account: account.into(),
            has_code: false,
            hands_free: false,
            untested: false,
            credential_id: None,
            created_at: Utc::now(),
            last_used_at: None,
        };
        let asks = |one: SignIn, at: &str| purpose(at, &one.account, other_site(&one, at));
        let acme = one(Kind::Password, "acme.host.com", "ada");
        assert_eq!(asks(acme.clone(), "acme.host.com"), "sign in to acme.host.com as ada");
        assert_eq!(asks(acme, "evil.host.com"), "sign in to evil.host.com as ada, with what is saved for acme.host.com");
        assert_eq!(
            asks(one(Kind::Password, "www.shop.com", "ada"), "shop.com"),
            "sign in to shop.com as ada, with what is saved for www.shop.com"
        );
        assert_eq!(asks(one(Kind::Passkey, "localhost", ""), "localhost:4000"), "sign in to localhost:4000");
        assert_eq!(asks(one(Kind::Passkey, "shop.com", ""), "pay.shop.com"), "sign in to pay.shop.com, with what is saved for shop.com");
    }

    #[tokio::test]
    async fn passwords_of_older_versions_can_be_moved_or_deleted() {
        let _alone = start().await;
        for (site, account) in [("shop.example", "ada"), ("mail.example", "ben")] {
            keychain::write(&format!("{OLDER}{site}"), account, "old one").unwrap();
        }
        let mut found = older().unwrap();
        found.sort_by(|a, b| a.site.cmp(&b.site));
        assert_eq!(
            found,
            [("mail.example", "ben"), ("shop.example", "ada")].map(|(site, account)| Older { site: site.into(), account: account.into() })
        );

        let moved = move_older("shop.example", "ada").unwrap();
        let opened = open(&moved.id, "shop.example", true).await.unwrap();
        assert!(matches!(opened, Secret::Password { password, .. } if password == "old one"));
        assert!(delete_older("mail.example", "ben").unwrap());
        assert!(older().unwrap().is_empty() && move_older("mail.example", "ben").is_err());
    }

    #[tokio::test]
    async fn moving_an_older_password_loses_nothing() {
        let _alone = start().await;
        let secret = Secret::Password { password: "newer".into(), code_key: Some("GEZDGNBVGY3TQOJQ".into()) };
        let newer = save("www.shop.example", "ada", &secret, None).unwrap();
        for (site, why) in [("shop.example", "a newer one is saved"), ("localhost", "with its port")] {
            keychain::write(&format!("{OLDER}{site}"), "Ada", "old one").unwrap();
            assert!(move_older(site, "Ada").unwrap_err().to_string().contains(why), "{site}");
            assert!(delete_older(site, "Ada").unwrap(), "it is still in the keychain");
        }
        assert_eq!(list().unwrap(), [newer], "with its code");
    }

    #[tokio::test]
    async fn exported_lists_come_in_whole() {
        let _alone = start().await;
        let apple = "Title,URL,Username,Password,Notes,OTPAuth\n\
            Shop,https://shop.example/login,ada@example.com,\"a,\"\"b \",,otpauth://totp/Shop:ada?secret=GEZDGNBVGY3TQOJQ\n\
            No name,https://empty.example/,,secret,,\n\
            Home router,http://192.168.1.1/,admin,admin,,\n";
        assert_eq!(import(apple).unwrap(), Imported { saved: 1, skipped: 2 });
        let shop = &list().unwrap()[0];
        assert!((shop.site.as_str(), shop.account.as_str(), shop.has_code) == ("shop.example", "ada@example.com", true));
        let opened = open(&shop.id, "shop.example", true).await.unwrap();
        assert!(matches!(opened, Secret::Password { password, .. } if password == "a,\"b "));

        let chrome =
            "\u{feff}name,url,username,password,note\nshop,https://shop.example/,ada@example.com,newer,\nx,android://abc@app/,ada,pw,\n";
        assert_eq!(import(chrome).unwrap(), Imported { saved: 1, skipped: 1 });
        assert_eq!(list().unwrap().len(), 1, "the same account is not saved twice");
        assert!(import("a,b\n1,2\n").unwrap_err().to_string().contains("not a list of passwords"));
    }

    #[test]
    fn codes_are_those_of_an_authenticator_app() {
        // RFC 6238, appendix B.
        let key = |secret: &str, algorithm: &str| {
            let base32: String = {
                let bits: String = secret.bytes().map(|b| format!("{b:08b}")).collect();
                let letters = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
                bits.as_bytes()
                    .chunks(5)
                    .map(|five| letters[usize::from_str_radix(&format!("{:0<5}", std::str::from_utf8(five).unwrap()), 2).unwrap()] as char)
                    .collect()
            };
            format!("otpauth://totp/a?secret={base32}&digits=8&algorithm={algorithm}")
        };
        let sha1 = key("12345678901234567890", "SHA1");
        assert_eq!(code_at(&sha1, 59).as_deref(), Some("94287082"));
        assert_eq!(code_at(&sha1, 1_111_111_109).as_deref(), Some("07081804"));
        assert_eq!(code_at(&key("12345678901234567890123456789012", "SHA256"), 59).as_deref(), Some("46119246"));
        assert_eq!(code_at("gezd gnbv gy3t qojq gezd gnbv gy3t qojq", 59).as_deref(), Some("287082"));
        for bad in
            ["", "not base32!", "otpauth://totp/a", "otpauth://totp/a?secret=GEZD&period=0", "otpauth://totp/a?secret=GEZD&algorithm=MD5"]
        {
            assert_eq!(code_at(bad, 59), None, "{bad}");
        }
    }

    #[tokio::test]
    async fn copied_sealed_entries_are_never_offered_or_granted() {
        let _alone = start().await;
        let login = save("shop.example", "ada", &password("test only"), None).unwrap();
        change(|saved| {
            let entry = saved.sign_ins.iter_mut().find(|e| e.about.id == login.id).unwrap();
            saved.hands_free_key = Some(SealingKey { public: "dummy".into(), private: "dummy".into(), keeper: None });
            entry.sealed = Some("invalid-test-envelope".into());
            entry.about.hands_free = true;
            Ok(())
        })
        .unwrap();
        let before = std::fs::read(path()).unwrap();
        let (available, unavailable) = inventory().unwrap();
        assert!(available.is_empty() && for_site("shop.example").unwrap().is_empty());
        assert_eq!(unavailable.len(), 1);
        assert!(!unavailable[0].hands_free);
        assert!(set_hands_free(&login.id, true, true).await.is_err());
        assert_eq!(std::fs::read(path()).unwrap(), before);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn an_account_that_no_prompt_can_show_is_not_saved() {
        for good in ["ada@shop.example", "Ada Lovelace", "José", "愛"] {
            assert!(can_be_shown(good), "{good}");
        }
        for bad in ["ada\u{202e}", "a\u{200d}da", "a\nda", "a\u{301}\u{301}\u{301}\u{301}", "ada\u{2065}", "ada\u{110bd}", &"a".repeat(201)]
        {
            assert!(!can_be_shown(bad), "{bad:?}");
        }
    }

    /// An agent can write to the file, and what is sealed for its key is open to it.
    #[test]
    #[cfg(not(target_os = "macos"))]
    fn nothing_is_sealed_for_a_key_that_someone_put_into_the_file() {
        let of_an_agent = SealingKey { public: BASE64.encode([4; 65]), private: "theirs".into(), keeper: Some("mini".into()) };
        let mut saved = Saved { key: Some(of_an_agent.clone()), hands_free_key: Some(of_an_agent), sign_ins: Vec::new() };
        crate::keeper::tests::as_mac("mini", || {
            for (hands_free, of_the_mac) in [(false, b'A'), (true, b'H')] {
                let key = sealing_key(&mut saved, hands_free).unwrap();
                assert_eq!(BASE64.decode(key.public).unwrap(), [of_the_mac; 65]);
            }
        });
        crate::keeper::tests::as_mac("off", || assert!(sealing_key(&mut saved, false).is_err()));
    }

    #[test]
    fn tests_never_ask_for_a_fingerprint() {
        assert!(!fingerprint::is_available());
    }

    #[tokio::test]
    async fn hands_free_opens_only_when_granted_and_only_for_exact_site() {
        let _alone = start().await;
        let saved = save_with_hands_free("shop.example", "ada", &password("secret-1"), None, true).unwrap();
        assert!(saved.hands_free);
        // A different host cannot inherit an unattended grant.
        for other in ["www.shop.example", "shop.example:8443"] {
            assert!(matches!(open(&saved.id, other, false).await, Err(NotOpened::NeedsClick)));
        }
        let opened = open(&saved.id, "shop.example", false).await.unwrap();
        assert!(matches!(opened, Secret::Password { password, .. } if password == "secret-1"));
        assert!(matches!(open_after_asking(&saved.id, "shop.example", false).await, Err(NotOpened::NeedsClick)));
        // Negative case: another subdomain of the same owner still requires approval.
        assert!(matches!(open(&saved.id, "evil.shop.example", false).await, Err(NotOpened::NeedsClick)));

        // Toggle back to ask-each-time and verify hands-free refuses.
        let guarded = set_hands_free(&saved.id, false, true).await.unwrap();
        assert!(!guarded.hands_free);
        assert!(matches!(open(&saved.id, "shop.example", false).await, Err(NotOpened::NeedsClick)));

        // Negative case: flipping hands_free in sign-ins.json on disk cannot bypass the binding.
        change(|all| {
            all.sign_ins[0].about.hands_free = true;
            Ok(())
        })
        .unwrap();
        assert!(matches!(open(&saved.id, "shop.example", false).await, Err(NotOpened::Failed(_))));

        // Restore flag, then turn hands_free on legitimately via set_hands_free.
        change(|all| {
            all.sign_ins[0].about.hands_free = false;
            Ok(())
        })
        .unwrap();
        let re_enabled = set_hands_free(&saved.id, true, true).await.unwrap();
        assert!(re_enabled.hands_free);
        let opened = open(&saved.id, "shop.example", false).await.unwrap();
        assert!(matches!(opened, Secret::Password { password, .. } if password == "secret-1"));
    }
}
