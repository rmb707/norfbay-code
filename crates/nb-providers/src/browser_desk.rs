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
use std::sync::atomic::Ordering;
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
const LEFT: Duration = Duration::from_secs(60);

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
    /// The session whose page this one shows in a second size.
    pub(crate) beside: Option<String>,
    pub(crate) page: watch::Sender<OpenPage>,
    /// The connections to all pages that someone came to. They keep a page as it was: its size, its mark and its guard.
    pages: Mutex<Vec<Arc<CdpClient>>>,
    /// Held while one more is made, so that no page gets two.
    connecting: tokio::sync::Mutex<()>,
    pub(crate) asker: Arc<Asker>,
    control: watch::Sender<Control>,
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
    viewers: usize,
    /// When the last viewer left.
    empty: Option<Instant>,
}

impl Desk {
    pub(crate) fn new(page: OpenPage, asker: Arc<Asker>, beside: Option<String>) -> Arc<Self> {
        let given = nb_core::nb_home_dir().join(GIVEN).join(nb_core::new_id("up"));
        Arc::new(Self {
            beside,
            pages: Mutex::new(vec![page.cdp.clone()]),
            connecting: tokio::sync::Mutex::default(),
            page: watch::Sender::new(page),
            asker,
            control: watch::Sender::new(Control::Nobody),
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

    pub(crate) fn control(&self) -> watch::Receiver<Control> {
        let mut control = self.control.subscribe();
        control.mark_changed();
        control
    }

    pub(crate) fn last_chat(&self) -> Option<String> {
        self.times().chat.clone()
    }

    pub(crate) fn who(&self) -> Control {
        self.control.borrow().clone()
    }

    fn times(&self) -> std::sync::MutexGuard<'_, Times> {
        self.times.lock().expect("desk times lock")
    }

    /// How much longer to leave the page to someone who just used it.
    fn person_is_busy(&self) -> Option<Duration> {
        self.times().person.and_then(|last| IN_THE_MIDDLE.checked_sub(last.elapsed()))
    }

    /// Waits until an agent may act and says that it does. Fails when the person had the page meanwhile, because
    /// what the agent wanted to do was meant for what the page showed before.
    pub(crate) async fn agent_turn(self: &Arc<Self>, actor: &Actor) -> Result<()> {
        let Some(agent) = &actor.agent else { return Ok(()) };
        while let Some(rest) = self.person_is_busy() {
            tokio::time::sleep(rest).await;
        }
        // Whoever stops in the middle of a password would lose the page and their next keys.
        if self.who() != Control::Person && self.types_password().await {
            bail!(TYPES_PASSWORD);
        }
        let mut had_it = false;
        self.control.send_if_modified(|control| {
            had_it = *control == Control::Person;
            let next = Control::Agent(agent.clone());
            let changes = !had_it && *control != next;
            if changes {
                *control = next;
            }
            changes
        });
        if had_it {
            let mut control = self.control.subscribe();
            let back = tokio::time::timeout(HAND_BACK, control.wait_for(|control| *control != Control::Person)).await;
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
        self.change(Control::Nobody, |control| matches!(control, Control::Agent(agent) if chat.is_none_or(|chat| agent.chat == chat)));
    }

    pub(crate) fn take_over(&self) {
        self.change(Control::Person, |control| *control != Control::Person);
        self.page.borrow().cdp.gate.turn_off();
    }

    /// The last key can still be on its way, so agents wait as long as after any other one.
    pub(crate) fn give_back(&self) {
        self.page.borrow().cdp.by_hand.lock().expect("by hand lock").is_done();
        self.change(Control::Nobody, |control| *control == Control::Person);
    }

    fn change(&self, next: Control, when: impl FnOnce(&Control) -> bool) {
        self.control.send_if_modified(|control| {
            let changes = when(control);
            if changes {
                *control = next;
            }
            changes
        });
    }

    /// Whether what the person does now reaches the page. While an agent has it, they would work against each other.
    pub(crate) fn person_acts(&self) -> bool {
        if matches!(*self.control.borrow(), Control::Agent(_)) {
            return false;
        }
        self.times().person = Some(Instant::now());
        // What an agent sent may still be held back here, but never what a person sends.
        self.page.borrow().cdp.gate.turn_off();
        true
    }

    /// Counts someone who watches, until the returned value is dropped.
    pub(crate) fn viewer(self: &Arc<Self>) -> Viewer {
        self.times().viewers += 1;
        Viewer(self.clone())
    }
}

pub(crate) struct Viewer(Arc<Desk>);

impl Drop for Viewer {
    fn drop(&mut self) {
        let now = Instant::now();
        {
            let mut times = self.0.times();
            times.viewers -= 1;
            if times.viewers > 0 {
                return;
            }
            times.empty = Some(now);
        }
        if self.0.who() != Control::Person {
            return;
        }
        let desk = self.0.clone();
        tokio::spawn(async move {
            tokio::time::sleep(LEFT).await;
            let left = {
                let times = desk.times();
                times.viewers == 0 && times.empty == Some(now)
            };
            if left {
                desk.give_back();
            }
        });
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
        desk.agent_turn(&agent("a")).await.unwrap();
        assert!(!desk.person_acts(), "a click may not get in the agent's way");
        desk.take_over();
        assert!(desk.person_acts());
        desk.times().person = None;

        let waits = tokio::spawn({
            let desk = desk.clone();
            async move { desk.agent_turn(&agent("a")).await }
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!waits.is_finished(), "the person has the page");
        desk.give_back();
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

        desk.take_over();
        desk.agent_left(None);
        assert_eq!(desk.who(), Control::Person, "a turn that ends doesn't take the page from the person");
        desk.agent_turn(&Actor::default()).await.unwrap();
        assert_eq!(desk.who(), Control::Person, "the person's own buttons don't change who has it");
    }

    #[tokio::test]
    async fn someone_who_types_is_not_interrupted() {
        let desk = Desk::new(test_page().await, Asker::new("brw", "main", true, Arc::default()), None);
        assert!(desk.person_acts());
        let started = Instant::now();
        desk.times().person = Instant::now().checked_sub(IN_THE_MIDDLE - Duration::from_millis(120));
        assert!(!desk.is_free());
        desk.agent_looks().await.unwrap();
        assert!(started.elapsed() >= Duration::from_millis(100));
        desk.agent_turn(&agent("a")).await.unwrap();
        assert!(desk.is_free());
        desk.agent_left(None);
        desk.take_over();
        assert!(desk.person_acts());
        desk.give_back();
        assert!(!desk.is_free(), "their last key can still be on its way");
    }

    #[tokio::test]
    async fn an_agent_does_not_look_at_a_page_that_someone_took_over() {
        let desk = Desk::new(test_page().await, Asker::new("brw", "main", true, Arc::default()), None);
        desk.take_over();
        assert_eq!(desk.agent_looks().await.unwrap_err().to_string(), HAS_IT);
        desk.give_back();
        desk.agent_looks().await.unwrap();
    }
}
