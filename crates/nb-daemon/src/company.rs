//! What a company asks of the NB Code of its people: that they sign in with their company account, and that a record is
//! kept of what is done here.
//!
//! The IT team sets it with one file that only an administrator of the computer can change, the same on every computer.
//! Without that file, whoever uses this computer can set it in Settings, for a small team or to try it.
//!
//! While someone has to sign in, the API answers nothing but the questions of the sign-in itself, and no agent starts
//! working. A file that can't be read closes NB Code too, because it may have asked for a sign-in.
//!
//! This holds for people who may not change their computer. An administrator of it can always go around it.

use crate::access::{ByAgent, Caller};
use crate::activity::{self, Entry};
use crate::api::fail;
use crate::company_sign_in::{self as service, Begun, Person, Refusal, Service};
use crate::orchestrator::AppState;
use anyhow::{Context, Result, ensure};
use axum::extract::{Extension, Query};
use axum::http::{Method, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use chrono::{DateTime, TimeDelta, Utc};
use nb_core::keychain;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use tokio::sync::watch;

const KEYCHAIN: (&str, &str) = ("dev.nbcode.company", "company");
pub const CALLBACK: &str = "/api/company/callback";
/// The file is read again this often, so that a change by the IT team needs no restart.
const FILE_KEPT: Duration = Duration::from_secs(5);
/// How often the service is asked whether someone is still allowed in.
const ASK_AGAIN: Duration = Duration::from_secs(900);
/// Someone who began to sign in and went away.
const SIGN_IN_LIFE: Duration = Duration::from_secs(900);
const LONGEST_KEPT: u32 = 3650;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Company {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sign_in: Option<Service>,
    pub activity: Activity,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Activity {
    /// Not said, it is on wherever someone has to sign in or the IT team set this up.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on: Option<bool>,
    pub keep_days: u32,
    /// The company's own log system.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub send_to: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub send_token: Option<String>,
}

impl Default for Activity {
    fn default() -> Self {
        Self { on: None, keep_days: 365, send_to: None, send_token: None }
    }
}

impl Activity {
    fn checked(mut self) -> Result<Self> {
        ensure!((1..=LONGEST_KEPT).contains(&self.keep_days), "Entries can be kept between 1 day and 10 years.");
        self.send_to = self.send_to.map(|to| to.trim().to_string()).filter(|to| !to.is_empty());
        self.send_token = self.send_token.map(|token| token.trim().to_string()).filter(|token| !token.is_empty());
        if let Some(to) = &self.send_to {
            let url = reqwest::Url::parse(to).ok().filter(|url| url.has_host()).context("The log system needs a full web address.")?;
            let here = matches!(url.host_str(), Some("127.0.0.1" | "localhost"));
            ensure!(
                url.scheme() == "https" || (url.scheme() == "http" && here),
                "The address of the log system has to begin with https://."
            );
        }
        Ok(self)
    }
}

impl Company {
    fn checked(mut self) -> Result<Self> {
        self.name = self.name.trim().chars().take(80).collect();
        self.sign_in = self.sign_in.map(Service::checked).transpose()?;
        self.activity = self.activity.checked()?;
        Ok(self)
    }
}

/// What applies here now.
#[derive(Debug, Clone, Default)]
struct Rules {
    company: Company,
    /// Set by the IT team, so nobody can change it here.
    managed: bool,
    /// Why it can't be read.
    problem: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Session {
    /// The settings it was made under. With others, the person signs in again.
    service: Service,
    person: Person,
    refresh: Option<String>,
    since: DateTime<Utc>,
    checked: DateTime<Utc>,
}

impl Session {
    fn ends(&self) -> DateTime<Utc> {
        self.since + TimeDelta::hours(self.service.hours.into())
    }
}

/// What the keychain has.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Kept {
    session: Option<Session>,
    client_secret: Option<String>,
    send_token: Option<String>,
}

#[derive(Default)]
struct Now {
    rules: Option<(Instant, Arc<Rules>)>,
    kept: Kept,
    begun: Vec<(Instant, Begun, Option<Company>)>,
    /// What went wrong at the last sign-in, for the window that waits for it.
    failed: Option<String>,
}

static NOW: LazyLock<Mutex<Now>> = LazyLock::new(Mutex::default);
/// Signalled when nobody is signed in any more, for whatever reason.
static ENDED: LazyLock<watch::Sender<()>> = LazyLock::new(|| watch::Sender::new(()));
/// Signalled when agents have to stop: the person signed out, or may not work here any more.
static CUT_OFF: LazyLock<watch::Sender<()>> = LazyLock::new(|| watch::Sender::new(()));

fn now() -> MutexGuard<'static, Now> {
    NOW.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Where the IT team puts the file.
#[cfg(unix)]
pub fn managed_file() -> PathBuf {
    if cfg!(target_os = "macos") { "/Library/Application Support/NB Code/company.json" } else { "/etc/nb-code/company.json" }.into()
}

#[cfg(windows)]
pub fn managed_file() -> PathBuf {
    crate::private_folder::for_every_user().join("NB Code").join("company.json")
}

const ADMINISTRATOR: &str = if cfg!(windows) { "an administrator" } else { "root" };

fn own_file() -> PathBuf {
    nb_core::nb_home_dir().join("company.json")
}

/// Only an administrator may be able to change it, or it would bind nobody.
#[cfg(windows)]
fn belongs_to_administrator(file: &Path) -> bool {
    crate::private_folder::only_administrators_change(file)
}

#[cfg(unix)]
fn belongs_to_administrator(file: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(file).is_ok_and(|about| about.uid() == 0 && about.mode() & 0o022 == 0)
}

fn read_rules() -> Rules {
    // A second place for the file, to try it out. The real one always counts more.
    let tried = std::env::var_os("NB_COMPANY_FILE").map(PathBuf::from);
    let system = managed_file();
    let (file, managed) = if system.exists() {
        if !belongs_to_administrator(&system) {
            let problem = format!("{} has to belong to {ADMINISTRATOR}, and nobody else may change it.", system.display());
            return Rules { managed: true, problem: Some(problem), ..Default::default() };
        }
        (system, true)
    } else if let Some(tried) = tried {
        (tried, true)
    } else {
        (own_file(), false)
    };
    let read = match std::fs::read(&file) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !managed => return Rules::default(),
        read => read,
    };
    let company = read.map_err(anyhow::Error::from).and_then(|raw| Ok(serde_json::from_slice::<Company>(&raw)?)).and_then(Company::checked);
    match company {
        Ok(company) => Rules { company, managed, problem: None },
        Err(e) => Rules { managed, problem: Some(format!("{} can't be used: {e:#}", file.display())), ..Default::default() },
    }
}

/// With what the keychain has. The lock is held while a small file is read, at most every few seconds.
fn rules_in(now: &mut Now) -> Arc<Rules> {
    if let Some((at, rules)) = &now.rules
        && at.elapsed() < FILE_KEPT
    {
        return rules.clone();
    }
    let mut rules = read_rules();
    if !rules.managed {
        if let Some(sign_in) = &mut rules.company.sign_in {
            sign_in.client_secret = now.kept.client_secret.clone();
        }
        rules.company.activity.send_token = now.kept.send_token.clone();
    }
    let rules = Arc::new(rules);
    now.rules = Some((Instant::now(), rules.clone()));
    rules
}

fn rules() -> Arc<Rules> {
    rules_in(&mut now())
}

/// What is to be recorded, or nothing.
pub fn activity() -> Option<Activity> {
    let rules = rules();
    let activity = &rules.company.activity;
    let on = activity.on.unwrap_or(rules.managed || rules.company.sign_in.is_some());
    on.then(|| activity.clone())
}

/// Who is signed in, for the record.
pub fn email() -> Option<String> {
    now().kept.session.as_ref().map(|session| session.person.email.clone())
}

/// Someone who signed in under the settings that apply, and not too long ago.
fn valid<'a>(rules: &Rules, session: &'a Option<Session>, at: DateTime<Utc>) -> Option<&'a Session> {
    let wanted = rules.company.sign_in.as_ref()?;
    session.as_ref().filter(|session| session.service == *wanted && at < session.ends() && at >= session.since - TimeDelta::minutes(5))
}

fn why_closed(rules: &Rules, session: &Option<Session>, at: DateTime<Utc>) -> Option<String> {
    if let Some(problem) = &rules.problem {
        return Some(format!("NB Code is closed until your IT team repairs its settings. {problem}"));
    }
    if rules.company.sign_in.is_none() || valid(rules, session, at).is_some() {
        return None;
    }
    let account =
        if rules.company.name.is_empty() { "your company account".into() } else { format!("your {} account", rules.company.name) };
    Some(format!("Sign in with {account} to use NB Code."))
}

#[cfg(test)]
tokio::task_local! {
    /// Closes NB Code for one test, and not for those that run beside it.
    pub static CLOSED_HERE: ();
}

/// Why NB Code can't be used now.
pub fn closed() -> Option<String> {
    #[cfg(test)]
    if CLOSED_HERE.try_with(|()| ()).is_ok() {
        return Some("Sign in first.".into());
    }
    let mut now = now();
    let rules = rules_in(&mut now);
    why_closed(&rules, &now.kept.session, Utc::now())
}

/// What anybody may ask while NB Code is closed: its pages, which hold nothing of anyone's, whether it runs, and the sign-in.
fn is_open_to_all(method: &Method, path: &str) -> bool {
    !path.starts_with("/api/")
        || path == "/api/health"
        || (method == Method::GET && matches!(path, "/api/company" | CALLBACK))
        || (method == Method::POST && path == "/api/company/sign-in")
        // Without a key a browser can't even show the sign-in. `nb open` gets one for the browser it opens.
        || path.starts_with("/api/key/")
        || (method == Method::POST && path == "/api/devices/link")
}

/// The answer to a request while someone has to sign in first.
pub fn refusal(method: &Method, path: &str) -> Option<Response> {
    if is_open_to_all(method, path) {
        return None;
    }
    let error = closed()?;
    Some((StatusCode::FORBIDDEN, Json(json!({ "ok": false, "code": "company_sign_in", "error": error }))).into_response())
}

/// Resolves when nobody is signed in any more, for connections that stay open.
pub async fn signed_out() {
    let mut ended = ENDED.subscribe();
    while closed().is_none() {
        if ended.changed().await.is_err() {
            return;
        }
    }
}

/// Resolves when agents have to stop at once. One that works when a sign-in runs out may finish its turn.
pub async fn cut_off() {
    let _ = CUT_OFF.subscribe().changed().await;
}

fn write_kept(kept: &Kept) -> Result<()> {
    if kept.session.is_none() && kept.client_secret.is_none() && kept.send_token.is_none() {
        return keychain::delete(KEYCHAIN.0, None).map(|_| ());
    }
    keychain::write(KEYCHAIN.0, KEYCHAIN.1, &serde_json::to_string(kept)?)
}

/// Changes what the keychain has, there first. One at a time, so that the later change is what stays.
async fn keep(change: impl FnOnce(&mut Kept) + Send + 'static) -> Result<()> {
    static TURN: Mutex<()> = Mutex::new(());
    tokio::task::spawn_blocking(move || {
        let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
        let mut next = now().kept.clone();
        change(&mut next);
        write_kept(&next)?;
        let mut now = now();
        (now.kept, now.rules) = (next, None);
        Ok(())
    })
    .await?
}

/// Before the first request is answered.
pub async fn open() {
    let read = tokio::task::spawn_blocking(|| {
        // Most people have none of this, and the keychain is not to be asked for nothing.
        let wanted = managed_file().exists() || std::env::var_os("NB_COMPANY_FILE").is_some() || own_file().exists();
        if wanted { keychain::read(KEYCHAIN.0, Some(KEYCHAIN.1)) } else { Ok(None) }
    });
    match read.await.map_err(anyhow::Error::from).and_then(|read| read) {
        Ok(Some(raw)) => match serde_json::from_str(&raw) {
            Ok(kept) => {
                let mut now = now();
                (now.kept, now.rules) = (kept, None);
            }
            Err(e) => tracing::error!("the saved company sign-in can't be read, so it has to be done again: {e}"),
        },
        Ok(None) => {}
        Err(e) => tracing::error!("the keychain could not be asked for the company sign-in: {e:#}"),
    }
    tokio::spawn(watch_over());
}

/// Ends a sign-in, also when the keychain can't be changed. `at_once` stops the agents too.
async fn end(session: &Session, at_once: bool, what: &str, why: &str) {
    {
        let mut now = now();
        // Someone may have signed in again meanwhile.
        if now.kept.session.as_ref().is_none_or(|open| open.since != session.since) {
            return;
        }
        now.kept.session = None;
    }
    activity::note(Entry {
        kind: "sign_in",
        what: what.into(),
        detail: why.into(),
        ok: !at_once || why.is_empty(),
        ..Entry::of(&session.person.email)
    });
    if let Err(e) = keep(|kept| kept.session = None).await {
        tracing::error!("the company sign-in could not be taken out of the keychain: {e:#}");
    }
    if at_once {
        CUT_OFF.send_replace(());
    }
    ENDED.send_replace(());
}

pub fn every() -> Duration {
    let set = std::env::var("NB_COMPANY_CHECK_MS").ok().and_then(|ms| ms.parse().ok());
    set.map_or(ASK_AGAIN, Duration::from_millis)
}

async fn watch_over() {
    loop {
        tokio::time::sleep(every().min(Duration::from_secs(30))).await;
        let (rules, session) = {
            let mut now = now();
            (rules_in(&mut now), now.kept.session.clone())
        };
        let Some(session) = session else {
            // The settings can have changed to ask for a sign-in.
            ENDED.send_replace(());
            continue;
        };
        if rules.company.sign_in.is_none() && rules.problem.is_none() {
            continue;
        }
        if valid(&rules, &Some(session.clone()), Utc::now()).is_none() {
            end(&session, false, "Sign-in ran out", "").await;
            continue;
        }
        let Some(refresh) = &session.refresh else { continue };
        if Utc::now() - session.checked < TimeDelta::from_std(every()).unwrap_or(TimeDelta::zero()) {
            continue;
        }
        match service::still_allowed(&session.service, &session.person, refresh).await {
            Ok(proof) => {
                let since = session.since;
                let kept = keep(move |kept| {
                    if let Some(open) = kept.session.as_mut().filter(|open| open.since == since) {
                        open.checked = Utc::now();
                        open.refresh = proof.refresh.or(open.refresh.take());
                        open.person = proof.person.unwrap_or(open.person.clone());
                    }
                });
                if let Err(e) = kept.await {
                    tracing::error!("the company sign-in could not be saved: {e:#}");
                }
            }
            Err(Refusal::No(why)) => {
                tracing::warn!("the sign-in service took back access: {why:#}");
                end(&session, true, "Access was taken back", &format!("{why:#}")).await;
            }
            // Without a network the sign-in goes on until its time is over.
            Err(Refusal::Unknown(why)) => tracing::info!("the sign-in service could not be asked: {why:#}"),
        }
    }
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/company", get(about_api))
        .route("/api/company/sign-in", post(begin_api).merge(delete(turn_off_api)))
        .route(CALLBACK, get(callback_api))
        .route("/api/company/sign-out", post(sign_out_api))
        .route("/api/company/activity-settings", put(activity_settings_api))
        .route("/api/company/file", get(file_api))
}

/// Only what someone who isn't signed in may know too.
fn about() -> Value {
    let (rules, session, failed) = {
        let mut now = now();
        (rules_in(&mut now), now.kept.session.clone(), now.failed.clone())
    };
    let company = &rules.company;
    let open = valid(&rules, &session, Utc::now());
    let recorded = activity();
    json!({
        "name": company.name,
        "managed": rules.managed,
        "problem": rules.problem,
        "closed": why_closed(&rules, &session, Utc::now()),
        "failed": failed,
        "sign_in": company.sign_in.as_ref().map(|sign_in| json!({
            "issuer": sign_in.issuer, "client_id": sign_in.client_id, "has_secret": sign_in.client_secret.is_some(),
            "domains": sign_in.domains, "groups": sign_in.groups, "hours": sign_in.hours,
        })),
        "person": open.map(|session| json!({ "name": session.person.name, "email": session.person.email, "until": session.ends() })),
        "activity": {
            "on": recorded.is_some(), "keep_days": company.activity.keep_days, "send_to": company.activity.send_to,
            "has_token": company.activity.send_token.is_some(), "sending": activity::sending(),
        },
    })
}

async fn about_api() -> Json<Value> {
    Json(about())
}

const ONLY_A_PERSON: &str = "Only a person can change this, in their own window.";

fn may_change(ByAgent(by_agent): ByAgent) -> Result<(), Response> {
    if by_agent {
        return Err(fail(StatusCode::FORBIDDEN, ONLY_A_PERSON));
    }
    if rules().managed {
        return Err(fail(StatusCode::CONFLICT, "Your IT team sets this for you."));
    }
    Ok(())
}

#[derive(Deserialize)]
struct Begin {
    /// New settings. They count only once someone could sign in with them, so nobody locks themselves out.
    #[serde(default)]
    settings: Option<Settings>,
    /// The desktop window can't open a page itself.
    #[serde(default)]
    open: bool,
}

#[derive(Deserialize)]
struct Settings {
    #[serde(default)]
    name: String,
    sign_in: Service,
}

async fn begin_api(Extension(caller): Extension<Caller>, by: ByAgent, Json(req): Json<Begin>) -> Response {
    if caller != Caller::Local {
        return fail(StatusCode::FORBIDDEN, "Sign in on the computer that runs NB Code. Your other devices can use it then too.");
    }
    if by.0 {
        return fail(StatusCode::FORBIDDEN, ONLY_A_PERSON);
    }
    let rules = rules();
    let (wanted, new) = match req.settings {
        Some(settings) => {
            if let Err(refused) = may_change(by) {
                return refused;
            }
            // Otherwise signing in with a service of one's own would open what another one closed.
            if let Some(why) = closed() {
                return fail(StatusCode::FORBIDDEN, why);
            }
            let mut company = Company { name: settings.name, sign_in: Some(settings.sign_in), activity: rules.company.activity.clone() };
            if let (Some(new), Some(old)) = (&mut company.sign_in, &rules.company.sign_in)
                && new.client_secret.is_none()
                && new.issuer.trim().trim_end_matches('/') == old.issuer
                && new.client_id.trim() == old.client_id
            {
                new.client_secret = old.client_secret.clone();
            }
            match company.checked() {
                Ok(company) => (company.sign_in.clone(), Some(company)),
                Err(e) => return fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
            }
        }
        None => (rules.company.sign_in.clone(), None),
    };
    let Some(wanted) = wanted else { return fail(StatusCode::CONFLICT, "No company sign-in is set up here.") };
    // The services let desktop apps come back to this name with any port.
    let back = format!("http://localhost:{}{CALLBACK}", nb_providers::shell_policy::own_port());
    match service::begin(wanted, back).await {
        Ok((begun, page)) => {
            if req.open {
                let Some(url) = crate::opener::web_address(&page) else {
                    return fail(StatusCode::BAD_GATEWAY, "The page can't be opened.");
                };
                if let Err(e) = crate::opener::open_web(&url).await {
                    return fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}"));
                }
            }
            let mut now = now();
            now.failed = None;
            now.begun.retain(|(at, ..)| at.elapsed() < SIGN_IN_LIFE);
            if now.begun.len() >= 5 {
                now.begun.remove(0);
            }
            now.begun.push((Instant::now(), begun, new));
            Json(json!({ "page": page })).into_response()
        }
        Err(e) => fail(StatusCode::BAD_GATEWAY, format!("The sign-in service can't be used: {e:#}.")),
    }
}

#[derive(Deserialize)]
struct Back {
    #[serde(default)]
    state: String,
    code: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
}

/// Where the service sends the browser of the person.
async fn callback_api(Extension(caller): Extension<Caller>, Query(back): Query<Back>) -> Response {
    let begun = {
        let mut now = now();
        now.begun.retain(|(at, ..)| at.elapsed() < SIGN_IN_LIFE);
        // Each works once, whatever comes of it.
        let at = now.begun.iter().position(|(_, begun, _)| begun.state == back.state);
        at.map(|at| now.begun.remove(at))
    };
    let Some((_, begun, new)) = begun.filter(|_| caller == Caller::Local) else {
        return page(StatusCode::BAD_REQUEST, "This sign-in is no longer open", "Go back to NB Code and sign in again.");
    };
    let result = match (&back.code, &back.error) {
        (Some(code), None) => service::finish(&begun, code).await,
        (_, said) => {
            let why = back.error_description.as_ref().or(said.as_ref()).map_or("it gave no reason", |why| why);
            Err(Refusal::No(anyhow::anyhow!("{}", why.chars().take(300).collect::<String>())))
        }
    };
    let (person, refresh) = match result {
        Ok(found) => found,
        Err(Refusal::No(why) | Refusal::Unknown(why)) => {
            let why = format!("{why:#}");
            activity::note(Entry { kind: "sign_in", what: "Sign-in refused".into(), detail: why.clone(), ok: false, ..Entry::of("") });
            now().failed = Some(format!("Signing in didn't work: {why}"));
            return page(StatusCode::FORBIDDEN, "Signing in didn't work", &why);
        }
    };
    if let Err(e) = accept(begun.service, person.clone(), refresh, new).await {
        let why = format!("It could not be saved: {e:#}");
        now().failed = Some(why.clone());
        return page(StatusCode::INTERNAL_SERVER_ERROR, "Signing in didn't work", &why);
    }
    page(StatusCode::OK, &format!("Hello {}", person.name), "You're signed in. You can close this page and go back to NB Code.")
}

async fn accept(with: Service, person: Person, refresh: Option<String>, new: Option<Company>) -> Result<()> {
    let at = Utc::now();
    let session = Session { service: with, person: person.clone(), refresh, since: at, checked: at };
    let secret = new.as_ref().and_then(|company| company.sign_in.as_ref()?.client_secret.clone());
    let changes = new.is_some();
    keep(move |kept| {
        kept.session = Some(session);
        if changes {
            kept.client_secret = secret;
        }
    })
    .await?;
    if let Some(company) = new {
        save(company)?;
        activity::note(Entry { kind: "change", what: "Turned on company sign-in".into(), ..Entry::of(&person.email) });
    }
    now().failed = None;
    activity::note(Entry { kind: "sign_in", what: "Signed in".into(), ..Entry::of(&person.email) });
    // Whoever has a window open here asks again.
    ENDED.send_replace(());
    Ok(())
}

/// Saves the settings of this computer. What is secret in them is only in the keychain.
fn save(mut company: Company) -> Result<()> {
    if let Some(sign_in) = &mut company.sign_in {
        sign_in.client_secret = None;
    }
    company.activity.send_token = None;
    nb_core::files::write(&own_file(), &company)?;
    now().rules = None;
    Ok(())
}

fn page(status: StatusCode, title: &str, text: &str) -> Response {
    let safe = |text: &str| text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;");
    let page = format!(
        "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <title>NB Code</title><style>:root{{color-scheme:light dark}}body{{font:16px/1.5 system-ui;display:grid;place-items:center;\
         min-height:90vh;margin:0;padding:24px}}main{{max-width:400px}}h1{{font-size:20px}}</style>\
         <main><h1>{}</h1><p>{}</p></main></html>",
        safe(title),
        safe(text)
    );
    (status, [("referrer-policy", "no-referrer"), ("cache-control", "no-store")], Html(page)).into_response()
}

async fn sign_out_api(ByAgent(by_agent): ByAgent) -> Response {
    if by_agent {
        return fail(StatusCode::FORBIDDEN, ONLY_A_PERSON);
    }
    let session = now().kept.session.clone();
    if let Some(session) = session {
        end(&session, true, "Signed out", "").await;
    }
    Json(about()).into_response()
}

async fn turn_off_api(by: ByAgent) -> Response {
    if let Err(refused) = may_change(by) {
        return refused;
    }
    activity::note(Entry { kind: "change", what: "Turned off company sign-in".into(), ..Entry::of(&email().unwrap_or_default()) });
    let mut company = rules().company.clone();
    // The record goes on until someone turns that off too.
    company.activity.on = Some(activity().is_some());
    company.sign_in = None;
    if let Err(e) = save(company) {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}"));
    }
    if let Err(e) = keep(|kept| (kept.session, kept.client_secret) = (None, None)).await {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}"));
    }
    Json(about()).into_response()
}

#[derive(Deserialize)]
struct ActivitySettings {
    on: bool,
    keep_days: u32,
    #[serde(default)]
    send_to: Option<String>,
    /// Without one, the saved one stays for as long as the address does.
    #[serde(default)]
    send_token: Option<String>,
}

async fn activity_settings_api(by: ByAgent, Json(req): Json<ActivitySettings>) -> Response {
    if let Err(refused) = may_change(by) {
        return refused;
    }
    let mut company = rules().company.clone();
    let before = company.activity.clone();
    let wanted = Activity { on: Some(req.on), keep_days: req.keep_days, send_to: req.send_to, send_token: req.send_token };
    let mut next = match wanted.checked() {
        Ok(next) => next,
        Err(e) => return fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
    };
    // A token never goes to an address it wasn't entered for.
    if next.send_token.is_none() && next.send_to.is_some() && next.send_to == before.send_to {
        next.send_token = before.send_token;
    }
    let who = email().unwrap_or_default();
    let turned_off = activity().is_some() && !req.on;
    if turned_off {
        activity::note(Entry { kind: "change", what: "Turned off the activity log".into(), ..Entry::of(&who) });
    }
    let token = next.send_token.clone();
    company.activity = next;
    // Most people have no token, and then the keychain is not to be asked for nothing.
    let other_token = token != now().kept.send_token;
    if other_token && let Err(e) = keep(move |kept| kept.send_token = token).await {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}"));
    }
    if let Err(e) = save(company) {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}"));
    }
    if !turned_off {
        activity::note(Entry { kind: "change", what: "Changed the activity log".into(), ..Entry::of(&who) });
    }
    Json(about()).into_response()
}

/// The same settings as the file that an IT team puts on every computer. What is secret is left out.
async fn file_api() -> Json<Value> {
    let mut company = rules().company.clone();
    company.activity.on = Some(true);
    let secret =
        company.activity.send_token.take().is_some() || company.sign_in.as_mut().is_some_and(|one| one.client_secret.take().is_some());
    Json(json!({ "path": managed_file(), "file": company, "leaves_out_secrets": secret }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(hours: u32) -> Rules {
        let sign_in = Service { issuer: "https://id.acme.internal".into(), client_id: "nb".into(), hours, ..Default::default() };
        Rules { company: Company { sign_in: Some(sign_in), ..Default::default() }, ..Default::default() }
    }

    #[test]
    fn it_is_open_only_while_someone_is_signed_in_under_these_settings() {
        let at = Utc::now();
        let ours = rules(12);
        let person = Person { id: "u".into(), email: "sam@acme.internal".into(), name: "Sam".into() };
        let session = Some(Session { service: ours.company.sign_in.clone().unwrap(), person, refresh: None, since: at, checked: at });
        assert!(why_closed(&Rules::default(), &None, at).is_none(), "nobody asked for a sign-in");
        assert!(why_closed(&ours, &None, at).is_some());
        assert!(why_closed(&ours, &session, at).is_none());
        assert!(why_closed(&ours, &session, at + TimeDelta::hours(13)).is_some());
        assert!(why_closed(&ours, &session, at - TimeDelta::hours(1)).is_some(), "a clock that was turned back");
        assert!(why_closed(&rules(8), &session, at).is_some(), "the settings changed");
        let broken = Rules { problem: Some("x".into()), ..Default::default() };
        assert!(why_closed(&broken, &session, at).is_some());
    }

    #[test]
    fn a_closed_nb_code_answers_only_the_sign_in() {
        let open = |method: Method, path: &str| is_open_to_all(&method, path);
        assert!(open(Method::GET, "/") && open(Method::GET, "/api/health") && open(Method::GET, "/api/company"));
        assert!(open(Method::POST, "/api/company/sign-in") && open(Method::GET, CALLBACK));
        assert!(open(Method::POST, "/api/key/ask") && open(Method::POST, "/api/key/redeem") && open(Method::POST, "/api/devices/link"));
        for (method, path) in [
            (Method::DELETE, "/api/company/sign-in"),
            (Method::PUT, "/api/company/activity-settings"),
            (Method::GET, "/api/company/activity"),
            (Method::GET, "/api/workspace/tree"),
            (Method::GET, "/api/devices"),
            (Method::POST, "/api/devices/dev_1/allow"),
            (Method::GET, "/api/events/ws"),
            (Method::POST, "/api/threads/t/send"),
        ] {
            assert!(!open(method, path), "{path}");
        }
    }

    #[test]
    fn a_misspelled_setting_is_an_error_and_not_an_open_door() {
        let read = |raw: &str| serde_json::from_str::<Company>(raw).map_err(anyhow::Error::from).and_then(Company::checked);
        assert!(read(r#"{ "signin": {} }"#).is_err());
        assert!(read(r#"{ "sign_in": { "issuer": "http://id.acme.internal", "client_id": "nb" } }"#).is_err());
        assert!(
            read(r#"{ "sign_in": { "issuer": "https://id.acme.internal", "client_id": "nb", "domain": ["acme.internal"] } }"#).is_err()
        );
        assert!(read(r#"{ "activity": { "send_to": "http://logs.acme.internal" } }"#).is_err());
        let fine = read(r#"{ "name": "Acme", "sign_in": { "issuer": "https://id.acme.internal/", "client_id": "nb" } }"#).unwrap();
        assert_eq!((fine.sign_in.unwrap().hours, fine.activity.keep_days), (12, 365));
    }
}
