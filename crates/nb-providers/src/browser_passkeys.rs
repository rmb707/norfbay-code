//! Passkeys for the pages that NB Code opens. A page asks for one as in any browser (`browser_passkeys.js`), its
//! owner agrees with a fingerprint, and NB Code signs this one request with the key it saved. The browser only makes new
//! keys: one of its own that signs could be asked again before anyone takes it away.

use crate::browser::{CdpClient, note};
use crate::browser_asks::Asker;
use crate::browser_pipe::read_said;
use anyhow::{Context, Result, bail};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use chrono::Utc;
use nb_core::Capability;
use nb_core::sign_ins::{self, Kind, NotOpened, Secret, SignIn, off_thread};
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, Ed25519KeyPair, RSA_PKCS1_SHA256, RsaKeyPair};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::time::Duration;

const PAGE: &str = include_str!("browser_passkeys.js");
const BINDING: &str = "nbPasskey";
/// The browser makes a key at once. The page may still think about what it got.
const MADE_WITHIN: Duration = Duration::from_secs(30);
/// The marks of a signature (WebAuthn, "Authenticator Data").
const OWNER_WAS_THERE: u8 = 1;
const OWNER_WAS_VERIFIED: u8 = 4;
/// The origins of the pages around a page, the outermost last. No page can change what this says.
const AROUND_JS: &str =
    "(() => { let all = ''; for (let i = 0, one; (one = location.ancestorOrigins[i]); i++) all += one + ' '; return all; })()";

#[derive(Deserialize)]
struct Request {
    id: String,
    kind: String,
    site: Option<String>,
    account: Option<String>,
    /// The page takes a passkey when its owner picks one, and goes on without.
    #[serde(default)]
    conditional: bool,
    #[serde(default)]
    wanted: Value,
    /// Passkeys the account already has.
    #[serde(default)]
    exclude: Value,
    /// When it is done: whether the page took the passkey.
    ok: Option<bool>,
}

/// A page that takes a passkey while it shows its sign-in form.
pub(crate) struct Offer {
    asked: Asked,
    pub(crate) site: String,
}

/// One request of a page, and where its answer goes.
struct Asked {
    context: Value,
    /// The unique name of that context.
    place: Value,
    url: String,
    /// The page around it all, when one of another origin is.
    inside: Option<String>,
    request: Request,
}

struct Running {
    context: Value,
    id: String,
    task: tokio::task::AbortHandle,
    /// The page has its new passkey, and what is left is to save it.
    is_made: bool,
}

impl Running {
    /// That goes on when the page leaves, which many do as soon as they have a passkey.
    fn is_saving(&self) -> bool {
        self.is_made && !self.task.is_finished()
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if !self.is_made {
            self.task.abort(); // This also takes the question to the owner away.
        }
    }
}

/// Answers what this page asks for passkeys from now on.
pub(crate) fn watch(cdp: &Arc<CdpClient>, asker: Arc<Asker>) {
    let (mut events, page) = (cdp.events(), Arc::downgrade(cdp));
    cdp.tell(None, "Runtime.addBinding", json!({ "name": BINDING }));
    let script = json!({ "source": format!("({PAGE})({})", asker.windowless), "runImmediately": true });
    cdp.tell(None, "Page.addScriptToEvaluateOnNewDocument", script);
    tokio::spawn(async move {
        let mut running: Vec<Running> = Vec::new();
        // The browser made a key, which it does only after its owner said yes. The page says when it has it, and could lie.
        let mut has_key = false;
        while let Some(event) = events.recv().await {
            let Some(cdp) = page.upgrade().filter(|_| event["sessionId"].is_null()) else { continue };
            let params = &event["params"];
            match event["method"].as_str() {
                Some("Runtime.executionContextsCleared") => {
                    running.retain(Running::is_saving);
                    cdp.offer.lock().expect("offer lock").take();
                }
                Some("Page.frameNavigated") if params["frame"]["parentId"].is_null() => cdp.goes_on(&asker),
                Some("Runtime.executionContextDestroyed") => {
                    let gone = &params["executionContextId"];
                    running.retain(|one| one.context != *gone || one.is_saving());
                    cdp.offer.lock().expect("offer lock").take_if(|offer| offer.asked.context == *gone);
                }
                Some("WebAuthn.credentialAdded") => has_key = true,
                Some("Runtime.bindingCalled") => {
                    let Some(request) = request_in(params) else { continue };
                    if request.kind == "done" && std::mem::take(&mut has_key) {
                        let is_made = request.ok == Some(true);
                        running.iter_mut().filter(|one| one.id == request.id).for_each(|one| one.is_made = is_made);
                    }
                    if request.kind == "stop" {
                        running.retain(|one| one.id != request.id);
                        cdp.offer.lock().expect("offer lock").take_if(|offer| offer.asked.request.id == request.id);
                    } else if request.kind != "done" {
                        let (context, id) = (params["executionContextId"].clone(), request.id.clone());
                        let waits = running.iter().any(Running::is_saving);
                        let task = tokio::spawn(serve(cdp, asker.clone(), context.clone(), request, waits)).abort_handle();
                        running.push(Running { context, id, task, is_made: false });
                    }
                }
                _ => {}
            }
        }
    });
}

fn request_in(params: &Value) -> Option<Request> {
    let payload = params["payload"].as_str().filter(|_| params["name"] == BINDING)?;
    read_said(payload).ok()
}

/// `waits` for the passkey that is being saved: the page can sign in with it at once.
async fn serve(cdp: Arc<CdpClient>, asker: Arc<Asker>, context: Value, request: Request, waits: bool) {
    // The page could say anything about itself. The browser knows, also when a site locked a page in, which then no longer
    // belongs to it: the address still does.
    let (url, place) = cdp.origin_of(&context).unwrap_or_default();
    let around = json!({ "expression": AROUND_JS, "uniqueContextId": place, "returnByValue": true });
    let around = cdp.call("Runtime.evaluate", around).await.unwrap_or_default();
    let around: Vec<&str> = around["result"]["value"].as_str().unwrap_or_default().split_whitespace().collect();
    let inside = around.last().filter(|_| around.iter().any(|one| *one != url)).map(|top| top.to_string());
    let site = passkey_site(&url, request.site.as_deref());
    let asked = Asked { context, place, url, inside, request };
    // One at a time, so that a page can't line up questions.
    let only = if waits { Some(asker.passkey.lock().await) } else { asker.passkey.try_lock().ok() };
    let Some(only) = only else { return asked.reply(&cdp, json!({ "refused": true })).await };
    let reply = match site {
        // The browser says what is wrong with it.
        None => json!({}),
        Some(site) if asked.request.kind == "create" => match create(&cdp, &asker, &asked, &site).await {
            Some(reply) => reply,
            None => return,
        },
        Some(site) if asked.request.conditional => {
            if asker.windowless {
                *cdp.offer.lock().expect("offer lock") = Some(Offer { asked, site });
                return;
            }
            json!({})
        }
        Some(site) => get(&cdp, &asker, &asked, &site).await,
    };
    drop(only); // With its answer the page can ask for the next one.
    asked.reply(&cdp, reply).await;
}

/// The site a request is for, when it belongs to the page that asks.
fn passkey_site(origin: &str, asked: Option<&str>) -> Option<String> {
    sign_ins::site_of(origin)?;
    let url = reqwest::Url::parse(origin).ok()?;
    let host = url.host_str()?.to_lowercase();
    let site = asked.map_or(host.clone(), str::to_lowercase);
    let above = host.ends_with(&format!(".{site}")) && sign_ins::same_owner(&host, &site);
    (host == site || above).then_some(site)
}

impl Asked {
    async fn reply(&self, cdp: &CdpClient, answer: Value) {
        let script = format!("document.dispatchEvent(new CustomEvent({}, {{ detail: {answer} }}))", json!(self.request.id));
        let _ = cdp.call("Runtime.evaluate", json!({ "expression": script, "uniqueContextId": self.place, "userGesture": true })).await;
    }

    /// Whether the page's list of passkeys has this one. An empty list means any.
    fn names(list: &Value, one: &SignIn) -> bool {
        let id = |known: &Value| URL_SAFE_NO_PAD.decode(known["id"].as_str().unwrap_or_default()).ok();
        let own = one.credential_id.as_deref().and_then(|id| STANDARD.decode(id).ok());
        list.as_array().is_some_and(|list| list.iter().any(|known| id(known) == own))
    }
}

/// Whether its owner may be asked for this page now. Otherwise it could ask until they give in.
async fn may_ask(cdp: &CdpClient, asker: &Asker, asked: &Asked) -> bool {
    let here = sign_ins::site_of(&asked.url).unwrap_or_default();
    asker.follow_click();
    if asker.ran_script(&here) {
        let why = "An agent ran a script on this site, so NB Code doesn't take its request for a passkey as the page's own. Sign in with NB Code's own sign-in instead.";
        note(&cdp.console, "warning", why).await;
        return false;
    }
    if asker.is_barred() {
        note(&cdp.console, "warning", &Capability::SignIn.refusal()).await;
        return false;
    }
    !asker.is_refused(&here) && asker.may_ask()
}

async fn saved() -> Vec<SignIn> {
    off_thread(sign_ins::list).await.unwrap_or_default()
}

/// What signs the page in.
async fn get(cdp: &CdpClient, asker: &Asker, asked: &Asked, site: &str) -> Value {
    let no = if asker.windowless { json!({ "refused": true }) } else { json!({}) };
    if !may_ask(cdp, asker, asked).await {
        return no;
    }
    let allowed = &asked.request.wanted["allowCredentials"];
    let fits = |one: &SignIn| {
        let any = allowed.as_array().is_none_or(Vec::is_empty);
        one.kind == Kind::Passkey && one.site == site && (any || Asked::names(allowed, one))
    };
    let saved = saved().await.into_iter().filter(fits);
    let signed = match saved.max_by_key(|one| (asker.is_chosen(&one.id), one.last_used_at, one.created_at)) {
        Some(one) => match sign_with(asker, asked, &one).await {
            Ok(passkey) => Some(passkey),
            Err(problem) => {
                note(&cdp.console, "warning", &format!("The passkey for {site} was not used: {problem}.")).await;
                None
            }
        },
        None if asker.windowless => asker.own_passkey(site, &asked.url, asked.request.wanted.clone()).await,
        None => None,
    };
    signed.map_or(no, |passkey| json!({ "signed": passkey }))
}

async fn sign_with(asker: &Asker, asked: &Asked, one: &SignIn) -> Result<Value, NotOpened> {
    let Secret::Passkey { private_key, user_handle } = asker.open(one, &asked.url).await? else {
        return Err(NotOpened::Failed("it is not a passkey".into()));
    };
    let signed = assertion(one, &private_key, user_handle.as_deref(), asked).map_err(|e| NotOpened::Failed(format!("{e:#}")))?;
    let id = one.id.clone();
    if let Err(e) = off_thread(move || sign_ins::mark_used(&id)).await {
        tracing::warn!("could not note when a passkey was used: {e:#}");
    }
    Ok(signed)
}

/// Signs in where the page offers it beside its form. False when it no longer does.
pub(crate) async fn take_offer(cdp: &Arc<CdpClient>, asker: &Asker, one: &SignIn) -> Result<bool, NotOpened> {
    let offer = cdp.offer.lock().expect("offer lock").take_if(|offer| offer.site == one.site);
    let Some(Offer { asked, .. }) = offer else { return Ok(false) };
    let busy = |_| NotOpened::Failed("the page asks for another passkey right now".into());
    let _only = asker.passkey.try_lock().map_err(busy)?;
    let signed = sign_with(asker, &asked, one).await?;
    asked.reply(cdp, json!({ "signed": signed })).await;
    Ok(true)
}

/// Lets the page make a passkey and saves it.
async fn create(cdp: &Arc<CdpClient>, asker: &Asker, asked: &Asked, site: &str) -> Option<Value> {
    if !asker.windowless {
        return Some(json!({}));
    }
    let mine = |one: &SignIn| one.kind == Kind::Passkey && one.site == site;
    if saved().await.iter().any(|one| mine(one) && Asked::names(&asked.request.exclude, one)) {
        return Some(json!({ "exists": true }));
    }
    let account = asked.request.account.clone().unwrap_or_default();
    let no = Some(json!({ "refused": true }));
    if !off_thread(|| Ok(sign_ins::can_keep())).await.unwrap_or_default() {
        note(&cdp.console, "warning", "NB Code can't keep a passkey here: this computer can't ask for a fingerprint.").await;
        return no;
    }
    if asked.request.conditional || !may_ask(cdp, asker, asked).await || !asker.may_save_passkey(site, &account, &asked.url).await {
        return no;
    }
    let key = match virtual_authenticator(cdp).await {
        Ok(key) => key,
        Err(_) => {
            note(&cdp.console, "warning", "The browser couldn't start a passkey for this page.").await;
            return no;
        }
    };
    let made = async {
        let made = make_key(key, asked).await?;
        let part = |name: &str| made[name].as_str().map(String::from);
        let secret = Secret::Passkey { private_key: part("privateKey").context("it has no key")?, user_handle: part("userHandle") };
        let (site, id) = (site.to_string(), part("credentialId"));
        off_thread(move || sign_ins::save(&site, &account, &secret, id)).await
    };
    let (level, outcome) = match made.await {
        Ok(_) => ("info", format!("NB Code saved a passkey for {site}.")),
        Err(e) => {
            ("error", format!("The passkey for {site} was not saved: {e:#}. Remove it in the settings of the site and make a new one."))
        }
    };
    note(&cdp.console, level, &outcome).await;
    None
}

/// Takes the virtual key away even if the page leaves in the middle of registration.
struct InUse<'a>(&'a CdpClient);

impl Drop for InUse<'_> {
    fn drop(&mut self) {
        self.0.tell(None, "WebAuthn.disable", json!({}));
    }
}

/// Both browsers use the same page session. Refuse before telling the page it can proceed if setup fails.
async fn virtual_authenticator(cdp: &CdpClient) -> Result<(InUse<'_>, String)> {
    cdp.call("WebAuthn.enable", json!({ "enableUI": false })).await?;
    let in_use = InUse(cdp);
    let options = json!({
        "protocol": "ctap2", "ctap2Version": "ctap2_1", "transport": "internal",
        "hasResidentKey": true, "hasUserVerification": true, "isUserVerified": true, "automaticPresenceSimulation": true,
    });
    let added = cdp.call("WebAuthn.addVirtualAuthenticator", json!({ "options": options })).await?;
    let id = added["authenticatorId"].as_str().filter(|id| !id.is_empty()).context("no virtual authenticator")?;
    Ok((in_use, id.to_owned()))
}

async fn make_key((in_use, authenticator): (InUse<'_>, String), asked: &Asked) -> Result<Value> {
    let cdp = in_use.0;
    let mut events = cdp.events();
    asked.reply(cdp, json!({ "ready": true })).await;
    let mut made = None;
    let done = async {
        while let Some(event) = events.recv().await {
            let params = &event["params"];
            if event["method"] == "WebAuthn.credentialAdded" && made.is_none() {
                // Its owner said yes to one, so it does nothing more after that.
                made = Some(params["credential"].clone());
                cdp.tell(None, "WebAuthn.setAutomaticPresenceSimulation", json!({ "authenticatorId": authenticator, "enabled": false }));
            } else if let Some(done) = request_in(params).filter(|told| told.kind == "done" && told.id == asked.request.id) {
                return if done.ok == Some(true) { Ok(()) } else { bail!("the page did not take it") };
            }
        }
        bail!("the page closed")
    };
    tokio::time::timeout(MADE_WITHIN, done).await.context("the page did not answer")??;
    made.context("the browser did not return the credential")
}

/// What a security key answers the site: the one signature that its owner said yes to. The page never gets near the
/// key, so there is no second one.
fn assertion(one: &SignIn, private_key: &str, user_handle: Option<&str>, asked: &Asked) -> Result<Value> {
    let text = |bytes: &[u8]| URL_SAFE_NO_PAD.encode(bytes);
    let challenge = asked.request.wanted["challenge"].as_str().context("the page asks for nothing to be signed")?;
    let inside = match &asked.inside {
        Some(top) => format!(r#""crossOrigin":true,"topOrigin":{}"#, json!(top)),
        None => r#""crossOrigin":false"#.into(),
    };
    let client = format!(r#"{{"type":"webauthn.get","challenge":{},"origin":{},{inside}}}"#, json!(challenge), json!(asked.url));
    let mut data = Sha256::digest(&one.site).to_vec();
    data.push(OWNER_WAS_THERE | OWNER_WAS_VERIFIED);
    // Sites may refuse a key that doesn't count up. The time always does.
    data.extend((Utc::now().timestamp() as u32).to_be_bytes());
    let signature = sign(&STANDARD.decode(private_key)?, &[data.as_slice(), &Sha256::digest(&client)].concat());
    let id = text(&STANDARD.decode(one.credential_id.as_deref().context("it has no name")?)?);
    Ok(json!({
        "id": id,
        "rawId": id,
        "type": "public-key",
        "authenticatorAttachment": "platform",
        "clientExtensionResults": {},
        "response": {
            "clientDataJSON": text(client.as_bytes()),
            "authenticatorData": text(&data),
            "signature": text(&signature.context("its key is damaged")?),
            "userHandle": user_handle.map(|handle| anyhow::Ok(text(&STANDARD.decode(handle)?))).transpose()?,
        },
    }))
}

/// The browser makes a key of the first of these kinds that the site names.
fn sign(key: &[u8], message: &[u8]) -> Option<Vec<u8>> {
    let random = SystemRandom::new();
    if let Ok(key) = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, key, &random) {
        return Some(key.sign(&random, message).ok()?.as_ref().into());
    }
    if let Ok(key) = Ed25519KeyPair::from_pkcs8_maybe_unchecked(key) {
        return Some(key.sign(message).as_ref().into());
    }
    let key = RsaKeyPair::from_pkcs8(key).ok()?;
    let mut signature = vec![0; key.public().modulus_len()];
    key.sign(&RSA_PKCS1_SHA256, &random, message, &mut signature).ok()?;
    Some(signature)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{ECDSA_P256_SHA256_ASN1, KeyPair, UnparsedPublicKey};

    #[tokio::test]
    async fn nb_browser_registers_one_key_and_stays_on_the_page_even_if_setup_fails() {
        use crate::browser_engine::Engine;
        use crate::browser_pipe::test_chrome;
        for fails in [None, Some("WebAuthn.enable"), Some("WebAuthn.addVirtualAuthenticator")] {
            let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
            let log = seen.clone();
            let mut engine = test_chrome(move |call| {
                let method = call["method"].as_str().unwrap();
                if method.starts_with("WebAuthn.") {
                    log.lock().unwrap().push(method.to_owned());
                }
                if Some(method) == fails {
                    return json!({"error":{"code":-32601,"message":"unsupported"}});
                }
                match method {
                    "WebAuthn.addVirtualAuthenticator" => json!({"result":{"authenticatorId":"one"}}),
                    "Runtime.evaluate" => json!({"result":{}, "says":[
                        {"sessionId":call["sessionId"],"method":"WebAuthn.credentialAdded","params":{"authenticatorId":"one","credential":{"credentialId":"new"}}},
                        {"sessionId":call["sessionId"],"method":"Runtime.bindingCalled","params":{"name":BINDING,"payload":json!({"kind":"done","id":"a","ok":true}).to_string()}}
                    ]}),
                    _ => json!({"result":{}}),
                }
            });
            Arc::get_mut(&mut engine).unwrap().engine = Engine::NbBrowser;
            let cdp = CdpClient::open(&engine.page("page")).await.unwrap();
            let key = virtual_authenticator(&cdp).await;
            if fails.is_some() {
                assert!(key.is_err());
                drop(key);
            } else {
                let asked = Asked {
                    context: json!(1),
                    place: json!("here"),
                    url: "https://shop.example".into(),
                    inside: None,
                    request: serde_json::from_value(json!({"kind":"create","id":"a"})).unwrap(),
                };
                assert_eq!(make_key(key.unwrap(), &asked).await.unwrap()["credentialId"], "new");
            }
            cdp.call("Browser.getVersion", json!({})).await.unwrap();
            assert!(engine.lacks.get().is_none());
            let calls = seen.lock().unwrap();
            assert_eq!(calls.iter().filter(|name| *name == "WebAuthn.enable").count(), 1);
            assert_eq!(calls.iter().any(|name| name == "WebAuthn.setAutomaticPresenceSimulation"), fails.is_none());
            assert_eq!(calls.last().unwrap() == "WebAuthn.disable", fails != Some("WebAuthn.enable"));
        }
    }

    #[test]
    fn a_page_gets_passkeys_of_its_own_site_only() {
        let site = |origin: &str, asked: Option<&str>| passkey_site(origin, asked);
        assert_eq!(site("https://login.shop.com", Some("shop.com")).as_deref(), Some("shop.com"));
        assert_eq!(site("https://login.shop.com", None).as_deref(), Some("login.shop.com"));
        assert_eq!(site("http://localhost:4000", Some("localhost")).as_deref(), Some("localhost"));
        for (origin, asked) in [
            ("https://shop.com", "bank.com"),
            ("https://shop.com", "login.shop.com"),
            ("https://evilshop.com", "shop.com"),
            ("https://you.github.io", "github.io"),
            ("https://shop.com", "com"),
            ("http://shop.com", "shop.com"),
            ("null", "shop.com"),
        ] {
            assert_eq!(site(origin, Some(asked)), None, "{asked} on {origin}");
        }
    }

    #[test]
    fn an_answer_is_signed_for_this_page_and_this_request() {
        let (algorithm, random) = (&ECDSA_P256_SHA256_ASN1_SIGNING, SystemRandom::new());
        let key = EcdsaKeyPair::generate_pkcs8(algorithm, &random).unwrap();
        let public = EcdsaKeyPair::from_pkcs8(algorithm, key.as_ref(), &random).unwrap().public_key().as_ref().to_vec();
        let one = SignIn {
            id: "sgn".into(),
            kind: Kind::Passkey,
            site: "shop.com".into(),
            account: "ada".into(),
            has_code: false,
            hands_free: false,
            untested: false,
            credential_id: Some(STANDARD.encode([251, 255])),
            created_at: Utc::now(),
            last_used_at: None,
        };
        // Nothing may wait forever because a site cut a name in the middle of a letter.
        let payload = r#"{"id":"1","kind":"get","wanted":{"challenge":"-_8"},"name":"A\ud83d"}"#;
        let request = request_in(&json!({ "name": BINDING, "payload": payload }));
        let mut asked =
            Asked { context: Value::Null, place: Value::Null, url: "https://pay.shop.com".into(), inside: None, request: request.unwrap() };
        let mut answer = |inside: Option<&str>| {
            asked.inside = inside.map(String::from);
            let made = assertion(&one, &STANDARD.encode(&key), Some("Bwc="), &asked).unwrap();
            let part = |name: &str| URL_SAFE_NO_PAD.decode(made["response"][name].as_str().unwrap()).unwrap();
            let (client, data) = (part("clientDataJSON"), part("authenticatorData"));
            let signed = [data.as_slice(), &Sha256::digest(&client)].concat();
            let public = UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, &public);
            assert!(public.verify(&signed, &part("signature")).is_ok());
            assert_eq!((made["id"].as_str(), part("userHandle")), (Some("-_8"), vec![7, 7]));
            assert!(data[..32] == *Sha256::digest("shop.com") && data[32] == 5 && data.len() == 37);
            String::from_utf8(client).unwrap()
        };
        // The order counts: a site may compare the start of the text.
        let start = r#"{"type":"webauthn.get","challenge":"-_8","origin":"https://pay.shop.com","crossOrigin":"#;
        assert_eq!(answer(None), format!("{start}false}}"));
        assert_eq!(answer(Some("https://shop.com")), format!(r#"{start}true,"topOrigin":"https://shop.com"}}"#));
    }
}
