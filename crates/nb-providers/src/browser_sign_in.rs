//! Signs in to websites with what NB Code saved: finds out what a page asks for, waits for the owner's fingerprint
//! and fills one step after the other. A password goes straight into the page and is never part of a prompt, a
//! timeline, a log or an answer.

use crate::browser::{
    Actor, BrowserController, BrowserElement, BrowserObservation, BrowserOpenOptions, CdpClient, ManagedBrowserSession, NO_BROWSER,
    browser_prefers_headed, capture_observation, connection_to, delete_left_folder, discover_real_chrome_binary, dispatch_click,
    dispatch_key, extract_domain, first_page, follow_tabs, locate_element, open_pages, owner_url, start_over, wait_until_loaded,
};
use crate::browser_asks::{Answer, Asker, SignInAsk, Wants};
use crate::browser_by_hand::{asks_openly, hides_typing, is_filled_in, not_by_hand};
use crate::browser_desk::Agent;
use crate::browser_passkeys::take_offer;
use crate::browser_typed::{check_digit, remember, type_text};
use anyhow::{Context, Result, bail};
use chrono::{DateTime, Utc};
use nb_core::Capability;
use nb_core::sign_ins::{self, Kind, NotOpened, Secret, SignIn, off_thread};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::time::Instant;

/// User name, password, code, what a site puts between them, and two looks at what comes after.
const MOST_STEPS: usize = 8;
/// How long a site may take to show its next step.
const NEXT_STEP: Duration = Duration::from_secs(12);
/// How long an agent waits for someone to sign in by hand.
const BY_HAND: Duration = Duration::from_secs(600);
/// Between two looks at a page.
const LOOKS_AGAIN: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateKind {
    /// It wants a user name, a password or both.
    LoginForm,
    SignupForm,
    /// The code of an authenticator app, a message or an email.
    Code,
    HumanVerification,
    Passkey,
    /// Something else that only the owner can do.
    OtherStep,
}

/// What stands between an agent and the rest of a site.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthGate {
    pub kind: GateKind,
    pub domain: String,
    pub reason: String,
    pub username_index: Option<usize>,
    pub password_index: Option<usize>,
    pub code_index: Option<usize>,
    pub submit_index: Option<usize>,
    /// What NB Code can sign in with here.
    pub sign_ins: Vec<SignIn>,
}

/// A page that waits for its owner.
#[derive(Debug, Clone, Serialize)]
pub struct SignInCheckpoint {
    pub session_id: String,
    pub profile_id: String,
    pub lane_id: Option<String>,
    pub requested_by: String,
    pub url: String,
    pub title: String,
    pub gate: AuthGate,
    /// What the owner has to say yes to right now.
    pub ask: Option<SignInAsk>,
    pub detected_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct BrowserSignInReq {
    /// The page its owner is signing in to. Nothing is typed anywhere else.
    pub url: Option<String>,
    /// A saved sign-in. Without it, the one that fits best.
    pub sign_in_id: Option<String>,
    pub account: Option<String>,
    /// A password that is typed now instead.
    pub password: Option<String>,
    /// The code the page asks for, from a message or an app.
    pub code: Option<String>,
    #[serde(default)]
    pub save: bool,
    /// Owner-only: let agents use the newly saved sign-in on this exact site without asking each time.
    #[serde(default)]
    pub hands_free: bool,
    /// Its owner signed in on the page itself.
    #[serde(default)]
    pub done: bool,
}

/// What a sign-in types.
struct Login {
    /// The site it belongs to, and after that every other one of the same owner that may get it as well.
    sites: Vec<String>,
    account: String,
    password: Option<String>,
    code: Option<String>,
    code_key: Option<String>,
    passkey: Option<SignIn>,
}

/// What a step of a sign-in still needs, when it is not done.
enum Needs {
    /// The page takes this passkey, and its owner has to be asked first.
    Passkey(SignIn),
    /// The site went on to another one of the same owner, which its owner has to allow.
    Yes(String),
}

/// Whether the owner can type in a page now.
pub(crate) enum Ready {
    Yes,
    LoadedAgain,
    /// It should be loaded again, but what is filled in would be lost.
    Asks,
}

/// Where to use an own passkey. Any page of the site will do, and this one runs none of its scripts.
fn asks_at(ask: &SignInAsk) -> String {
    format!("{}/robots.txt", ask.url)
}

/// What a page shows, to notice when it goes on.
#[derive(PartialEq)]
struct Step(Option<GateKind>, bool, bool, bool, String);

impl Step {
    fn of(page: &BrowserObservation) -> Self {
        let gate = page.auth_gate.as_ref();
        let has = |field: fn(&AuthGate) -> Option<usize>| gate.is_some_and(|gate| field(gate).is_some());
        let address = page.url.split(['?', '#']).next().unwrap_or_default().to_string();
        Self(gate.map(|gate| gate.kind), has(|g| g.username_index), has(|g| g.password_index), has(|g| g.code_index), address)
    }
}

/// Between two steps a page can show nothing for a moment, or something that is gone again at once.
#[derive(Default)]
struct Settled(Option<Step>);

impl Settled {
    /// Whether the page shows the same as at the last look.
    fn on(&mut self, now: Step) -> bool {
        let same = self.0.as_ref() == Some(&now);
        self.0 = Some(now);
        same
    }
}

impl BrowserController {
    /// Every page that waits for its owner. A page with an open question comes first, and is listed also while an
    /// action runs in it.
    pub async fn list_checkpoints(&self) -> Vec<SignInCheckpoint> {
        let mut out: Vec<SignInCheckpoint> = self.asks.list().into_iter().map(of_ask).collect();
        for session in self.open_sessions().await {
            let s = session.lock().await;
            let Some(page) = &s.last_obs else { continue };
            let Some(gate) = &page.auth_gate else { continue };
            let found = SignInCheckpoint {
                session_id: s.session_id.clone(),
                profile_id: s.profile_id.clone(),
                lane_id: s.lane_id.clone(),
                requested_by: s.label.clone(),
                url: page.url.clone(),
                title: page.title.clone(),
                gate: gate.clone(),
                ask: None,
                detected_at: page.captured_at,
            };
            match out.iter_mut().find(|known| known.session_id == s.session_id) {
                Some(known) => *known = SignInCheckpoint { ask: known.ask.take(), ..found },
                None => out.push(found),
            }
        }
        out
    }

    /// Whether a page whose agent works in this chat waits for its owner. It looks at no other page: one in which an
    /// action runs answers only after it.
    pub async fn waits_in_chat(&self, chat: &str) -> bool {
        let is_its = |session: &str| self.desk(session).is_ok_and(|desk| desk.last_chat().as_deref() == Some(chat));
        if self.asks.list().iter().any(|ask| is_its(&ask.session_id)) {
            return true;
        }
        let sessions = self.sessions.lock().await.clone();
        for (_, session) in sessions.into_iter().filter(|(id, _)| is_its(id)) {
            if session.lock().await.last_obs.as_ref().is_some_and(|page| page.auth_gate.is_some()) {
                return true;
            }
        }
        false
    }

    /// The owner's answer to what a page waits for. For their own passkey, a Chrome window opens in which they use
    /// it, and closes again.
    pub async fn answer(self: &Arc<Self>, ask_id: &str, yes: bool) -> Result<()> {
        self.answer_with(ask_id, yes, false).await
    }

    /// Same as `answer`, with `always` marking the saved sign-in hands-free for its exact site when `yes` is true.
    pub async fn answer_with(self: &Arc<Self>, ask_id: &str, yes: bool, always: bool) -> Result<()> {
        let ask = self.asks.list().into_iter().find(|ask| ask.id == ask_id).context("The page no longer asks for this")?;
        let browser = self.clone();
        // It goes on, and closes the window in the end, also when whoever clicked no longer waits for that.
        let answered = tokio::spawn(async move {
            if yes
                && always
                && ask.wants == Wants::SignIn
                && ask.saved_for.is_none()
                && let Some(sign_in_id) = ask.sign_in_id.as_deref()
            {
                // The sign-in itself goes on, and asks again next time.
                if let Err(e) = sign_ins::set_hands_free(sign_in_id, true, true).await {
                    tracing::warn!("could not let agents use this sign-in without asking: {e}");
                }
            }
            let answer = match ask.wants {
                _ if !yes => Answer::No,
                Wants::OwnPasskey => Answer::Received(browser.ask_chrome_for_passkey(&ask).await?),
                _ => Answer::Yes,
            };
            anyhow::Ok(browser.asks.answer(&ask.id, answer))
        });
        if !answered.await?? {
            bail!("The page no longer asks for this");
        }
        Ok(())
    }

    async fn ask_chrome_for_passkey(&self, ask: &SignInAsk) -> Result<Value> {
        // The page that asks waits in a Chrome without a window, and would be gone if that made way for one with a window.
        if !self.has_window(&ask.profile_id).await {
            return self.ask_other_chrome(ask).await;
        }
        let options = BrowserOpenOptions {
            label: Some(format!("Passkey for {}", ask.site)),
            url: Some(asks_at(ask)),
            profile_id: Some(ask.profile_id.clone()),
            window: true,
            ..Default::default()
        };
        let window = self.open_session(options, &Actor::default()).await?.session_id;
        self.bring_window_forward(&ask.profile_id).await;
        let page = self.desk(&window)?.page.borrow().cdp.clone();
        let passkey = self.use_passkey_in(&page, ask).await;
        self.close_session(&window).await;
        passkey
    }

    /// Opens a window for just this passkey. The Mac's own, a phone and a security key work in any.
    async fn ask_other_chrome(&self, ask: &SignInAsk) -> Result<Value> {
        let bin = discover_real_chrome_binary().or_else(|| self.executable.clone()).context(NO_BROWSER)?;
        let folder = nb_core::nb_home_dir().join("browser-sessions").join(nb_core::new_id("passkey"));
        std::fs::create_dir_all(folder.join("Default"))?;
        // Passkeys that Chrome made itself are kept by the system, for the profile with these settings.
        if let Some(profile) = nb_core::browser_profile_dir_by_id(&ask.profile_id) {
            let _ = std::fs::copy(profile.join("Default/Preferences"), folder.join("Default/Preferences"));
        }
        let passkey = async {
            let (pipe, mut chrome) = crate::browser_engine::start(&bin, &folder, (1280, 800), browser_prefers_headed(&bin), &asks_at(ask))?;
            let page = CdpClient::open(&pipe.page(&first_page(&pipe, &mut chrome).await?)).await?;
            if let Some(pid) = chrome.id() {
                nb_core::fingerprint::bring_forward(pid);
            }
            let passkey = self.use_passkey_in(&page, ask).await;
            let _ = chrome.kill().await;
            passkey
        }
        .await;
        delete_left_folder(folder);
        passkey
    }

    async fn use_passkey_in(&self, page: &CdpClient, ask: &SignInAsk) -> Result<Value> {
        let run = async |script: String| -> Result<Value> {
            let done = page.call("Runtime.evaluate", json!({ "expression": script, "returnByValue": true, "userGesture": true })).await?;
            Ok(done["result"]["value"].clone())
        };
        // A window that has only just opened shows an empty page first, which is loaded and belongs to no site.
        let opens_until = Instant::now() + Duration::from_secs(15);
        let origin = loop {
            wait_until_loaded(page).await;
            let origin = run("location.origin".into()).await;
            let is_empty = origin.as_ref().map_or(true, |origin| origin == "null");
            if !is_empty || Instant::now() > opens_until {
                break origin?;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        if origin.as_str() != Some(&ask.url) {
            bail!("{} sent the window to another site. Sign in with Chrome instead", ask.site);
        }
        let options = &ask.passkey_options;
        run(format!(
            "navigator.credentials.get({{ publicKey: PublicKeyCredential.parseRequestOptionsFromJSON({options}) }})
               .then((passkey) => (globalThis.nbPasskeyMade = {{ passkey: passkey.toJSON() }}), () => (globalThis.nbPasskeyMade = {{}})), 0"
        ))
        .await?;
        let end = Instant::now() + Duration::from_secs(180);
        while Instant::now() < end {
            tokio::time::sleep(Duration::from_millis(250)).await;
            if !self.asks.list().iter().any(|open| open.id == ask.id) {
                bail!("The page no longer asks for this");
            }
            let made = run("globalThis.nbPasskeyMade".into()).await.context("The window was closed before a passkey was used")?;
            if made.is_object() {
                return made.get("passkey").cloned().context("No passkey was used");
            }
        }
        bail!("Nobody used a passkey in the window")
    }

    /// Signs in to the page a session shows, and says in its `result` whether that worked.
    pub async fn sign_in(&self, session_id: &str, req: BrowserSignInReq, actor: &Actor) -> Result<BrowserObservation> {
        if actor.may_not_sign_in {
            bail!(Capability::SignIn.refusal());
        }
        let _ = self.wake_if_remembered(session_id, actor).await?;
        let asker = self.desk(session_id)?.asker.clone();
        let (page, _signing_in) = {
            let mut s = self.take_turn(session_id, actor).await?;
            let signing_in = asker.begin();
            follow_tabs(&mut s).await;
            if req.done {
                return self.show_to_agent(s, actor.agent.is_some()).await;
            }
            (without_scripts(&mut s).await?, signing_in)
        };
        if page.auth_gate.is_none() {
            bail!("This page asks for no sign-in. Open the sign-in page of the site first, or go on if you are signed in already.");
        }
        // An agent goes on driving this browser, so the page may have changed since its owner agreed.
        let site = sign_ins::site_of(&page.url).context("This page has no encryption, so NB Code types no password into it.")?;
        if let Some(agreed) = &req.url
            && sign_ins::site_of(agreed).as_ref() != Some(&site)
        {
            bail!("The page has moved on to {site}, so nothing was typed.");
        }
        if actor.agent.is_none() {
            asker.owner_signs_in(&site);
        } else if asker.is_refused_to_agent(&site) {
            bail!("The person said no to this a moment ago, so they were not asked again. Go on without it and say so in your reply.");
        } else {
            asker.agent_asks();
        }

        let mut login = Login {
            sites: vec![site.clone()],
            account: String::new(),
            password: req.password,
            code: req.code,
            code_key: None,
            passkey: None,
        };
        let mut chosen = None;
        let saved = match login.password.is_some() || login.code.is_some() {
            true => {
                login.account = req.account.unwrap_or_default();
                None
            }
            false => {
                let at = site.clone();
                let fitting = off_thread(move || sign_ins::for_site(&at)).await?;
                let offered = passkey_button(&page.elements).is_some() || self.takes_passkey(session_id)?;
                let one = choose(
                    fitting,
                    &site,
                    offered,
                    page.auth_gate.as_ref().is_some_and(|g| g.kind == GateKind::LoginForm),
                    req.sign_in_id.as_deref(),
                    req.account.as_deref(),
                );
                let one = match one {
                    Some(one) => one,
                    None => match &actor.agent {
                        Some(agent) => return self.wait_for_owner(session_id, agent, &site, &page.url).await,
                        None => bail!("Nothing is saved for {site} yet."),
                    },
                };
                login.account = one.account.clone();
                if let Some(saved_for) = sign_ins::other_site(&one, &site) {
                    login.sites.insert(0, saved_for.into()); // the question names both
                }
                chosen = Some(asker.choose(&one.id, actor.agent.is_none()));
                if one.kind == Kind::Password {
                    let opened = asker.open(&one, &page.url).await;
                    let Secret::Password { password, code_key } = opened.map_err(explain)? else { bail!("This sign-in is damaged.") };
                    (login.password, login.code_key) = (Some(password), code_key);
                } else {
                    // Chrome gets its secret once the page asks for it.
                    login.passkey = Some(one.clone());
                }
                Some(one)
            }
        };

        let mut problem = self.go_through(session_id, &mut login).await.err();
        drop(chosen);
        // Its owner doesn't type it twice: it can be right although the site let nobody in just now. One that led to the question
        // for a code was right, and is saved below.
        if let (Some(why), None, Some(password), None, true) = (&problem, &saved, &login.password, &actor.agent, req.save)
            && (login.code.is_some() || !self.asks_for_code(session_id).await)
        {
            problem = Some(anyhow::anyhow!("{why}. {}", keep_untested(&site, &login, password).await));
        }
        let looked = async {
            let mut s = self.get_handle(session_id).await?.lock_owned().await;
            if problem.is_none() || actor.agent.is_some() {
                self.show_to_agent(s, actor.agent.is_some()).await
            } else {
                capture_observation(&mut s, true).await
            }
        };
        let mut page = match (looked.await, &problem) {
            (Ok(page), _) => page,
            // What became of the password is said although the page is gone.
            (Err(e), Some(problem)) => return Err(e.context(problem.to_string())),
            (Err(e), None) => return Err(e),
        };
        page.result = Some(match (&problem, &page.auth_gate) {
            (None, None) => json!({ "signed_in": true }),
            (None, Some(gate)) => json!({ "signed_in": false, "why": gate.reason }),
            (Some(problem), _) => json!({ "signed_in": false, "why": problem.to_string() }),
        });
        // A site that goes on to ask for a code has taken the password.
        let next = page.auth_gate.as_ref().map(|gate| gate.kind);
        if problem.is_none() || (next == Some(GateKind::Code) && login.code.is_none()) {
            match (saved, login.password) {
                (Some(one), _) => off_thread(move || sign_ins::mark_used(&one.id)).await?,
                // Only one that the site took replaces a good password.
                (None, Some(password)) if req.save && !login.account.is_empty() => {
                    let mut hands_free = actor.agent.is_none() && req.hands_free;
                    if hands_free && nb_core::fingerprint::is_available() {
                        let reason = sign_ins::hands_free_purpose(&site, &login.account);
                        hands_free = nb_core::fingerprint::confirm(reason).await.is_ok();
                    }
                    let (at, secret) = (site.clone(), Secret::Password { password, code_key: login.code_key });
                    let saved = off_thread(move || sign_ins::save_with_hands_free(&at, &login.account, &secret, None, hands_free)).await;
                    saved.context("You are signed in, but the password could not be saved")?;
                }
                _ => {}
            }
        }
        let owner_next = matches!(next, Some(GateKind::Code | GateKind::HumanVerification | GateKind::OtherStep));
        if let Some(agent) = actor.agent.as_ref().filter(|_| owner_next && !asker.refused_here()) {
            return self.wait_for_owner(session_id, agent, &site, &page.url).await;
        }
        Ok(page)
    }

    /// Before the owner uses a page themselves. It is loaded again first when they said no to a script of an agent in it, or
    /// when it hides what is typed and such a script could read along. Only if they agree when that would lose what is
    /// filled in.
    pub(crate) async fn prepare_for_owner(&self, session_id: &str, page: &CdpClient, agrees: bool) -> Result<Ready> {
        let is_closed = page.gate.is_closed();
        if !is_closed && !may_have_script(page, &self.desk(session_id)?.asker).await? {
            return Ok(Ready::Yes);
        }
        if !is_closed && !agrees && is_ready(page).await? {
            return Ok(Ready::Yes);
        }
        let mut s = self.get_handle(session_id).await?.lock_owned().await;
        // They can have gone on to another page meanwhile, which has none.
        if is_closed && !page.gate.is_closed() && !agrees && is_ready(page).await? {
            return Ok(Ready::Yes);
        }
        if !agrees && loses_entries(&s).await {
            return Ok(Ready::Asks);
        }
        let _answering = s.cdp.answering(false).await;
        start_over(&mut s).await?;
        Ok(Ready::LoadedAgain)
    }

    /// Whether the page takes a passkey while it shows its form.
    fn takes_passkey(&self, session_id: &str) -> Result<bool> {
        let page = self.desk(session_id)?.page.borrow().cdp.clone();
        let offers = page.offer.lock().expect("offer lock").is_some();
        Ok(offers)
    }

    /// Whether the page asks for a code now. One that is gone doesn't.
    async fn asks_for_code(&self, session_id: &str) -> bool {
        let Ok(session) = self.get_handle(session_id).await else { return false };
        let page = capture_observation(&mut *session.lock().await, false).await;
        page.is_ok_and(|page| page.auth_gate.is_some_and(|gate| gate.kind == GateKind::Code))
    }

    /// Fills one step after the other until the site asks for nothing more.
    async fn go_through(&self, session_id: &str, login: &mut Login) -> Result<()> {
        let mut steps = 0;
        let mut settled = Settled::default();
        while steps < MOST_STEPS {
            let (page, needs) = {
                let session = self.get_handle(session_id).await?;
                let mut s = session.lock().await;
                let page = without_scripts(&mut s).await?;
                let same = settled.on(Step::of(&page));
                steps += 1;
                if page.auth_gate.is_none() {
                    if same {
                        return Ok(());
                    }
                    drop(s);
                    tokio::time::sleep(LOOKS_AGAIN).await;
                    continue;
                }
                let needs = fill(&s, &page, login).await?;
                (page, needs)
            };
            // The page is free while its owner is asked, because that can take a while.
            let desk = self.desk(session_id)?;
            match needs {
                Some(Needs::Yes(site)) => {
                    if !desk.asker.may_go_on(&site, &login.account, &login.sites[0], &page.url).await {
                        return Err(explain(NotOpened::Refused));
                    }
                    login.sites.push(site);
                    continue;
                }
                Some(Needs::Passkey(one)) => {
                    let cdp = desk.page.borrow().cdp.clone();
                    take_offer(&cdp, &desk.asker, &one).await.map_err(explain)?;
                }
                None => {}
            }
            self.wait_for_step(session_id, &Step::of(&page)).await?;
        }
        bail!("The site keeps asking for more. Look at the page and go on from there")
    }

    async fn wait_for_step(&self, session_id: &str, before: &Step) -> Result<()> {
        let mut end = Instant::now() + NEXT_STEP;
        let mut settled = Settled::default();
        while Instant::now() < end {
            tokio::time::sleep(LOOKS_AGAIN).await;
            if self.asks.list().iter().any(|ask| ask.session_id == session_id && ask.wants != Wants::ByHand) {
                end = Instant::now() + NEXT_STEP; // The owner is asked for a passkey.
                continue;
            }
            if self.desk(session_id)?.asker.refused_here() {
                return Err(explain(NotOpened::Refused));
            }
            let session = self.get_handle(session_id).await?;
            let mut s = session.lock().await;
            follow_tabs(&mut s).await;
            // The page can be between two addresses.
            let Ok(page) = capture_observation(&mut s, false).await else { continue };
            let now = Step::of(&page);
            let goes_on = now != *before;
            if settled.on(now) && goes_on && !s.cdp.waits_for_answer().await {
                return Ok(());
            }
        }
        bail!("The site did not go on. What it says is in the text of the page: the password can be wrong, or it wants something else")
    }

    /// Waits until the owner signed in some other way.
    async fn wait_for_owner(&self, session_id: &str, agent: &Agent, site: &str, url: &str) -> Result<BrowserObservation> {
        let asker = self.desk(session_id)?.asker.clone();
        let Some(mut asked) = asker.by_hand(site, url).await else {
            bail!("Sign-in is already pending for {site} in this profile. Use the existing page without asking again.");
        };
        let end = Instant::now() + BY_HAND;
        let mut refused = false;
        let mut settled = Settled::default();
        let mut check_again = Instant::now();
        loop {
            let mut s = self.get_handle(session_id).await?.lock_owned().await;
            // A saved login can finish without a click in NB Code. Only give the page back once
            // the form has stayed gone through a second look, away from any pending passkey.
            let mut done = false;
            if Instant::now() >= check_again {
                match capture_observation(&mut s, false).await {
                    Ok(page) if page.auth_gate.is_none() && !s.cdp.waits_for_answer().await => {
                        done = settled.on(Step::of(&page));
                        check_again = Instant::now() + LOOKS_AGAIN;
                    }
                    _ => {
                        settled = Settled::default();
                        check_again = Instant::now() + Duration::from_secs(2);
                    }
                }
            }
            if done || refused || Instant::now() >= end {
                let mut page = self.show_to_agent(s, true).await?;
                page.result = Some(if refused {
                    json!({ "signed_in": false, "why": "the person doesn't want to sign in here now" })
                } else if done && page.auth_gate.is_none() {
                    json!({ "signed_in": true })
                } else {
                    json!({ "signed_in": false, "why": format!("Sign-in to {site} was not confirmed in this profile. Check for an existing authorized session before asking again.") })
                });
                return Ok(page);
            }
            drop(s);
            tokio::select! {
                _ = &mut asked.answer => {
                    refused = true;
                    self.asks.refuse(agent.chat.clone(), url);
                }
                () = tokio::time::sleep_until(check_again.min(end)) => {}
            }
        }
    }
}

/// Keeps a password that the site did not take, and says so.
async fn keep_untested(site: &str, login: &Login, password: &str) -> String {
    if login.account.is_empty() {
        return "The password was not saved, because the user name is missing".into();
    }
    let (at, account) = (site.to_owned(), login.account.clone());
    let secret = Secret::Password { password: password.into(), code_key: login.code_key.clone() };
    match off_thread(move || sign_ins::save_untested(&at, &account, &secret)).await {
        Ok(_) => "The password is saved, marked as not tested yet".into(),
        Err(e) => format!("The password could not be saved: {e:#}"),
    }
}

fn of_ask(ask: SignInAsk) -> SignInCheckpoint {
    let reason = match ask.wants {
        Wants::SignIn => format!("Sign in to {}", ask.site),
        Wants::NewPasskey => format!("Save a passkey for {}", ask.site),
        Wants::OwnPasskey => format!("{} asks for a passkey", ask.site),
        Wants::ByHand => format!("An agent waits for you to sign in to {}", ask.site),
    };
    SignInCheckpoint {
        session_id: ask.session_id.clone(),
        profile_id: ask.profile_id.clone(),
        lane_id: None,
        requested_by: String::new(),
        url: ask.url.clone(),
        title: String::new(),
        gate: AuthGate::new(GateKind::Passkey, &ask.site, reason),
        detected_at: ask.asked_at,
        ask: Some(ask),
    }
}

fn explain(problem: NotOpened) -> anyhow::Error {
    match problem {
        NotOpened::Refused => anyhow::anyhow!("Nobody allowed it, so nothing was signed in. The page still waits for its owner in NB Code"),
        problem => problem.into(),
    }
}

/// The sign-in to use: the one asked for, or else a passkey where the page takes one, or else a password.
fn choose(
    mut fitting: Vec<SignIn>,
    site: &str,
    takes_passkey: bool,
    takes_password: bool,
    id: Option<&str>,
    account: Option<&str>,
) -> Option<SignIn> {
    fitting.retain(|one| id.is_none_or(|id| one.id == id) && account.is_none_or(|account| one.account.eq_ignore_ascii_case(account)));
    let wanted = if takes_passkey { Kind::Passkey } else { Kind::Password };
    let first = fitting.iter().find(|one| one.kind == wanted).or_else(|| fitting.first())?;
    // Keep the account the caller chose. For that account, a site may offer a passkey
    // alongside a password the owner already approved.
    let approved = |one: &&SignIn| {
        !one.untested
            && one.account.eq_ignore_ascii_case(&first.account)
            && sign_ins::opens_without_asking(one, site)
            && match one.kind {
                Kind::Password => takes_password,
                Kind::Passkey => takes_passkey,
            }
    };
    let best = fitting.iter().filter(approved).min_by_key(|one| one.kind != wanted);
    Some(best.unwrap_or(first).clone())
}

/// Whether they can type in a page where a script of an agent may be. It has to be loaded again first when it hides what is
/// typed or asks for a password.
pub(crate) async fn is_ready(page: &CdpClient) -> Result<bool> {
    Ok(!(page.hid_typing.load(Ordering::SeqCst) || hides_typing(page).await? || asks_openly(page).await))
}

pub(crate) async fn may_have_script(page: &CdpClient, asker: &Asker) -> Result<bool> {
    if !asker.may_have_any_script(page.target()) {
        return Ok(false);
    }
    page.leave_question_open()?;
    let site = sign_ins::host_of(&owner_url(page).await?);
    Ok(site.is_some_and(|site| asker.may_have_script(page.target(), &site)))
}

/// How long a page has until NB Code can look into it.
const CONNECTS_WITHIN: Duration = Duration::from_secs(5);

/// Whether loading its page again would lose what is filled in, there or in the other pages that are loaded with it.
pub(crate) async fn loses_entries(s: &ManagedBrowserSession) -> bool {
    for page in open_pages(s).await {
        // One that a script just opened has no connection yet, and one that is busy gets none.
        let says = async {
            let page = connection_to(s, &page.id).await?;
            anyhow::Ok(is_filled_in(&page).await)
        };
        if !matches!(tokio::time::timeout(CONNECTS_WITHIN, says).await, Ok(Ok(false))) {
            return true;
        }
    }
    false
}

fn passkey_button(elements: &[BrowserElement]) -> Option<&BrowserElement> {
    elements
        .iter()
        .find(|e| (e.tag != "input" || is_button(e)) && has_any(&lower(&e.text), &["passkey", "security key", "face id", "touch id"]))
}

/// What the page shows. One that asks for a sign-in is loaded again first if an agent's script can still be in it: that
/// could read what is typed.
async fn without_scripts(s: &mut ManagedBrowserSession) -> Result<BrowserObservation> {
    let page = capture_observation(s, false).await?;
    match sign_ins::site_of(&page.url) {
        Some(site) if page.auth_gate.is_some() && s.asker().may_have_script(s.cdp.target(), &site) => {
            start_over(s).await?;
            capture_observation(s, false).await
        }
        _ => Ok(page),
    }
}

/// The site of a page that may get the secrets only after another yes. `None` where they may go already.
fn new_site(allowed: &[String], url: &str) -> Result<Option<String>> {
    let here = sign_ins::site_of(url).filter(|here| sign_ins::same_owner(here, &allowed[0]));
    let here = here.with_context(|| format!("The browser went from {} to {url}, so nothing was typed there", allowed[0]))?;
    Ok((!allowed.contains(&here)).then_some(here))
}

/// Does what this page asks for, unless it needs its owner first.
async fn fill(s: &ManagedBrowserSession, page: &BrowserObservation, login: &Login) -> Result<Option<Needs>> {
    let gate = page.auth_gate.as_ref().context("This page asks for nothing")?;
    if let Some(here) = new_site(&login.sites, &page.url)? {
        return Ok(Some(Needs::Yes(here)));
    }

    if let Some(one) = &login.passkey {
        if s.cdp.offer.lock().expect("offer lock").as_ref().is_some_and(|offer| offer.site == one.site) {
            return Ok(Some(Needs::Passkey(one.clone())));
        }
        if let Some(button) = passkey_button(&page.elements) {
            let (x, y) = locate_element(s, button.index).await?;
            dispatch_click(&s.cdp, x, y).await?;
            return Ok(None);
        }
    }
    let field = |index: Option<usize>| index.and_then(|index| page.elements.iter().find(|e| e.index == index));
    if let Some(user_name) = field(gate.username_index)
        && user_name.value != login.account
        && !login.account.is_empty()
    {
        type_into(s, user_name, &login.account, &page.url, None).await?;
    }
    match (gate.password_index, gate.code_index, gate.username_index) {
        (Some(_), ..) => {
            let password = login.password.as_deref().context("The site wants the password, and only a passkey is saved")?;
            let into = field(gate.password_index).context("The password field is gone")?;
            type_into(s, into, password, &page.url, Some(&login.account)).await?;
        }
        (None, Some(_), _) => {
            let code = login.code.clone().or_else(|| login.code_key.as_deref().and_then(sign_ins::code_now));
            let code = code.context("The site wants a code that NB Code can't make. Its owner has to enter it")?;
            let (x, y) = locate_element(s, gate.code_index.unwrap_or_default()).await?;
            dispatch_click(&s.cdp, x, y).await?;
            remember(s, gate.code_index.unwrap_or_default(), &code, &login.account).await?;
            for (nth, digit) in code.chars().enumerate() {
                check_digit(&s.cdp, &page.url, nth == 0).await?;
                not_by_hand(&s.cdp, dispatch_key(&s.cdp, &digit.to_string())).await?;
            }
        }
        (None, None, Some(_)) => {}
        _ => bail!("{}. Its owner has to do this in NB Code", gate.reason),
    }
    if gate.code_index.is_some() {
        tokio::time::sleep(Duration::from_millis(600)).await;
    }
    match gate.submit_index {
        Some(button) => match locate_element(s, button).await {
            Ok((x, y)) => dispatch_click(&s.cdp, x, y).await?,
            // Many sites go on by themselves after the last digit.
            Err(_) if gate.code_index.is_some() => {}
            Err(e) => return Err(e),
        },
        None => dispatch_key(&s.cdp, "Enter").await?,
    }
    Ok(None)
}

/// Replaces what a field holds. The click opens forms that are folded away. A password comes with the account it is for.
async fn type_into(s: &ManagedBrowserSession, field: &BrowserElement, text: &str, url: &str, secret_of: Option<&str>) -> Result<()> {
    let (x, y) = locate_element(s, field.index).await?;
    dispatch_click(&s.cdp, x, y).await?;
    tokio::time::sleep(Duration::from_millis(60)).await;
    if let Some(account) = secret_of {
        remember(s, field.index, text, account).await?;
    }
    not_by_hand(&s.cdp, type_text(&s.cdp, field.index, url, text, secret_of.is_some())).await?;
    tokio::time::sleep(Duration::from_millis(60)).await;
    Ok(())
}

impl AuthGate {
    pub(crate) fn new(kind: GateKind, domain: &str, reason: String) -> Self {
        let (username_index, password_index, code_index, submit_index) = (None, None, None, None);
        Self { kind, domain: domain.into(), reason, username_index, password_index, code_index, submit_index, sign_ins: Vec::new() }
    }
}

fn lower(text: &str) -> String {
    text.to_lowercase()
}

fn is_button(e: &BrowserElement) -> bool {
    e.tag == "button" || e.role == "button" || matches!(e.input_type.as_str(), "submit" | "button")
}

fn has_any(text: &str, words: &[&str]) -> bool {
    words.iter().any(|word| text.contains(word))
}

/// What the page asks its owner for, if anything.
pub(crate) fn find_gate(url: &str, title: &str, elements: &[BrowserElement], text: &str) -> Option<AuthGate> {
    let domain = extract_domain(url);
    let words = lower(&format!("{title}\n{text}"));
    let hint = |e: &BrowserElement| lower(&format!("{} {} {}", e.placeholder, e.text, e.autocomplete));
    let typed_in = |e: &&BrowserElement| e.tag == "input" && matches!(e.input_type.as_str(), "" | "text" | "email" | "tel" | "number");

    let password = elements.iter().find(|e| e.input_type == "password");
    if password.is_none() && has_any(&words, &["verify you are human", "checking your browser", "complete the captcha", "i'm not a robot"])
    {
        return Some(AuthGate::new(GateKind::HumanVerification, &domain, "The site wants to see that you are human".into()));
    }

    let user_name = |e: &&BrowserElement| {
        let hint = hint(e);
        let rank = if e.autocomplete.contains("username") {
            4
        } else if e.input_type == "email" || hint.contains("email") || hint.contains('@') {
            3
        } else if has_any(&hint, &["user", "login"]) {
            2
        } else {
            // The only name on the way to a password can be called anything, such as a customer number.
            u8::from(password.is_some())
        };
        (rank, std::cmp::Reverse(e.index))
    };
    let names = elements.iter().filter(typed_in).filter(|e| user_name(e).0 > 0 && !is_code(&hint(e), &words)).max_by_key(user_name);
    let code = elements.iter().filter(typed_in).find(|e| is_code(&hint(e), &words)).filter(|_| password.is_none());

    let others = ["passkey", "security key", "google", "apple", "microsoft", "facebook", "github", "sso", "forgot"];
    let last_field = [password, names, code].into_iter().flatten().map(|e| e.index).max().unwrap_or(0);
    let button = |says: &[&str]| {
        let fits = |e: &&BrowserElement| is_button(e) && !has_any(&lower(&e.text), &others) && has_any(&lower(&e.text), says);
        // The same words can be in the bar above.
        elements.iter().filter(fits).min_by_key(|e| (e.index < last_field, e.index))
    };
    let new_account = button(&["create account", "create my account", "sign up", "register"]);
    let path = reqwest::Url::parse(url).map(|url| lower(url.path())).unwrap_or_default();
    let go_on = button(&["sign in", "log in", "login", "submit", "continue", "next", "verify", "confirm"]);
    let signs_up = (new_account.is_some() && go_on.is_none()) || has_any(&path, &["/signup", "/sign-up", "/register", "/create-account"]);
    let submit = if signs_up { new_account.or(go_on) } else { go_on }.or_else(|| elements.iter().find(|e| e.input_type == "submit"));

    let index = |e: Option<&BrowserElement>| e.map(|e| e.index);
    let host = if domain.is_empty() { url } else { &domain };
    let mut gate = AuthGate::new(GateKind::LoginForm, &domain, format!("Sign in to {host}"));
    gate.submit_index = index(submit);
    if password.is_some() || (names.is_some() && code.is_none() && submit.is_some() && is_about_signing_in(url, title)) {
        (gate.username_index, gate.password_index) = (index(names), index(password));
        if signs_up {
            (gate.kind, gate.reason) = (GateKind::SignupForm, format!("Create an account on {host}"));
        }
        // An address to subscribe with is no reason to stop, on whatever page it is.
        return (password.is_some() || !signs_up).then_some(gate);
    }
    if code.is_some() {
        (gate.kind, gate.reason, gate.code_index) = (GateKind::Code, format!("{host} wants a code"), index(code));
        return Some(gate);
    }
    let on_the_way = is_about_signing_in(url, title) || has_any(&path, &["/oauth", "/two-factor"]);
    let more = on_the_way && has_any(&words, &["two-factor", "verification code", "passkey", "authorize"]);
    more.then(|| AuthGate::new(GateKind::OtherStep, &domain, format!("{host} wants another step to sign in")))
}

/// Whether a field takes the code that a person gets from somewhere else.
fn is_code(hint: &str, words: &str) -> bool {
    let of_an_account = ["two-factor", "two-step", "2-step", "verification code", "authenticator", "one-time", "6-digit", "security code"];
    let other = ["promo", "coupon", "gift", "discount", "zip", "postal", "country", "area"];
    hint.contains("one-time-code")
        || (has_any(hint, &["code", "digit", "otp", "2fa"]) && has_any(words, &of_an_account) && !has_any(hint, &other))
}

/// Whether an address or a title is about signing in, as `/login`, `accounts.shop.example` and "Log in · Shop" are.
fn is_about_signing_in(url: &str, title: &str) -> bool {
    let words = ["login", "log-in", "log_in", "signin", "sign-in", "sign_in", "sso", "identifier", "authenticate", "auth"];
    let Ok(url) = reqwest::Url::parse(url) else { return false };
    let host = lower(url.host_str().unwrap_or_default());
    let first = host.split('.').next().unwrap_or_default();
    let path = lower(url.path());
    words.iter().any(|word| path.split('/').any(|part| part.starts_with(word) || part.ends_with(word)))
        || (host.contains('.') && (words.contains(&first) || ["accounts", "account", "id", "identity"].contains(&first)))
        || path.contains("/session/new")
        || ["sign in", "log in", "login"].iter().any(|word| lower(title).starts_with(word))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `field` or `button`, with its type, what it says and what belongs in it.
    fn page(elements: &[(&str, &str, &str, &str)]) -> Vec<BrowserElement> {
        let element = |(at, (tag, input_type, text, autocomplete)): (usize, &(&str, &str, &str, &str))| {
            serde_json::from_value(json!({
                "index": at + 1, "tag": tag, "role": tag, "text": text, "placeholder": "", "autocomplete": autocomplete, "href": "",
                "input_type": input_type, "value": "", "x": 0.0, "y": 0.0, "w": 100.0, "h": 30.0,
            }))
            .unwrap()
        };
        elements.iter().enumerate().map(element).collect()
    }

    #[test]
    fn every_step_of_a_sign_in_is_recognized() {
        let gate = |url: &str, title: &str, text: &str, elements: &[(&str, &str, &str, &str)]| {
            find_gate(url, title, &page(elements), text).map(|g| (g.kind, g.username_index, g.password_index, g.code_index, g.submit_index))
        };
        use GateKind::*;
        let one_page = [
            ("button", "", "Sign in", ""),
            ("input", "text", "Search", ""),
            ("input", "email", "Email", ""),
            ("input", "password", "Password", ""),
            ("button", "submit", "Continue with Google", ""),
            ("button", "submit", "Sign in", ""),
        ];
        assert_eq!(gate("https://shop.example/login", "Shop", "", &one_page), Some((LoginForm, Some(3), Some(4), None, Some(6))));
        let name_first = [("input", "email", "Email or phone", "username webauthn"), ("button", "button", "Next", "")];
        assert_eq!(gate("https://accounts.shop.example/v3", "Shop", "", &name_first), Some((LoginForm, Some(1), None, None, Some(2))));
        let code = [("input", "text", "Digit 1", ""), ("input", "text", "Digit 2", ""), ("button", "", "Verify", "")];
        assert_eq!(gate("https://shop.example/2fa", "", "Enter the 6-digit code", &code), Some((Code, None, None, Some(1), Some(3))));
        let new = [
            ("input", "text", "Full name", ""),
            ("input", "email", "Email", ""),
            ("input", "password", "", ""),
            ("button", "", "Create account", ""),
        ];
        assert_eq!(gate("https://shop.example/join", "", "", &new), Some((SignupForm, Some(2), Some(3), None, Some(4))));
        assert_eq!(gate("https://shop.example/", "", "Verify you are human", &[]).unwrap().0, HumanVerification);
        assert_eq!(gate("https://shop.example/login/key", "", "Use your passkey", &[]).unwrap().0, OtherStep);

        let letters = [("input", "email", "Your email", "email"), ("button", "submit", "Sign up", "")];
        assert_eq!(gate("https://shop.example/", "Shop", "", &letters), None, "a newsletter");
        assert_eq!(gate("https://shop.example/login-tips", "", "", &letters), None);
        let pay = [("input", "text", "Promo code", ""), ("button", "submit", "Continue", "")];
        assert_eq!(gate("https://shop.example/cart", "Cart", "We never ask for your security code", &pay), None);
    }

    #[test]
    fn a_page_without_a_form_counts_as_signed_in_only_when_it_stays_so() {
        let shows = |form: bool| Step(form.then_some(GateKind::LoginForm), form, form, false, "https://shop.example/".into());
        let mut settled = Settled::default();
        assert_eq!([false, true, false, false].map(|form| settled.on(shows(form))), [false, false, false, true]);
    }

    #[test]
    fn a_secret_goes_to_another_site_of_the_same_owner_only_after_a_yes() {
        let allowed = ["acme.host.com".to_string()];
        assert_eq!(new_site(&allowed, "https://acme.host.com/password").unwrap(), None);
        assert_eq!(new_site(&allowed, "https://www.acme.host.com/").unwrap().as_deref(), Some("www.acme.host.com"));
        assert!(new_site(&allowed, "https://acme.host.com:8443/").is_err());
        assert_eq!(new_site(&allowed, "https://evil.host.com/login").unwrap().as_deref(), Some("evil.host.com"));
        for elsewhere in ["https://acme.host.com.evil.net/", "http://acme.host.com/", "about:blank"] {
            assert!(new_site(&allowed, elsewhere).is_err(), "{elsewhere}");
        }
        let both = [allowed[0].clone(), "evil.host.com".to_string()];
        assert_eq!(new_site(&both, "https://evil.host.com/login").unwrap(), None, "its owner said yes to this one");
    }

    #[test]
    fn a_prompt_does_not_displace_an_approved_login() {
        let login = |id: &str, account: &str, hands_free: bool| {
            serde_json::from_value::<SignIn>(
                json!({ "id": id, "kind": "password", "site": "shop.example", "account": account, "hands_free": hands_free, "created_at": "2026-01-01T00:00:00Z" }),
            ).unwrap()
        };
        let mut approved = login("approved", "ada", true);
        let recent = login("ask", "ada", false);
        let select = |entries, account| choose(entries, "shop.example", false, true, None, account).map(|one| one.id);
        assert_eq!(select(vec![recent.clone(), approved.clone()], None).as_deref(), Some("approved"));
        assert_eq!(select(vec![login("bob", "bob", false), approved.clone()], Some("bob")).as_deref(), Some("bob"));
        let mut key = recent.clone();
        key.kind = Kind::Passkey;
        let both = vec![key, approved.clone()];
        assert_eq!(choose(both.clone(), "shop.example", true, true, None, None).unwrap().id, "approved");
        assert_eq!(choose(both.clone(), "shop.example", true, false, None, None).unwrap().kind, Kind::Passkey);
        assert_eq!(choose(both.clone(), "other.example", true, true, None, None).unwrap().kind, Kind::Passkey);
        assert_eq!(choose(both, "shop.example", true, true, Some("ask"), None).unwrap().id, "ask");
        approved.untested = true;
        assert_eq!(select(vec![recent, approved], None).as_deref(), Some("ask"));
    }

    #[test]
    fn the_passkey_is_used_where_the_page_takes_one() {
        let one = |id: &str, kind: &str, account: &str| {
            serde_json::from_value(
                json!({ "id": id, "kind": kind, "site": "shop.example", "account": account, "created_at": "2026-01-01T00:00:00Z" }),
            )
            .unwrap()
        };
        let saved: Vec<SignIn> = vec![one("a", "password", "ada"), one("b", "passkey", "ada"), one("c", "password", "Anna")];
        let choose = |takes: bool, id: Option<&str>, account: Option<&str>| {
            super::choose(saved.clone(), "shop.example", takes, !takes, id, account).map(|one| one.id)
        };
        assert_eq!(choose(true, None, None).as_deref(), Some("b"));
        assert_eq!(choose(false, None, None).as_deref(), Some("a"));
        assert_eq!(choose(true, None, Some("anna")).as_deref(), Some("c"), "she has no passkey");
        assert_eq!(choose(false, Some("b"), None).as_deref(), Some("b"));
        assert_eq!(choose(false, None, Some("eve")), None, "nobody else's");
    }
}
