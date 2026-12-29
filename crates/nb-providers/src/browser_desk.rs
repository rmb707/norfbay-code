//! What agents and the people watching share about a browser session, without waiting for the action that runs in it:
//! which page is shown, and who has it.

use crate::browser::{Actor, CdpClient, Desks, guard_page, page_url, prepare_page};
use crate::browser_asks::Asker;
use crate::browser_compare::Kept;
use crate::browser_look::PageLook;
use crate::browser_record::{Progress, Recorder};
use anyhow::{Result, bail};
use serde::Serialize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{oneshot, watch};

/// How long an agent waits for the page someone took over.
const HAND_BACK: Duration = Duration::from_secs(600);
/// Someone who clicked or typed this recently is in the middle of something.
const IN_THE_MIDDLE: Duration = Duration::from_secs(3);
/// An agent that did nothing for this long has let go of the page, even while it works on something else.
const RESTS: Duration = Duration::from_secs(90);
/// Whoever took over and closed the view for this long has left.
const LEFT: Duration = if cfg!(test) { Duration::from_millis(300) } else { Duration::from_secs(60) };
/// How long the view that has the page may take to show a picture when another one wants the page. A phone that lost its
/// network never says goodbye, and its owner comes back in a new view.
const STILL_THERE: Duration = if cfg!(test) { Duration::from_millis(100) } else { Duration::from_secs(8) };

/// Where files wait that people gave to a page.
pub(crate) const GIVEN: &str = "browser-uploads";

pub(crate) const GAVE_BACK: &str =
    "The person took over this page and has given it back. Your action was not done. Observe the page and go on from what it shows now";
pub(crate) const HAS_IT: &str = "The person took over this page and still has it. Go on without it, or try again later";
pub(crate) const TYPES_PASSWORD: &str =
    "The person is typing a password here. Your action was not done. Try again in a minute, or go on without the page";

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "who", rename_all = "snake_case")]
pub enum Control {
    Nobody,
    Agent(Agent),
    /// Someone took over. Agents wait.
    Person,
}

/// Who has the page, and through which view when that is a person.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Held {
    pub(crate) control: Control,
    by: By,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum By {
    /// No person has it.
    None,
    View(u64),
    /// The view that had it went away then. Agents still wait, and the page goes to the view that uses it next.
    Left(Instant),
}

impl Held {
    const NOBODY: Self = Self { control: Control::Nobody, by: By::None };

    /// Whether a person has the page through another view than this one.
    pub(crate) fn elsewhere(&self, view: u64) -> bool {
        matches!(self.by, By::View(by) if by != view)
    }
}

/// The agent that acts, as the interface names it.
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct Agent {
    pub chat: String,
    pub provider: String,
}

#[derive(Clone)]
pub(crate) struct OpenPage {
    pub(crate) cdp: Arc<CdpClient>,
}

pub(crate) struct Desk {
    /// The opening chat retains ownership when it is no longer typing or watching.
    pub(crate) owner: std::sync::OnceLock<String>,
    /// The session whose page this one shows in a second size.
    pub(crate) beside: Option<String>,
    pub(crate) page: watch::Sender<OpenPage>,
    /// The connections to all pages that someone came to. They keep a page as it was: its size, its mark and its guard.
    pages: Mutex<Vec<Arc<CdpClient>>>,
    /// Held while one more is made, so that no page gets two.
    connecting: tokio::sync::Mutex<()>,
    pub(crate) asker: Arc<Asker>,
    control: watch::Sender<Held>,
    /// Goes up whenever a person uses, takes or gives back the page.
    revision: AtomicU64,
    /// When a view last wanted the page that another one has.
    wanted: watch::Sender<Option<Instant>>,
    views: AtomicU64,
    /// How many of those are open.
    watching: AtomicU64,
    times: Mutex<Times>,
    /// Files that people gave to the pages. They go when the session does.
    pub(crate) given: PathBuf,
    /// How the page looked before, to compare it with later.
    pub(crate) kept: Mutex<Option<Arc<Kept>>>,
    pub(crate) recorder: Mutex<Option<Recorder>>,
    pub(crate) recording: Arc<watch::Sender<Option<Progress>>>,
}

/// The session that has the page which opened another one.
pub(crate) fn opened_by(desks: &Desks, opener: &str) -> Option<Arc<Desk>> {
    let has_it = |desk: &&Arc<Desk>| desk.pages().iter().any(|page| page.target() == opener);
    desks.lock().expect("desks lock").values().find(has_it).cloned()
}

impl Drop for Desk {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.given); // most sessions have none
    }
}

#[derive(Default)]
struct Times {
    person: Option<Instant>,
    agent: Option<Instant>,
    /// The chat whose agent used the page last, also once it has let go of it.
    chat: Option<String>,
    /// When the view that has the page last said something.
    heard: Option<Instant>,
}

impl Desk {
    pub(crate) fn new(page: OpenPage, asker: Arc<Asker>, beside: Option<String>) -> Arc<Self> {
        let given = nb_core::nb_home_dir().join(GIVEN).join(nb_core::new_id("up"));
        Arc::new(Self {
            owner: Default::default(),
            beside,
            pages: Mutex::new(vec![page.cdp.clone()]),
            connecting: tokio::sync::Mutex::default(),
            page: watch::Sender::new(page),
            asker,
            control: watch::Sender::new(Held::NOBODY),
            revision: AtomicU64::default(),
            wanted: watch::Sender::default(),
            views: AtomicU64::default(),
            watching: AtomicU64::default(),
            times: Mutex::default(),
            given,
            kept: Mutex::default(),
            recorder: Mutex::default(),
            recording: Arc::default(),
        })
    }

    /// The session goes on in another browser, with this page alone.
    pub(crate) fn goes_on_in(&self, page: OpenPage) {
        *self.pages.lock().expect("pages lock") = vec![page.cdp.clone()];
        self.page.send_replace(page);
    }

    pub(crate) fn pages(&self) -> Vec<Arc<CdpClient>> {
        let mut pages = self.pages.lock().expect("pages lock");
        pages.retain(|page| !page.closed.load(Ordering::SeqCst));
        pages.clone()
    }

    /// `is_guarded` hears when Chrome has all that `guard_page` sent.
    pub(crate) async fn connection_to(
        &self,
        id: &str,
        headed: bool,
        look: &PageLook,
        is_guarded: Option<oneshot::Sender<()>>,
    ) -> Result<Arc<CdpClient>> {
        let known = || self.pages().into_iter().find(|page| page.target() == id);
        if let Some(known) = known() {
            return Ok(known);
        }
        let cdp = {
            let _one = self.connecting.lock().await;
            if let Some(known) = known() {
                return Ok(known);
            }
            let shown = self.page.borrow().cdp.clone();
            let place = shown.place.chrome.page(id);
            let cdp = CdpClient::connect(&place, shown.gate.clone(), shown.downloads.clone(), shown.by_hand.clone()).await?;
            let cdp = Arc::new(cdp);
            guard_page(&cdp, &self.asker).await;
            self.pages.lock().expect("pages lock").push(cdp.clone());
            cdp
        };
        if let Some(is_guarded) = is_guarded {
            page_url(&cdp).await?; // Chrome answers this itself, after it took what was sent before.
            let _ = is_guarded.send(());
            cdp.until_there().await; // Only then does it have an address.
        }
        prepare_page(&cdp, headed, look).await;
        Ok(cdp)
    }

    /// Whether its owner is in the middle of a password.
    pub(crate) async fn types_password(&self) -> bool {
        let half = {
            let shown = self.page.borrow();
            let by_hand = shown.cdp.by_hand.lock().expect("by hand lock");
            if by_hand.goes_on() {
                return true;
            }
            by_hand.half_typed()
        };
        let pages = self.pages();
        for field in half {
            if let Some(page) = pages.iter().find(|page| page.target() == field.page)
                && field.is_shown(page).await
            {
                return true;
            }
        }
        false
    }

    pub(crate) fn control(&self) -> watch::Receiver<Held> {
        let mut control = self.control.subscribe();
        control.mark_changed();
        control
    }

    pub(crate) fn last_chat(&self) -> Option<String> {
        self.times().chat.clone()
    }

    pub(crate) fn who(&self) -> Control {
        self.control.borrow().control.clone()
    }

    /// A number that goes up with everything a person does here: a click or a key, taking over, giving back. An agent
    /// that looked at the page under another number acts on what may be gone. Read it before the look, not after.
    pub(crate) fn control_revision(&self) -> u64 {
        self.revision.load(Ordering::SeqCst)
    }

    pub(crate) fn person_did_something(&self) {
        self.revision.fetch_add(1, Ordering::SeqCst);
    }

    fn times(&self) -> std::sync::MutexGuard<'_, Times> {
        self.times.lock().expect("desk times lock")
    }

    /// How much longer to leave the page to someone who just used it.
    pub(crate) fn person_is_busy(&self) -> Option<Duration> {
        self.times().person.and_then(|last| IN_THE_MIDDLE.checked_sub(last.elapsed()))
    }

    /// Waits until an agent may act and says that it does. Fails when the person had the page meanwhile, because
    /// what the agent wanted to do was meant for what the page showed before.
    pub(crate) async fn agent_turn(self: &Arc<Self>, actor: &Actor) -> Result<()> {
        let Some(agent) = &actor.agent else {
            self.person_did_something(); // with a button beside the page, such as "Back"
            return Ok(());
        };
        while let Some(rest) = self.person_is_busy() {
            tokio::time::sleep(rest).await;
        }
        // Whoever stops in the middle of a password would lose the page and their next keys.
        if self.who() != Control::Person && self.types_password().await {
            bail!(TYPES_PASSWORD);
        }
        let mut had_it = false;
        self.control.send_if_modified(|held| {
            had_it = held.control == Control::Person;
            let next = Control::Agent(agent.clone());
            let changes = !had_it && held.control != next;
            if changes {
                held.control = next;
            }
            changes
        });
        if had_it {
            let mut control = self.control.subscribe();
            let back = tokio::time::timeout(HAND_BACK, control.wait_for(|held| held.control != Control::Person)).await;
            bail!(if back.is_ok() { GAVE_BACK } else { HAS_IT });
        }
        self.asker.agent_works(&agent.chat, actor);
        self.times().chat = Some(agent.chat.clone());
        self.agent_acted();
        Ok(())
    }

    /// Waits until an agent may look: what someone types there would be taken out of the page first.
    pub(crate) async fn agent_looks(&self) -> Result<()> {
        while let Some(rest) = self.person_is_busy() {
            tokio::time::sleep(rest).await;
        }
        if self.who() == Control::Person {
            bail!(HAS_IT);
        }
        Ok(())
    }

    /// Whether nobody uses the page themselves right now.
    pub(crate) fn is_free(&self) -> bool {
        self.person_is_busy().is_none() && self.who() != Control::Person
    }

    /// Lets go of the page when the agent does nothing more for a while.
    pub(crate) fn agent_acted(self: &Arc<Self>) {
        let now = Instant::now();
        self.times().agent = Some(now);
        let desk = Arc::downgrade(self);
        tokio::spawn(async move {
            tokio::time::sleep(RESTS).await;
            if let Some(desk) = desk.upgrade().filter(|desk| desk.times().agent == Some(now)) {
                desk.agent_left(None);
            }
        });
    }

    /// The agent of this chat, or any, is done with the page.
    pub(crate) fn agent_left(&self, chat: Option<&str>) {
        if chat.is_some() {
            self.asker.agent.lock().expect("agent lock").take_if(|agent| Some(agent.as_str()) == chat);
        }
        self.control.send_if_modified(|held| {
            let left = matches!(&held.control, Control::Agent(agent) if chat.is_none_or(|chat| agent.chat == chat));
            if left {
                *held = Held::NOBODY;
            }
            left
        });
    }

    pub(crate) fn is_watched(&self) -> bool {
        self.watching.load(Ordering::Relaxed) > 0
    }

    pub(crate) fn viewer(self: &Arc<Self>) -> Viewer {
        self.watching.fetch_add(1, Ordering::Relaxed);
        Viewer { desk: self.clone(), id: self.views.fetch_add(1, Ordering::Relaxed) }
    }

    /// The view that has the page is gone. Agents go on after a while, unless it comes back or another one goes on.
    fn is_left(self: &Arc<Self>, when: impl FnOnce(&By) -> bool) {
        let now = Instant::now();
        let left = self.control.send_if_modified(|held| {
            let left = when(&held.by);
            if left {
                held.by = By::Left(now);
            }
            left
        });
        if !left {
            return;
        }
        let desk = Arc::downgrade(self);
        tokio::spawn(async move {
            tokio::time::sleep(LEFT).await;
            if let Some(desk) = desk.upgrade() {
                desk.is_given_back(|by| *by == By::Left(now));
            }
        });
    }

    /// Ends what a person has. Does nothing when `when` says no.
    fn is_given_back(&self, when: impl FnOnce(&By) -> bool) {
        self.control.send_if_modified(|held| {
            let ends = when(&held.by);
            if ends {
                self.person_did_something(); // before an agent that waits goes on
                *held = Held::NOBODY;
            }
            ends
        });
    }

    /// Asks the view that has the page for a sign of life, because another one wants the page.
    fn is_wanted(self: &Arc<Self>) {
        let By::View(has_it) = self.control.borrow().by else { return };
        let now = Instant::now();
        let asks = self.wanted.send_if_modified(|asked| {
            let asks = asked.is_none_or(|at| at.elapsed() > STILL_THERE);
            if asks {
                *asked = Some(now);
            }
            asks
        });
        if !asks {
            return;
        }
        let desk = Arc::downgrade(self);
        tokio::spawn(async move {
            tokio::time::sleep(STILL_THERE).await;
            if let Some(desk) = desk.upgrade().filter(|desk| desk.times().heard.is_none_or(|heard| heard < now)) {
                desk.is_left(|by| *by == By::View(has_it));
            }
        });
    }
}

/// One view of the page: a tab, a window or a phone. Only the one that took over uses the page or gives it back.
pub(crate) struct Viewer {
    desk: Arc<Desk>,
    pub(crate) id: u64,
}

impl Viewer {
    /// Whether what the person does here now reaches the page. While an agent has it, they would work against each
    /// other, and so would two people.
    pub(crate) fn acts(&self) -> bool {
        if !self.uses(false) {
            return false;
        }
        self.desk.times().person = Some(Instant::now());
        // What an agent sent may still be held back here, but never what a person sends.
        self.desk.page.borrow().cdp.gate.turn_off();
        true
    }

    /// Whether they may answer what the page asks. An agent waits for that, so it's no matter that it has the page.
    pub(crate) fn answers(&self) -> bool {
        self.uses(true)
    }

    fn uses(&self, beside_agent: bool) -> bool {
        let mut may = false;
        self.desk.control.send_if_modified(|held| {
            may = !held.elsewhere(self.id) && (beside_agent || !matches!(held.control, Control::Agent(_)));
            if may {
                self.desk.person_did_something();
            }
            let goes_on = may && matches!(held.by, By::Left(_));
            if goes_on {
                held.by = By::View(self.id);
            }
            goes_on
        });
        if !may {
            self.desk.is_wanted();
        }
        may
    }

    /// Fails while a person has the page in another view.
    pub(crate) fn take_over(&self) -> bool {
        let mut has_it = false;
        self.desk.control.send_if_modified(|held| {
            has_it = !held.elsewhere(self.id);
            let mine = Held { control: Control::Person, by: By::View(self.id) };
            let changes = has_it && *held != mine;
            if changes {
                self.desk.person_did_something();
                *held = mine;
            }
            changes
        });
        if has_it {
            self.desk.page.borrow().cdp.gate.turn_off();
        } else {
            self.desk.is_wanted();
        }
        has_it
    }

    /// The last key can still be on its way, so agents wait as long as after any other one.
    /// Fails while a person has the page in another view.
    pub(crate) fn give_back(&self) -> bool {
        if self.is_elsewhere() {
            self.desk.is_wanted();
            return false;
        }
        self.desk.page.borrow().cdp.by_hand.lock().expect("by hand lock").is_done();
        self.desk.is_given_back(|by| matches!(by, By::Left(_)) || *by == By::View(self.id));
        true
    }

    /// Whether a person has the page in another view.
    pub(crate) fn is_elsewhere(&self) -> bool {
        self.desk.control.borrow().elsewhere(self.id)
    }

    /// Changes when another view wants the page that this one may have.
    pub(crate) fn wanted(&self) -> watch::Receiver<Option<Instant>> {
        self.desk.wanted.subscribe()
    }

    /// The view said something, so it's still there.
    pub(crate) fn is_heard(&self) {
        if self.desk.control.borrow().by == By::View(self.id) {
            self.desk.times().heard = Some(Instant::now());
        }
    }
}

impl Drop for Viewer {
    fn drop(&mut self) {
        self.desk.watching.fetch_sub(1, Ordering::Relaxed);
        self.desk.is_left(|by| *by == By::View(self.id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::test_page;

    fn agent(chat: &str) -> Actor {
        Actor { agent: Some(Agent { chat: chat.into(), provider: "claude".into() }), ..Actor::default() }
    }

    #[tokio::test]
    async fn an_agent_waits_for_whoever_took_over_and_then_looks_again() {
        let desk = Desk::new(test_page().await, Asker::new("brw", "main", true, Arc::default()), None);
        let view = desk.viewer();
        desk.agent_turn(&agent("a")).await.unwrap();
        assert!(!view.acts(), "a click may not get in the agent's way");
        view.take_over();
        assert!(view.acts());
        desk.times().person = None;

        let waits = tokio::spawn({
            let desk = desk.clone();
            async move { desk.agent_turn(&agent("a")).await }
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!waits.is_finished(), "the person has the page");
        view.give_back();
        assert_eq!(waits.await.unwrap().unwrap_err().to_string(), GAVE_BACK);
        desk.agent_turn(&agent("a")).await.unwrap();
        assert!(matches!(desk.who(), Control::Agent(_)));
    }

    #[tokio::test]
    async fn only_the_agent_that_has_the_page_lets_go_of_it() {
        let desk = Desk::new(test_page().await, Asker::new("brw", "main", true, Arc::default()), None);
        desk.agent_turn(&agent("a")).await.unwrap();
        desk.agent_left(Some("b"));
        assert!(matches!(desk.who(), Control::Agent(_)));
        desk.agent_left(Some("a"));
        assert_eq!(desk.who(), Control::Nobody);

        let view = desk.viewer();
        view.take_over();
        desk.agent_left(None);
        assert_eq!(desk.who(), Control::Person, "a turn that ends doesn't take the page from the person");
        desk.agent_turn(&Actor::default()).await.unwrap();
        assert_eq!(desk.who(), Control::Person, "the person's own buttons don't change who has it");
    }

    #[tokio::test]
    async fn someone_who_types_is_not_interrupted() {
        let desk = Desk::new(test_page().await, Asker::new("brw", "main", true, Arc::default()), None);
        let view = desk.viewer();
        assert!(view.acts());
        let started = Instant::now();
        desk.times().person = Instant::now().checked_sub(IN_THE_MIDDLE - Duration::from_millis(120));
        assert!(!desk.is_free());
        desk.agent_looks().await.unwrap();
        assert!(started.elapsed() >= Duration::from_millis(100));
        desk.agent_turn(&agent("a")).await.unwrap();
        assert!(desk.is_free());
        desk.agent_left(None);
        view.take_over();
        assert!(view.acts());
        view.give_back();
        assert!(!desk.is_free(), "their last key can still be on its way");
    }

    #[tokio::test]
    async fn an_agent_does_not_look_at_a_page_that_someone_took_over() {
        let desk = Desk::new(test_page().await, Asker::new("brw", "main", true, Arc::default()), None);
        let view = desk.viewer();
        view.take_over();
        assert_eq!(desk.agent_looks().await.unwrap_err().to_string(), HAS_IT);
        view.give_back();
        desk.agent_looks().await.unwrap();
    }

    #[tokio::test]
    async fn only_the_view_that_took_over_uses_the_page_or_gives_it_back() {
        let desk = Desk::new(test_page().await, Asker::new("brw", "main", true, Arc::default()), None);
        let (mine, other) = (desk.viewer(), desk.viewer());
        assert!(mine.acts() && other.acts(), "nobody has it yet");
        assert!(mine.take_over() && mine.take_over());
        let before = desk.control_revision();
        assert!(!other.acts() && !other.answers() && !other.take_over() && !other.give_back());
        assert_eq!((desk.who(), desk.control_revision()), (Control::Person, before), "nothing of that did anything");
        assert!(mine.acts() && mine.answers() && mine.give_back());
        assert_eq!(desk.who(), Control::Nobody);

        assert!(other.take_over());
        assert!(!mine.give_back(), "what they had before gives them no right to it now");
        assert_eq!(desk.who(), Control::Person);
    }

    #[tokio::test]
    async fn everything_a_person_does_raises_the_revision_and_nothing_an_agent_does() {
        let desk = Desk::new(test_page().await, Asker::new("brw", "main", true, Arc::default()), None);
        let view = desk.viewer();
        let raises = |what: &str, does: &dyn Fn() -> bool| {
            let before = desk.control_revision();
            assert!(does(), "{what}");
            assert!(desk.control_revision() > before, "{what}");
        };
        raises("a click", &|| view.acts());
        raises("taking over", &|| view.take_over());
        raises("a key while they have it", &|| view.acts());
        raises("giving back", &|| view.give_back());
        let before = desk.control_revision();
        view.give_back();
        desk.times().person = None;
        desk.agent_turn(&agent("a")).await.unwrap();
        assert!(!view.acts());
        desk.agent_looks().await.unwrap();
        assert_eq!(desk.control_revision(), before);
        raises("an answer to what the page asks the agent", &|| view.answers());
        desk.agent_left(None);
        let before = desk.control_revision();
        desk.agent_turn(&Actor::default()).await.unwrap();
        assert!(desk.control_revision() > before, "a button beside the page");
    }

    #[tokio::test]
    async fn a_view_that_went_away_leaves_the_page_to_the_next_one_and_then_to_agents() {
        let desk = Desk::new(test_page().await, Asker::new("brw", "main", true, Arc::default()), None);
        let (mine, other) = (desk.viewer(), desk.viewer());
        mine.take_over();
        drop(mine);
        assert_eq!(desk.who(), Control::Person, "it can come back");
        let again = desk.viewer();
        assert!(again.acts() && !other.acts(), "it did");
        again.is_heard(); // the other one just asked for the page
        tokio::time::sleep(LEFT * 2).await;
        assert_eq!(desk.who(), Control::Person, "the time it was away is over");

        drop(again);
        let before = desk.control_revision();
        tokio::time::sleep(LEFT * 2).await;
        assert_eq!(desk.who(), Control::Nobody, "also while another one watches");
        assert!(desk.control_revision() > before);
    }

    #[tokio::test]
    async fn a_view_that_no_longer_answers_does_not_keep_the_page() {
        let desk = Desk::new(test_page().await, Asker::new("brw", "main", true, Arc::default()), None);
        let (mine, other) = (desk.viewer(), desk.viewer());
        let mut wanted = mine.wanted();
        mine.take_over();
        assert!(!other.take_over());
        assert!(wanted.has_changed().unwrap(), "the one that has it is asked for a sign of life");
        wanted.mark_unchanged();
        mine.is_heard();
        tokio::time::sleep(STILL_THERE * 2).await;
        assert!(!other.acts(), "it gave one");

        desk.wanted.send_replace(None);
        assert!(!other.take_over() && wanted.has_changed().unwrap());
        other.is_heard();
        tokio::time::sleep(STILL_THERE * 2).await;
        assert!(other.take_over() && !mine.acts());
    }
}
