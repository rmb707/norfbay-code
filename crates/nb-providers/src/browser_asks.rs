//! What the browser waits for from its owner: their fingerprint, a click that allows a saved sign-in, or a passkey
//! that only their own Chrome has. NB Code's windows show it and answer it (`BrowserController::answer`).

use crate::browser::{Actor, ManagedBrowserSession};
use crate::browser_typed::{Typed, TypedText};
use chrono::{DateTime, Utc};
use nb_core::fingerprint::{self, Refused};
use nb_core::new_id;
use nb_core::sign_ins::{self, NotOpened, Secret, SignIn, off_thread, shown_site};
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};
use tokio::sync::{oneshot, watch};

/// How long a click may take. A fingerprint has its own limit, because its prompt covers the screen.
const CLICK_STAYS: Duration = Duration::from_secs(600);
/// How long an agent hears the owner's no again without them being asked, unless its turn ends before that.
const NO_STAYS: Duration = Duration::from_secs(600);
/// How long after a click of the owner a page can ask because of it.
const CLICK_COUNTS: Duration = Duration::from_secs(5);
/// How often a page may ask before its owner or their agent does something there. It can take a question back and
/// ask the same again.
const MOST_QUESTIONS: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Wants {
    SignIn,
    NewPasskey,
    /// NB Code has none for this site. The owner's own works in a Chrome window.
    OwnPasskey,
    /// Nothing is saved, and an agent waits until its owner signed in some other way.
    ByHand,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SignInAsk {
    pub id: String,
    pub session_id: String,
    pub profile_id: String,
    pub wants: Wants,
    /// The site of the page, which gets what is allowed.
    pub site: String,
    pub account: String,
    /// The site it was saved for, when that is another one of the same owner.
    pub saved_for: Option<String>,
    /// The saved sign-in this question is about, so the owner can allow it hands-free in one step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sign_in_id: Option<String>,
    /// The page that asks.
    pub url: String,
    /// The system shows its fingerprint prompt, so there is nothing to click.
    pub by_fingerprint: bool,
    /// The Mac on whose screen that prompt is, when it is another computer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keeper: Option<String>,
    pub asked_at: DateTime<Utc>,
    /// For the owner's own passkey: what the site asks it.
    #[serde(skip)]
    pub(crate) passkey_options: Value,
}

#[derive(Debug)]
pub(crate) enum Answer {
    Yes,
    No,
    /// What the site gets from the owner's own passkey.
    Received(Value),
}

/// Every open question, and a signal for when a page starts or stops needing its owner.
#[derive(Default)]
pub(crate) struct Asks {
    open: Mutex<Vec<(SignInAsk, oneshot::Sender<Answer>)>>,
    pub(crate) changed: watch::Sender<()>,
    /// One fingerprint at a time. Whoever waited looks again whether its owner said no meanwhile.
    prompt: tokio::sync::Mutex<()>,
    /// The chats whose agent got a no, and for which site.
    refused: Mutex<HashMap<(String, String), Instant>>,
    /// Where agents ran scripts, by profile. A script can leave something that the site's next page runs, also in
    /// another session.
    pub(crate) scripted: watch::Sender<HashSet<(String, String)>>,
}

/// A question that goes away with whoever asked it.
pub(crate) struct Asked {
    asks: Arc<Asks>,
    id: String,
    pub(crate) answer: oneshot::Receiver<Answer>,
}

impl Drop for Asked {
    fn drop(&mut self) {
        self.asks.open.lock().expect("asks lock").retain(|(ask, _)| ask.id != self.id);
        self.asks.changed.send_replace(());
    }
}

impl Asks {
    pub(crate) fn list(&self) -> Vec<SignInAsk> {
        self.open.lock().expect("asks lock").iter().map(|(ask, _)| ask.clone()).collect()
    }

    /// False when nobody waits for it any more.
    pub(crate) fn answer(&self, id: &str, answer: Answer) -> bool {
        let mut open = self.open.lock().expect("asks lock");
        let Some(at) = open.iter().position(|(ask, _)| ask.id == id) else { return false };
        open.remove(at).1.send(answer).is_ok()
    }

    /// The owner said no to the agent of this chat, for the site of the page at `url`.
    pub(crate) fn refuse(&self, chat: String, url: &str) {
        if let Some(site) = sign_ins::site_of(url) {
            self.refused.lock().expect("refused lock").insert((chat, site), Instant::now());
        }
    }

    /// The turn of this chat ended. In the next one its agent may ask for the same again.
    pub(crate) fn agent_left(&self, chat: &str) {
        self.refused.lock().expect("refused lock").retain(|(refused, _), _| refused != chat);
    }
}

pub(crate) struct Chosen<'a>(&'a Asker);

impl Drop for Chosen<'_> {
    fn drop(&mut self) {
        *self.0.chosen.lock().expect("chosen lock") = None;
    }
}

pub(crate) struct SigningIn(Arc<Asker>);

impl Drop for SigningIn {
    fn drop(&mut self) {
        *self.0.private_until.lock().expect("private lock") = Utc::now();
        self.0.signing_in.fetch_sub(1, Ordering::SeqCst);
    }
}

/// How the pages of one session ask.
pub(crate) struct Asker {
    pub(crate) session_id: String,
    pub(crate) profile_id: String,
    /// No window, so the browser can't ask for a passkey itself.
    pub(crate) windowless: bool,
    pub(crate) asks: Arc<Asks>,
    /// The chat whose agent is at work here.
    pub(crate) agent: Mutex<Option<String>>,
    /// That agent may not sign in, so neither may the pages it uses.
    barred: AtomicBool,
    /// That agent works in the sandbox. Then the owner is asked each time, also for a sign-in that agents use without asking.
    in_sandbox: AtomicBool,
    /// The owner said no. The pages can't ask again by themselves.
    refused: AtomicBool,
    /// Held while a page waits for a passkey, so that it can't ask for a second one.
    pub(crate) passkey: tokio::sync::Mutex<()>,
    /// The saved sign-in that is used now, for when the page asks for a passkey, and whether its owner chose it
    /// themselves. Then they aren't asked for a second click.
    chosen: Mutex<Option<(String, bool)>>,
    /// How many sign-ins run: an agent's can wait for its owner's.
    signing_in: AtomicUsize,
    /// Where an agent ran a script in these pages.
    scripted: Mutex<HashSet<String>>,
    /// The pages that were loaded again after every script of an agent.
    clean: Mutex<HashSet<String>>,
    /// Those that don't use the site's service worker, because it could bring back what a script left.
    without_workers: Mutex<HashSet<String>>,
    /// An agent has had the pages since then, so the next address uses it again.
    workers_return: AtomicBool,
    /// What was typed and no agent may see, for as long as it can still be in the pages.
    typed: Mutex<Typed>,
    /// When the owner last clicked in a page or pressed a key.
    clicked: Mutex<Option<Instant>>,
    /// How often the pages asked since someone did something here.
    questions: AtomicUsize,
    /// Until when a recording shows nothing.
    private_until: Mutex<DateTime<Utc>>,
    /// Whose pages these are, once it is open.
    pub(crate) session: OnceLock<Weak<tokio::sync::Mutex<ManagedBrowserSession>>>,
}

impl Asker {
    pub(crate) fn new(session_id: &str, profile_id: &str, windowless: bool, asks: Arc<Asks>) -> Arc<Self> {
        let (session_id, profile_id) = (session_id.into(), profile_id.into());
        Arc::new(Self {
            session_id,
            profile_id,
            windowless,
            asks,
            agent: Mutex::default(),
            barred: AtomicBool::default(),
            in_sandbox: AtomicBool::default(),
            refused: AtomicBool::default(),
            passkey: tokio::sync::Mutex::default(),
            chosen: Mutex::default(),
            signing_in: AtomicUsize::default(),
            scripted: Mutex::default(),
            clean: Mutex::default(),
            without_workers: Mutex::default(),
            workers_return: AtomicBool::default(),
            typed: Mutex::default(),
            clicked: Mutex::default(),
            questions: AtomicUsize::default(),
            private_until: Mutex::default(),
            session: OnceLock::new(),
        })
    }

    /// Keeps agents off the page until the returned value is dropped: they could read what is typed.
    pub(crate) fn begin(self: &Arc<Self>) -> SigningIn {
        self.signing_in.fetch_add(1, Ordering::SeqCst);
        SigningIn(self.clone())
    }

    pub(crate) fn is_signing_in(&self) -> bool {
        self.signing_in.load(Ordering::SeqCst) > 0
    }

    /// Whether the owner said no here, or to this agent on another page of the site.
    pub(crate) fn is_refused(&self, site: &str) -> bool {
        self.refused_here() || self.is_refused_to_agent(site)
    }

    pub(crate) fn refused_here(&self) -> bool {
        self.refused.load(Ordering::SeqCst)
    }

    pub(crate) fn is_refused_to_agent(&self, site: &str) -> bool {
        let Some(agent) = self.agent.lock().expect("agent lock").clone() else { return false };
        let refused = self.asks.refused.lock().expect("refused lock");
        refused.iter().any(|((chat, at), when)| *chat == agent && when.elapsed() < NO_STAYS && sign_ins::same_owner(at, site))
    }

    /// The owner said no to the page at `url`.
    fn refuse(&self, url: &str) {
        self.refused.store(true, Ordering::SeqCst);
        if let Some(chat) = self.agent.lock().expect("agent lock").clone() {
            self.asks.refuse(chat, url);
        }
    }

    pub(crate) fn agent_works(&self, chat: &str, actor: &Actor) {
        *self.agent.lock().expect("agent lock") = Some(chat.into());
        self.barred.store(actor.may_not_sign_in, Ordering::SeqCst);
        self.in_sandbox.store(actor.in_sandbox, Ordering::SeqCst);
    }

    pub(crate) fn is_barred(&self) -> bool {
        self.barred.load(Ordering::SeqCst) && self.agent.lock().expect("agent lock").is_some()
    }

    /// Whether the page may put another question to its owner.
    pub(crate) fn may_ask(&self) -> bool {
        self.questions.fetch_add(1, Ordering::SeqCst) < MOST_QUESTIONS
    }

    /// An agent wants to sign in here and got no no for it.
    pub(crate) fn agent_asks(&self) {
        self.refused.store(false, Ordering::SeqCst);
        self.questions.store(0, Ordering::SeqCst);
    }

    /// The owner signs in to this site themselves, so an earlier no for it is over.
    pub(crate) fn owner_signs_in(&self, site: &str) {
        self.agent_asks();
        if let Some(agent) = self.agent.lock().expect("agent lock").take() {
            let mut refused = self.asks.refused.lock().expect("refused lock");
            refused.retain(|(chat, at), _| *chat != agent || !sign_ins::same_owner(at, site));
        }
    }

    pub(crate) fn owner_clicks(&self) {
        *self.clicked.lock().expect("clicked lock") = Some(Instant::now());
    }

    /// Before a page asks for something. Right after a click of the owner, that is their own wish and not the agent's, so
    /// no earlier no counts for it. The click counts once, and what the agent heard stays.
    pub(crate) fn follow_click(&self) {
        if self.clicked.lock().expect("clicked lock").take().is_some_and(|clicked| clicked.elapsed() < CLICK_COUNTS) {
            self.agent_asks();
            self.agent.lock().expect("agent lock").take();
        }
    }

    /// An agent runs a script in a page of this origin.
    pub(crate) fn script_runs(&self, origin: &str) {
        self.clean.lock().expect("clean lock").clear();
        let Some(site) = sign_ins::host_of(origin) else { return };
        self.asks.scripted.send_if_modified(|scripted| scripted.insert((self.profile_id.clone(), site.clone())));
        self.scripted.lock().expect("scripted lock").insert(site);
    }

    /// Whether what an agent's script left behind can be in this page. Pages of one owner can let each other in.
    pub(crate) fn may_have_script(&self, page: &str, site: &str) -> bool {
        let of_profile = |(profile, scripted): &(String, String)| *profile == self.profile_id && sign_ins::same_owner(scripted, site);
        !self.clean.lock().expect("clean lock").contains(page) && self.asks.scripted.borrow().iter().any(of_profile)
    }

    /// Whether a script of an agent can be in this page, on whatever site it is.
    pub(crate) fn may_have_any_script(&self, page: &str) -> bool {
        !self.scripted_for(page).is_empty()
    }

    /// The owners of the sites on which a script of an agent can be in this page.
    pub(crate) fn scripted_for(&self, page: &str) -> Vec<String> {
        if self.clean.lock().expect("clean lock").contains(page) {
            return Vec::new();
        }
        let scripted = self.asks.scripted.borrow();
        let owners = scripted.iter().filter(|(profile, _)| *profile == self.profile_id).map(|(_, site)| sign_ins::owner_of(site).into());
        owners.collect::<BTreeSet<_>>().into_iter().collect()
    }

    /// Whether an agent ran a script in these pages, which can be what asks for a passkey.
    pub(crate) fn ran_script(&self, site: &str) -> bool {
        self.scripted.lock().expect("scripted lock").iter().any(|scripted| sign_ins::same_owner(scripted, site))
    }

    /// These are loaded again, and no other page of the session can look into one of this site.
    pub(crate) fn starts_over<'a>(&self, site: &str, pages: impl Iterator<Item = &'a str>) {
        self.clean.lock().expect("clean lock").extend(pages.map(String::from));
        self.scripted.lock().expect("scripted lock").retain(|scripted| !sign_ins::same_owner(scripted, site));
    }

    /// This page doesn't use its service worker from now on.
    pub(crate) fn stops_worker(&self, page: &str) {
        self.workers_return.store(false, Ordering::SeqCst);
        self.without_workers.lock().expect("workers lock").insert(page.into());
    }

    pub(crate) fn agent_has_pages(&self) {
        self.workers_return.store(true, Ordering::SeqCst);
    }

    /// A page goes to another address, or is a new one. True when it uses its service worker again from now on. That can
    /// bring back what a script left, and from there a script can reach the other pages.
    pub(crate) fn page_goes_on(&self, page: &str) -> bool {
        if !self.workers_return.load(Ordering::SeqCst) {
            return false;
        }
        let cleared = std::mem::take(&mut *self.clean.lock().expect("clean lock"));
        if !cleared.is_empty() {
            self.asks.scripted.send_modify(|_| {}); // for the windows, see `browser_window.rs`
        }
        self.without_workers.lock().expect("workers lock").remove(page)
    }

    pub(crate) fn types(&self, secret: TypedText) {
        self.typed.lock().expect("typed lock").add(secret);
    }

    pub(crate) fn typed(&self) -> Typed {
        self.typed.lock().expect("typed lock").clone()
    }

    /// It is gone from the pages. Remembering it longer would let an agent find out what it is, by trying what gets
    /// hidden.
    pub(crate) fn forget_typed(&self) {
        let typed = std::mem::take(&mut *self.typed.lock().expect("typed lock"));
        if !typed.is_empty() {
            *self.private_until.lock().expect("private lock") = Utc::now();
        }
    }

    /// Whether a recording may show what the page looked like then.
    pub(crate) fn is_public(&self, at: DateTime<Utc>) -> bool {
        let shows_secret = self.is_signing_in() || !self.typed.lock().expect("typed lock").is_empty();
        !shows_secret && at > *self.private_until.lock().expect("private lock")
    }

    /// Uses this saved sign-in until the returned value is dropped.
    pub(crate) fn choose(&self, id: &str, by_owner: bool) -> Chosen<'_> {
        *self.chosen.lock().expect("chosen lock") = Some((id.into(), by_owner));
        Chosen(self)
    }

    pub(crate) fn is_chosen(&self, id: &str) -> bool {
        self.chosen.lock().expect("chosen lock").as_ref().is_some_and(|(chosen, _)| chosen == id)
    }

    async fn ask(&self, wants: Wants, (site, account): (&str, &str), url: &str) -> SignInAsk {
        let by_fingerprint =
            matches!(wants, Wants::SignIn | Wants::NewPasskey) && off_thread(|| Ok(fingerprint::is_available())).await.unwrap_or_default();
        SignInAsk {
            id: new_id("ask"),
            session_id: self.session_id.clone(),
            profile_id: self.profile_id.clone(),
            wants,
            site: site.into(),
            account: account.into(),
            saved_for: None,
            sign_in_id: None,
            url: url.into(),
            by_fingerprint,
            keeper: fingerprint::keeper().filter(|_| by_fingerprint),
            asked_at: Utc::now(),
            passkey_options: Value::Null,
        }
    }

    fn show(&self, ask: SignInAsk) -> Asked {
        self.enqueue(ask, &mut self.asks.open.lock().expect("asks lock"))
    }

    fn enqueue(&self, ask: SignInAsk, open: &mut Vec<(SignInAsk, oneshot::Sender<Answer>)>) -> Asked {
        let (answered, answer) = oneshot::channel();
        let asked = Asked { asks: self.asks.clone(), id: ask.id.clone(), answer };
        open.push((ask, answered));
        self.asks.changed.send_replace(());
        asked
    }

    /// A second tab doesn't need a second request to sign in to the same site in this profile.
    pub(crate) async fn by_hand(&self, site: &str, url: &str) -> Option<Asked> {
        let ask = self.ask(Wants::ByHand, (site, ""), url).await;
        let mut open = self.asks.open.lock().expect("asks lock");
        if open.iter().any(|(other, _)| other.wants == Wants::ByHand && other.profile_id == self.profile_id && other.site == site) {
            return None;
        }
        Some(self.enqueue(ask, &mut open))
    }

    async fn wait_for(&self, ask: SignInAsk) -> Answer {
        let url = ask.url.clone();
        let mut asked = self.show(ask);
        let answer = match tokio::time::timeout(CLICK_STAYS, &mut asked.answer).await {
            Ok(Ok(answer)) => answer,
            _ => Answer::No,
        };
        if matches!(answer, Answer::No) {
            self.refuse(&url);
        }
        answer
    }

    /// Opens a saved sign-in for the page at `url`, once its owner agrees (or immediately when the owner granted a
    /// standing yes for this exact site, which doesn't hold for an agent in the sandbox).
    pub(crate) async fn open(&self, one: &SignIn, url: &str) -> Result<Secret, NotOpened> {
        let site = sign_ins::site_of(url).unwrap_or_default();
        let saved_for = sign_ins::other_site(one, &site).map(String::from);
        if !self.in_sandbox.load(Ordering::SeqCst) && sign_ins::opens_without_asking(one, &site) {
            return sign_ins::open(&one.id, &site, false).await;
        }
        let ask = SignInAsk { saved_for, sign_in_id: Some(one.id.clone()), ..self.ask(Wants::SignIn, (&site, &one.account), url).await };
        if ask.by_fingerprint {
            let _alone = self.asks.prompt.lock().await;
            if self.is_refused(&site) {
                return Err(NotOpened::Refused);
            }
            let _shown = self.show(ask);
            let opened = sign_ins::open_after_asking(&one.id, &site, false).await;
            if matches!(opened, Err(NotOpened::Refused)) {
                self.refuse(url);
            }
            return opened;
        }
        let clicked = matches!(&*self.chosen.lock().expect("chosen lock"), Some((id, true)) if *id == one.id);
        if !clicked && !matches!(self.wait_for(ask).await, Answer::Yes) {
            return Err(NotOpened::Refused);
        }
        sign_ins::open(&one.id, &site, true).await
    }

    /// Asks for a yes that opens nothing.
    async fn confirm(&self, ask: SignInAsk, reason: String) -> bool {
        if !ask.by_fingerprint {
            return matches!(self.wait_for(ask).await, Answer::Yes);
        }
        let url = ask.url.clone();
        let _alone = self.asks.prompt.lock().await;
        if self.is_refused(&sign_ins::site_of(&url).unwrap_or_default()) {
            return false;
        }
        let _shown = self.show(ask);
        let agreed = fingerprint::confirm(reason).await;
        if let Err(Refused::ByPerson) = agreed {
            self.refuse(&url);
        }
        agreed.is_ok()
    }

    pub(crate) async fn may_save_passkey(&self, site: &str, account: &str, url: &str) -> bool {
        let ask = self.ask(Wants::NewPasskey, (site, account), url).await;
        self.confirm(ask, format!("save a passkey for {}", shown_site(site))).await
    }

    /// Whether the page at `url` may get what its owner allowed for another site of the same owner.
    pub(crate) async fn may_go_on(&self, site: &str, account: &str, saved_for: &str, url: &str) -> bool {
        let ask = SignInAsk { saved_for: Some(saved_for.into()), ..self.ask(Wants::SignIn, (site, account), url).await };
        self.confirm(ask, sign_ins::purpose(site, account, Some(saved_for))).await
    }

    /// What the owner's own passkey answers the site, or nothing when they don't want to use one.
    pub(crate) async fn own_passkey(&self, site: &str, url: &str, options: Value) -> Option<Value> {
        let ask = SignInAsk { passkey_options: options, ..self.ask(Wants::OwnPasskey, (site, ""), url).await };
        match self.wait_for(ask).await {
            Answer::Received(passkey) => Some(passkey),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asker(session: &str, profile: &str, asks: &Arc<Asks>, agent: &str) -> Arc<Asker> {
        let asker = Asker::new(session, profile, true, asks.clone());
        *asker.agent.lock().unwrap() = Some(agent.into());
        asker
    }

    #[tokio::test]
    async fn one_manual_sign_in_per_site_and_profile() {
        let asks = Arc::default();
        let first = asker("brw_1", "work", &asks, "a");
        let other = asker("brw_2", "work", &asks, "b");
        let personal = asker("brw_3", "personal", &asks, "a");
        let request = first.by_hand("shop.example", "https://shop.example/login").await.unwrap();
        assert!(other.by_hand("shop.example", "https://shop.example/signin").await.is_none());
        assert!(other.by_hand("mail.example", "https://mail.example/").await.is_some());
        assert!(personal.by_hand("shop.example", "https://shop.example/").await.is_some());
        assert_eq!(asks.list().len(), 1);
        drop(request);
        assert!(other.by_hand("shop.example", "https://shop.example/").await.is_some());
    }

    #[test]
    fn a_page_asks_a_few_times_and_never_after_a_no() {
        let page = asker("brw_1", "main", &Arc::default(), "a");
        let asked = (0..50).filter(|_| page.may_ask()).count();
        assert_eq!(asked, MOST_QUESTIONS);
        page.agent_asks();
        assert!(page.may_ask());

        page.refuse("https://shop.com/login");
        assert!(page.is_refused("shop.com") && page.is_refused("other.com"), "the whole page");
        page.owner_signs_in("shop.com");
        assert!(!page.is_refused("shop.com"));
    }

    #[test]
    fn a_click_of_the_owner_lets_a_page_ask_once_and_no_agent() {
        let page = asker("brw_1", "main", &Arc::default(), "a");
        page.refuse("https://shop.com/login");
        page.follow_click();
        assert!(page.is_refused("shop.com"), "nobody clicked");
        page.owner_clicks();
        page.follow_click();
        assert!(!page.is_refused("shop.com") && page.may_ask());
        page.refuse("https://shop.com/login");
        page.follow_click();
        assert!(page.is_refused("shop.com"), "a click counts once");

        page.agent_works("a", &Actor { may_not_sign_in: true, ..Actor::default() });
        assert!(page.is_barred() && page.is_refused_to_agent("login.shop.com"), "the agent hears its no again");
        page.owner_clicks();
        page.follow_click();
        assert!(!page.is_barred(), "they can still use it themselves");
    }

    #[test]
    fn an_owner_who_signs_in_takes_back_only_their_no_for_that_site() {
        let page = asker("brw_1", "main", &Arc::default(), "a");
        page.refuse("https://shop.com/login");
        page.refuse("https://bank.com/login");
        page.owner_signs_in("pay.shop.com");
        page.agent_works("a", &Actor::default());
        assert!(!page.is_refused_to_agent("shop.com") && page.is_refused_to_agent("bank.com"));
    }

    #[test]
    fn an_agent_hears_the_same_no_on_every_page_until_its_turn_ends() {
        let asks = Arc::default();
        asker("brw_1", "main", &asks, "a").refuse("https://login.shop.com");
        let another = asker("brw_2", "main", &asks, "a");
        assert!(another.is_refused_to_agent("pay.shop.com") && !another.is_refused_to_agent("bank.com"));
        assert!(!another.refused_here(), "the page itself has asked nothing");
        assert!(!asker("brw_3", "main", &asks, "b").is_refused_to_agent("shop.com"), "another agent");
        asks.agent_left("a");
        assert!(!another.is_refused_to_agent("shop.com"));
    }

    #[tokio::test]
    async fn the_question_names_the_page_and_the_site_it_was_saved_for() {
        let asks = Arc::default();
        let page = asker("brw_1", "main", &asks, "a");
        let answered =
            tokio::spawn(async move { page.may_go_on("evil.host.com", "ada", "acme.host.com", "https://evil.host.com/login").await });
        let ask = loop {
            match asks.list().pop() {
                Some(ask) => break ask,
                None => tokio::time::sleep(Duration::from_millis(5)).await,
            }
        };
        assert_eq!((ask.site.as_str(), ask.saved_for.as_deref()), ("evil.host.com", Some("acme.host.com")));
        assert!(asks.answer(&ask.id, Answer::No) && !answered.await.unwrap());
    }

    /// The standing yes was for agents that can only do here what they are asked to, not for one that is kept from the rest.
    #[tokio::test]
    async fn an_agent_in_the_sandbox_asks_also_for_a_sign_in_that_needs_no_question() {
        let asks = Arc::default();
        let page = asker("brw_1", "main", &asks, "a");
        let (secret, url) = (Secret::Password { password: "first".into(), code_key: None }, "https://sandbox.example/login");
        let saved = sign_ins::save_with_hands_free("sandbox.example", "ada", &secret, None, true).unwrap();
        assert!(page.open(&saved, url).await.is_ok() && asks.list().is_empty());

        page.agent_works("a", &Actor { in_sandbox: true, ..Actor::default() });
        let (same, one) = (page.clone(), saved.clone());
        let opened = tokio::spawn(async move { same.open(&one, url).await });
        let ask = loop {
            match asks.list().pop() {
                Some(ask) => break ask,
                None => {
                    assert!(!opened.is_finished(), "nobody was asked");
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            }
        };
        assert_eq!(ask.site, "sandbox.example");
        assert!(asks.answer(&ask.id, Answer::No) && matches!(opened.await.unwrap(), Err(NotOpened::Refused)));
        sign_ins::remove(&saved.id).unwrap();
    }

    #[test]
    fn a_script_counts_for_every_page_of_the_profile_until_one_is_loaded_again() {
        let asks = Arc::default();
        let (page, another, elsewhere) =
            (asker("brw_1", "main", &asks, "a"), asker("brw_2", "main", &asks, "a"), asker("brw_3", "work", &asks, "a"));
        page.script_runs("https://www.shop.com");
        assert!(page.may_have_script("p1", "login.shop.com") && another.may_have_script("p2", "shop.com"));
        assert!(another.may_have_any_script("p2") && !elsewhere.may_have_any_script("p3"));
        page.script_runs("http://192.168.1.1");
        assert!(page.may_have_script("p1", "192.168.1.1"), "its owner can type a password there too");
        assert!(!page.may_have_script("p1", "bank.com") && !elsewhere.may_have_script("p3", "shop.com"));
        assert!(page.ran_script("shop.com") && !another.ran_script("shop.com"), "only one of them can have asked for a passkey by script");

        page.script_runs("https://bank.com");
        page.starts_over("shop.com", ["p1"].into_iter());
        assert!(!page.may_have_script("p1", "shop.com") && !page.ran_script("shop.com"));
        assert!(page.ran_script("bank.com"), "a page of another site was not loaded again");
        assert!(page.may_have_script("p4", "shop.com"), "a page that opened since then");
        page.script_runs("https://other.com");
        assert!(page.may_have_script("p1", "shop.com"), "it can have opened a page of any site");

        page.stops_worker("p1");
        page.starts_over("shop.com", ["p1"].into_iter());
        assert!(!page.page_goes_on("p1") && !page.may_have_script("p1", "shop.com"), "its owner goes on to the next page");
        page.agent_has_pages();
        assert!(!page.may_have_script("p1", "shop.com"), "the agent only looked");
        assert!(page.page_goes_on("p1") && !page.page_goes_on("p1"));
        assert!(page.may_have_script("p1", "shop.com"), "a service worker can bring back what a script left");
    }

    #[test]
    fn a_recording_shows_nothing_while_a_secret_is_typed_or_still_there() {
        let page = asker("brw_1", "main", &Arc::default(), "a");
        let before = Utc::now();
        assert!(page.is_public(before));
        let signing_in = page.begin();
        page.types(TypedText::new("correct horse", "", &[]));
        assert!(!page.is_public(Utc::now()));
        drop(signing_in);
        assert!(!page.is_public(Utc::now()), "it is still in the page");
        page.forget_typed();
        assert!(!page.is_public(before), "a picture from before can arrive late");
        assert!(page.is_public(Utc::now() + chrono::Duration::milliseconds(1)));
    }
}
