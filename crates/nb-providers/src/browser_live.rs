//! A live picture of a browser page, with the mouse and keyboard of the person watching it.
//! Each viewer has its own connection to the page, so typing never waits for an agent's action.

use crate::browser::{BrowserController, message};
use crate::browser_by_hand::types_openly;
use crate::browser_desk::{Control, Desk, Held, OpenPage, Viewer};
use crate::browser_engine::Engine;
use crate::browser_notes::Spot;
use crate::browser_pipe::{Message, ToPage};
use crate::browser_places::without_password;
use crate::browser_sign_in::Ready;
use crate::tools::file_to_upload;
use anyhow::{Context, Result};
use base64::Engine as _;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::Instant;

/// What the person does. Positions are in the page's own pixels.
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LiveInput {
    Mouse {
        kind: MouseKind,
        x: f64,
        y: f64,
        button: String,
        buttons: u32,
        clicks: u32,
        modifiers: u32,
    },
    Wheel {
        x: f64,
        y: f64,
        dx: f64,
        dy: f64,
        modifiers: u32,
    },
    Key {
        down: bool,
        key: String,
        code: String,
        key_code: u32,
        text: Option<String>,
        modifiers: u32,
    },
    /// Text without keys: pasted, dictated or from an input method.
    Text {
        text: String,
    },
    /// The answer to a question the page asked with `confirm` or `prompt`.
    Answer {
        accept: bool,
        text: Option<String>,
    },
    /// Asks for the selected text, which comes back as a `copied` note.
    Copy,
    /// Asks what the dropdown at this place offers, which comes back as a `choices` note.
    /// Chrome shows its own list in a window that pictures of the page leave out.
    Choices {
        x: f64,
        y: f64,
    },
    Choose {
        x: f64,
        y: f64,
        index: usize,
    },
    /// The files the person chose for the field that asked for some.
    Files {
        paths: Vec<String>,
    },
    /// Asks what is under the pointer, which comes back as a `hover` note.
    Hover {
        x: f64,
        y: f64,
    },
    /// Asks what the pointer looks like here and where a click leads, which comes back as a `pointer` note.
    Pointer {
        x: f64,
        y: f64,
    },
    /// Stops what the page still loads.
    Stop,
    /// Asks for the link at this place, which comes back as a `link` note, to open it in another tab.
    Link {
        x: f64,
        y: f64,
    },
    /// Asks what the right-click just now was about, which comes back as a `menu` note. Chrome shows its own menu in a
    /// window that pictures of the page leave out.
    Menu {
        x: f64,
        y: f64,
    },
    /// Remembers what a note is about: the thing at a place, or what a box holds. Comes back as a `picked` note.
    Pick {
        id: String,
        spot: Spot,
    },
    /// Asks where the things that notes are about are now, which comes back as a `places` note.
    Places {
        notes: Vec<Value>,
    },
    /// Marks a text on the page and goes to the next place that has it, or the one before with -1. Empty ends it.
    Find {
        text: String,
        step: i32,
    },
    TakeOver,
    GiveBack,
    /// Yes to the `load_again` note: loads the page without what an agent's script left, also when that loses entries.
    LoadAgain,
    /// How many of the screen's own pixels the page fills. Sent first, and whenever that changes.
    View {
        width: u32,
    },
    /// The oldest unanswered picture is on screen. New ones wait for this, so a slow link never falls behind.
    Drawn,
    /// Silences or restores audio streamed from the page.
    Mute {
        muted: bool,
    },
}

/// What an input does to the page.
#[derive(PartialEq)]
enum Effect {
    /// Only asks, or is about the view itself.
    None,
    /// Moves the pointer, which a page can show but which starts nothing.
    Hovers,
    Acts,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseKind {
    Pressed,
    Moved,
    Released,
}

pub enum LiveEvent {
    /// A JPEG of the page.
    Picture(Vec<u8>),
    Note(Value),
}

impl LiveInput {
    fn effect(&self) -> Effect {
        match self {
            Self::Mouse { kind: MouseKind::Moved, buttons: 0, .. } => Effect::Hovers,
            Self::Mouse { .. }
            | Self::Wheel { .. }
            | Self::Key { .. }
            | Self::Text { .. }
            | Self::Choose { .. }
            | Self::Files { .. }
            | Self::Stop
            | Self::LoadAgain => Effect::Acts,
            _ => Effect::None,
        }
    }

    /// Whether the page may ask for a file because of this.
    fn presses(&self) -> bool {
        matches!(self, Self::Mouse { kind: MouseKind::Released, .. } | Self::Key { down: true, .. })
    }

    fn is_press(&self) -> bool {
        matches!(self, Self::Mouse { kind: MouseKind::Pressed, .. })
    }

    /// Whether they hear why nothing happens. Not for each key and each step of the wheel.
    fn expects_answer(&self) -> bool {
        self.is_press() || matches!(self, Self::TakeOver | Self::GiveBack | Self::Answer { .. })
    }

    /// Whether this can bring the field that they type into next, as Enter does in many forms.
    fn brings_fields(&self) -> bool {
        match self {
            Self::Mouse { kind: MouseKind::Released, .. } | Self::Answer { .. } => true,
            Self::Key { down: true, text, .. } => text.as_deref().is_none_or(|text| matches!(text, "\r" | " ")),
            _ => false,
        }
    }

    fn types(&self) -> bool {
        matches!(self, Self::Key { down: true, text: Some(_), .. } | Self::Text { .. })
    }

    /// What to run beside the page's own scripts.
    fn question(&self) -> Option<String> {
        Some(match self {
            Self::Hover { x, y } => format!("nb.hover({x}, {y})"),
            Self::Pointer { x, y } => format!("nb.pointer({x}, {y})"),
            Self::Link { x, y } => format!("nb.link({x}, {y})"),
            Self::Menu { x, y } => format!("nb.menu({x}, {y})"),
            Self::Pick { id, spot } => {
                let pick = match spot {
                    Spot::At { x, y } => format!("nb.pick({}, {x}, {y})", json!(id)),
                    Spot::Box(area) => format!("nb.pickBox({}, {})", json!(id), json!(area)),
                };
                format!("({{ type: 'picked', id: {}, about: {pick} }})", json!(id))
            }
            Self::Places { notes } => format!("nb.places({})", json!(notes)),
            Self::Find { text, step } => format!("nb.find({}, {step})", json!(text)),
            _ => return None,
        })
    }

    /// False when pointer input was aimed at a frame whose size no longer matches the page's current viewport.
    /// Releases are always delivered so a resize between press and release never leaves a button stuck down.
    fn matches_viewport(&self, shown: Option<(f64, f64)>, actual: Option<(u32, u32)>) -> bool {
        let stale_sensitive = matches!(
            self,
            Self::Mouse { kind: MouseKind::Pressed, .. } | Self::Mouse { kind: MouseKind::Moved, buttons: 0, .. } | Self::Wheel { .. }
        );
        if !stale_sensitive {
            return true;
        }
        match (shown, actual) {
            (Some((sw, sh)), Some((aw, ah))) => (sw - aw as f64).abs() <= 1.0 && (sh - ah as f64).abs() <= 1.0,
            _ => true,
        }
    }

    /// The DevTools command for this input, or `None` when it is not for the page or takes more than one.
    fn command(self) -> Option<(&'static str, Value)> {
        Some(match self {
            Self::Mouse { kind, x, y, button, buttons, clicks, modifiers } => {
                let kind = match kind {
                    MouseKind::Pressed => "mousePressed",
                    MouseKind::Moved => "mouseMoved",
                    MouseKind::Released => "mouseReleased",
                };
                (
                    "Input.dispatchMouseEvent",
                    json!({ "type": kind, "x": x, "y": y, "button": button, "buttons": buttons, "clickCount": clicks, "modifiers": modifiers }),
                )
            }
            Self::Wheel { x, y, dx, dy, modifiers } => (
                "Input.dispatchMouseEvent",
                json!({ "type": "mouseWheel", "x": x, "y": y, "deltaX": dx, "deltaY": dy, "modifiers": modifiers }),
            ),
            Self::Key { down, key, code, key_code, text, modifiers } => {
                let mut press = json!({ "key": key, "code": code, "windowsVirtualKeyCode": key_code, "modifiers": modifiers });
                press["type"] = json!(match (down, &text) {
                    (true, Some(_)) => "keyDown",
                    (true, None) => "rawKeyDown",
                    (false, _) => "keyUp",
                });
                // The person's computer and the browser's may differ (Cmd or Ctrl), so name the edit itself.
                let edit = match key.to_ascii_lowercase().as_str() {
                    "a" => Some("selectAll"),
                    "z" if modifiers & SHIFT != 0 => Some("redo"),
                    "z" => Some("undo"),
                    _ => None,
                };
                if let Some(edit) = edit.filter(|_| down && modifiers & (CONTROL | META) != 0) {
                    press["commands"] = json!([edit]);
                }
                if let Some(text) = text.filter(|_| down) {
                    press["text"] = json!(text);
                }
                ("Input.dispatchKeyEvent", press)
            }
            Self::Text { text } => ("Input.insertText", json!({ "text": text })),
            Self::Stop => ("Page.stopLoading", json!({})),
            Self::Copy => ("Runtime.evaluate", json!({ "expression": SELECTED_TEXT, "returnByValue": true })),
            Self::Choices { x, y } => {
                ("Runtime.evaluate", json!({ "expression": format!("({CHOICES})({x}, {y})"), "returnByValue": true }))
            }
            Self::Choose { x, y, index } => ("Runtime.evaluate", json!({ "expression": format!("({CHOOSE})({x}, {y}, {index})") })),
            _ => return None,
        })
    }
}

const CHOICES: &str = r#"(x, y) => {
  const list = document.elementFromPoint(x, y)?.closest("select:not(:disabled)");
  if (!list || list.multiple || list.size > 1) return null;
  const { left, bottom, width } = list.getBoundingClientRect();
  const options = Array.from(list.options, ({ label, disabled }) => ({ label, disabled }));
  return { type: "choices", x, y, left, bottom, width, selected: list.selectedIndex, options };
}"#;
const CHOOSE: &str = r#"(x, y, index) => {
  const list = document.elementFromPoint(x, y)?.closest("select");
  if (!list || list.selectedIndex === index) return;
  list.selectedIndex = index;
  for (const type of ["input", "change"]) list.dispatchEvent(new Event(type, { bubbles: true }));
}"#;
const SELECTED_TEXT: &str = r#"(() => {
  const field = document.activeElement;
  const inField = field && typeof field.selectionStart === "number" && field.type !== "password";
  const text = inField ? field.value.slice(field.selectionStart, field.selectionEnd) : String(getSelection());
  return { type: "copied", text };
})()"#;

const CONTROL: u32 = 2;
const META: u32 = 4;
const SHIFT: u32 = 8;

const ELSEWHERE: &str = "This page was taken over in another window or on another device. Give it back there first";
const STOPPED: &str = "The browser stopped, or its window was closed.";

/// What `browser_page.js` is part of, beside the page's own scripts.
pub(crate) const PAGE_JS: &str = include_str!("browser_page.js");

/// Pictures on their way to the viewer. Three in flight lets 60 fps scrolling and video pipeline without waiting an RTT per frame.
const ON_THE_WAY: u32 = 3;
/// How long the person waits for a page that is loaded again before they type in it.
const READY_WITHIN: Duration = Duration::from_secs(20);
pub(crate) const LOADED_AGAIN: &str =
    "The page was loaded again, so that no agent's script can read what you type. Click the field and type it there.";
pub(crate) const LOADED_AFTER_NO: &str =
    "The page was loaded again, because an agent's script still ran in it after your no. Go on from here.";
/// How long a page counts as looked at while someone types in it. It can change by itself.
const LOOKED_AT: Duration = Duration::from_secs(1);
/// A page that didn't change for this long gets one picture in full sharpness.
const STILL: Duration = Duration::from_millis(140);
/// Chrome sends the first picture of a page long before this.
const DRAWS_WITHIN: Duration = Duration::from_millis(250);
/// A page asks for a file right after a click, if at all. In a window of its own, the usual dialog opens at other times.
const ASKS_FOR_FILE: Duration = Duration::from_secs(3);
/// How long a click waits until Chrome would tell of that. The click takes a faster way to a busy page.
const HEARS_WITHIN: Duration = Duration::from_secs(2);

// Which of the calls an answer belongs to. The answers to all others are finished notes, or nothing.
const WORLD: u32 = 1;
const HEARS_OF_FILES: u32 = 2;

/// How many questions wait for a page that can't answer yet.
const MOST_EARLY: usize = 16;

fn call(id: u32, method: &str, params: Value) -> Message {
    Message(json!({ "id": id, "method": method, "params": params }))
}

fn start_screencast(view: u32) -> Message {
    message(
        None,
        "Page.startScreencast",
        json!({ "format": "jpeg", "quality": 60, "maxWidth": view, "maxHeight": view * 4, "maxFramesInFlight": ON_THE_WAY }),
    )
}

/// Validates a `Media.audioFrame` CDP event and wraps it as a live audio note for the viewer.
fn audio_note(params: &Value) -> Option<Value> {
    let data = params["data"].as_str().filter(|data| !data.is_empty())?;
    let sample_rate = params["sampleRate"]
        .as_u64()
        .or_else(|| params["sampleRate"].as_f64().filter(|rate| rate.is_finite() && *rate > 0.0).map(|rate| rate.round() as u64))
        .filter(|rate| *rate > 0)?;
    let channels = params["channels"]
        .as_u64()
        .or_else(|| params["channels"].as_f64().filter(|ch| ch.is_finite() && *ch >= 1.0).map(|ch| ch.round() as u64))
        .filter(|ch| (1..=8).contains(ch))?;
    let timestamp = params["timestamp"].as_f64().filter(|ts| ts.is_finite()).unwrap_or(0.0);
    Some(json!({ "type": "audio", "data": data, "sampleRate": sample_rate, "channels": channels, "timestamp": timestamp }))
}

/// Tracks whether `Media.startAudioStream` is active on an NB Browser CDP session.
struct AudioStream {
    engine: Engine,
    active: bool,
}

impl AudioStream {
    fn new(engine: Engine) -> Self {
        Self { engine, active: false }
    }

    fn sync(&mut self, muted: bool) -> Option<&'static str> {
        if self.engine != Engine::NbBrowser {
            return None;
        }
        let want = !muted;
        if want == self.active {
            return None;
        }
        self.active = want;
        Some(if want { "Media.startAudioStream" } else { "Media.stopAudioStream" })
    }

    fn stop(&mut self) -> Option<&'static str> {
        self.active.then(|| {
            self.active = false;
            "Media.stopAudioStream"
        })
    }
}

/// Holds a live CDP page connection and stops NB Browser audio streaming cleanly before detaching on drop.
struct LivePage {
    to_page: ToPage,
    audio: AudioStream,
}

impl LivePage {
    fn send(&self, msg: Message) -> Result<()> {
        self.to_page.send(msg).context(STOPPED)
    }

    fn sync_audio(&mut self, muted: bool) -> Result<()> {
        if let Some(method) = self.audio.sync(muted) {
            self.send(message(None, method, json!({})))?;
        }
        Ok(())
    }
}

impl Drop for LivePage {
    fn drop(&mut self) {
        if let Some(method) = self.audio.stop() {
            let _ = self.to_page.send(message(None, method, json!({})));
        }
    }
}

/// When to send which picture.
#[derive(Default)]
struct Pictures {
    /// The viewer's width in the pixels of its screen.
    view: u32,
    /// The page's size in its own pixels.
    size: Option<(f64, f64)>,
    /// How far the page is scrolled.
    scrolled: (f64, f64),
    undrawn: u32,
    /// The newest picture, while the viewer is busy, and Chrome's name for it.
    waiting: Option<(String, Value)>,
    last: u64,
    still_at: Option<Instant>,
    /// When a page without a picture is asked for one again. Chrome forgets the first time if it is just then on its way from
    /// one page to the next, and the page would stay empty for good.
    blank_until: Option<Instant>,
    /// A sharp picture was asked for, and the page has not changed since.
    sharp: bool,
}

impl Pictures {
    /// Whether the page looks different. Chrome also sends the same picture again, for example after a sharp one.
    fn is_new(&mut self, data: &str) -> bool {
        let mut hasher = DefaultHasher::new();
        data.hash(&mut hasher);
        let now = hasher.finish();
        let new = std::mem::replace(&mut self.last, now) != now;
        if new {
            self.sharp = false;
            self.still_at = Some(Instant::now() + STILL);
        }
        new
    }

    /// Decides whether to send a newly arrived screencast frame now or hold only the newest waiting frame while the viewer catches up.
    /// Returns `(send_now, ack_session_id)`.
    fn receive(&mut self, data: &str, session_id: Value) -> (bool, Option<Value>) {
        if !self.is_new(data) {
            return (false, Some(session_id));
        }
        if self.undrawn < ON_THE_WAY {
            self.undrawn += 1;
            return (true, Some(session_id));
        }
        // Only the newest one waits; any stale waiting frame is dropped and acked immediately.
        let stale = self.waiting.replace((data.into(), session_id)).map(|(_, name)| name);
        (false, stale)
    }

    /// Marks one in-flight picture drawn and returns the newest waiting picture, if any, to send and ack next.
    fn on_drawn(&mut self) -> Option<(String, Value)> {
        self.undrawn = self.undrawn.saturating_sub(1);
        let next = self.waiting.take()?;
        self.undrawn += 1;
        Some(next)
    }

    /// What to ask Chrome for. A page without a size of its own is in a real window, which Chrome would resize for a
    /// moment to draw only a part.
    fn sharp_picture(&mut self, sized: bool) -> Option<Value> {
        self.still_at = None;
        if self.undrawn > 0 || self.waiting.is_some() {
            self.still_at = Some(Instant::now() + STILL);
            return None;
        }
        let (width, height) = self.size?;
        self.sharp = true;
        let scale = (f64::from(self.view) / width).clamp(0.2, 3.0);
        // Chrome counts from the top of the document, not of what is in view.
        let clip = json!({ "x": self.scrolled.0, "y": self.scrolled.1, "width": width, "height": height, "scale": scale });
        let mut ask = json!({ "format": "jpeg", "quality": 90, "optimizeForSpeed": true });
        if sized {
            ask["clip"] = clip;
        }
        Some(ask)
    }
}

/// Whether the person has to say if the page is loaded again before they type a password, or before anything they do in it
/// is sent.
fn asks_to_load(asks: bool, is_closed: bool) -> LiveEvent {
    LiveEvent::Note(json!({ "type": "load_again", "asks": asks, "closed": is_closed }))
}

/// Who has the page. `yours` says whether this view may use it and give it back while a person has it.
fn control_note(held: &Held, view: u64) -> Value {
    let mut note = json!(held.control);
    note["type"] = json!("control");
    if held.control == Control::Person {
        note["yours"] = json!(!held.elsewhere(view));
    }
    note
}

fn picture(data: &str) -> Result<LiveEvent> {
    Ok(LiveEvent::Picture(base64::engine::general_purpose::STANDARD.decode(data)?))
}

impl BrowserController {
    /// Shows a session's page and passes input on, until it or the viewer goes away.
    pub async fn watch_page(
        &self,
        session_id: &str,
        input: mpsc::UnboundedReceiver<LiveInput>,
        output: mpsc::Sender<LiveEvent>,
    ) -> Result<()> {
        let mut input = Inputs { arrives: input, kept: VecDeque::new() };
        let desk = self.desk(session_id)?;
        let viewer = desk.viewer();
        let mut page = desk.page.subscribe();
        let mut view = 0;
        let mut muted = false;
        loop {
            let shown = page.borrow_and_update().clone();
            tokio::select! {
                // A link opened another page, or this one closed and an older one is shown.
                Ok(()) = page.changed() => {}
                ended = watch_one(self, &desk, &viewer, &shown, &mut view, &mut muted, &mut input, &output) => return ended,
            }
        }
    }
}

/// What the person does, in its order.
struct Inputs {
    arrives: mpsc::UnboundedReceiver<LiveInput>,
    /// What arrived while the page was loaded again and is not for the page, or waits until Chrome is ready for it.
    kept: VecDeque<LiveInput>,
}

impl Inputs {
    async fn next(&mut self) -> Option<LiveInput> {
        match self.kept.pop_front() {
            Some(kept) => Some(kept),
            None => self.arrives.recv().await,
        }
    }

    /// Drops the clicks and keys that arrived meanwhile: they were meant for what the page showed before.
    fn drop_acts(&mut self) {
        let arrived = std::iter::from_fn(|| self.arrives.try_recv().ok());
        self.kept.extend(arrived.filter(|one| one.effect() != Effect::Acts));
    }
}

async fn watch_one(
    browser: &BrowserController,
    desk: &Arc<Desk>,
    viewer: &Viewer,
    page: &OpenPage,
    view: &mut u32,
    muted: &mut bool,
    input: &mut Inputs,
    output: &mpsc::Sender<LiveEvent>,
) -> Result<()> {
    let mut watching = page.cdp.watching();
    let mut control = desk.control();
    let mut wanted = viewer.wanted();
    let mut downloads = page.cdp.downloads.all.subscribe();
    downloads.mark_changed();
    let mut problems = page.cdp.problems.subscribe();
    let mut recording = desk.recording.subscribe();
    recording.mark_changed();
    let mut crashed = page.cdp.crashed.subscribe();
    crashed.mark_changed();
    let main_frame = page.cdp.target();
    let (to_page, mut from_page) = page.cdp.place.connect().await.context(STOPPED)?;
    let mut to_page = LivePage { to_page, audio: AudioStream::new(page.cdp.place.chrome.engine) };
    let world = || call(WORLD, "Page.createIsolatedWorld", json!({ "frameId": main_frame, "worldName": "nb-live" }));
    for next in [
        message(None, "Page.enable", json!({})),
        // Chrome draws nothing for a tab in the background. This keeps the page drawing without bringing its window forward.
        message(None, "Emulation.setFocusEmulationEnabled", json!({ "enabled": true })),
        world(),
    ] {
        to_page.send(next)?;
    }
    // Opt into NB Browser's PCM audio stream; older engines that lack the method return -32601 which is ignored.
    to_page.sync_audio(*muted)?;
    let mut pictures = Pictures { view: *view, ..Pictures::default() };
    if *view > 0 {
        to_page.send(start_screencast(*view))?;
        pictures.blank_until = Some(Instant::now() + DRAWS_WITHIN);
    }
    let (arrived, mut sharp) = mpsc::unbounded_channel();
    let mut context = None;
    // What was asked before the page can answer. Nobody clicks a second time to find out.
    let mut early: Vec<String> = Vec::new();
    let mut asked_for_file = None;
    let mut may_ask_until: Option<Instant> = None;
    let mut waits_until: Option<Instant> = None;
    // When the page was last looked at for a field that hides what is typed.
    let mut looked_at: Option<Instant> = None;
    // After it was loaded again, nothing is typed until they click where it goes.
    let mut is_ready = true;
    // It should be loaded again, which would lose what is filled in. The page before this one can have asked too.
    let mut asks = false;
    output.send(asks_to_load(false, false)).await?;
    loop {
        tokio::select! {
            action = input.next(), if waits_until.is_none() => {
                let Some(action) = action else { return Ok(()) };
                viewer.is_heard();
                let takes_over = matches!(action, LiveInput::TakeOver);
                let goes_on = match &action {
                    LiveInput::TakeOver => viewer.take_over(),
                    LiveInput::GiveBack => viewer.give_back(),
                    LiveInput::Answer { .. } => viewer.answers(),
                    // It scrolls the page.
                    LiveInput::Find { .. } => !viewer.is_elsewhere(),
                    action => match action.effect() {
                        Effect::Acts => viewer.acts(),
                        Effect::Hovers => !viewer.is_elsewhere() && !matches!(desk.who(), Control::Agent(_)),
                        Effect::None => true,
                    },
                };
                if !goes_on {
                    if action.expects_answer() && viewer.is_elsewhere() {
                        output.send(LiveEvent::Note(json!({ "type": "failed", "message": ELSEWHERE }))).await?;
                    }
                    continue;
                }
                if takes_over || action.effect() == Effect::Acts {
                    page.cdp.gate.until_off().await;
                }
                if takes_over {
                    looked_at = None;
                }
                is_ready |= action.is_press();
                if action.types() && !is_ready {
                    continue;
                }
                let agrees = matches!(action, LiveInput::LoadAgain);
                let is_due = looked_at.is_none_or(|at| at.elapsed() > LOOKED_AT);
                if agrees || (takes_over || action.is_press() || action.types()) && is_due {
                    let is_closed = page.cdp.gate.is_closed();
                    let prepares = browser.prepare_for_owner(&desk.asker.session_id, &page.cdp, agrees);
                    let prepared = tokio::time::timeout(READY_WITHIN, prepares).await.context("The page does not answer. Try again").flatten();
                    let (asks_now, problem) = match prepared {
                        Ok(Ready::Yes) => (false, None),
                        Ok(Ready::Asks) => (true, None),
                        Ok(Ready::LoadedAgain) => (false, Some(if is_closed { LOADED_AFTER_NO } else { LOADED_AGAIN }.into())),
                        Err(e) => (asks, Some(e.to_string())),
                    };
                    // Nothing happens at their clicks then, so they hear it at each.
                    if std::mem::replace(&mut asks, asks_now) != asks_now || (asks_now && is_closed) {
                        output.send(asks_to_load(asks_now, is_closed)).await?;
                    }
                    looked_at = Some(Instant::now());
                    if let Some(problem) = problem {
                        is_ready = false;
                        input.drop_acts();
                        output.send(LiveEvent::Note(json!({ "type": "failed", "message": problem }))).await?;
                        continue;
                    }
                    // Someone else can have taken over while the page got ready.
                    if action.effect() == Effect::Acts && !viewer.acts() {
                        continue;
                    }
                }
                if asks && action.types() && !types_openly(&page.cdp).await {
                    output.send(asks_to_load(true, page.cdp.gate.is_closed())).await?;
                    continue;
                }
                if action.presses() {
                    let hears = may_ask_until.replace(Instant::now() + ASKS_FOR_FILE).is_some();
                    if !hears {
                        to_page.send(call(HEARS_OF_FILES, "Page.setInterceptFileChooserDialog", json!({ "enabled": true })))?;
                        waits_until = Some(Instant::now() + HEARS_WITHIN);
                        input.kept.push_front(action);
                        continue;
                    }
                    desk.asker.owner_clicks();
                }
                if let Some(question) = action.question() {
                    match context {
                        Some(context) => to_page.send(ask(context, &question))?,
                        None if !matches!(action, LiveInput::Hover { .. }) && early.len() < MOST_EARLY => early.push(question),
                        None => {}
                    }
                    continue;
                }
                if action.brings_fields() {
                    looked_at = None;
                }
                match action {
                    // Chrome lets only a connection that saw the question open answer it, and this one may be newer.
                    LiveInput::Answer { accept, text } => watching.answer(accept, &text.unwrap_or_default()),
                    LiveInput::GiveBack => {
                        if std::mem::take(&mut asks) {
                            output.send(asks_to_load(false, false)).await?;
                        }
                    }
                    LiveInput::Files { paths } => {
                        let paths: Result<Vec<_>, _> = paths.iter().map(|path| file_to_upload(None, path)).collect();
                        let paths = match paths {
                            Ok(paths) => paths,
                            Err(problem) => {
                                output.send(LiveEvent::Note(json!({ "type": "failed", "message": problem }))).await?;
                                continue;
                            }
                        };
                        if let Some(field) = asked_for_file.take() {
                            to_page.send(message(None, "DOM.setFileInputFiles", json!({ "files": paths, "backendNodeId": field })))?;
                        }
                    }
                    LiveInput::View { width } => {
                        let width = width.clamp(100, 3840);
                        if std::mem::replace(view, width) != width {
                            pictures.view = width;
                            to_page.send(start_screencast(width))?;
                            pictures.blank_until = Some(Instant::now() + DRAWS_WITHIN);
                        }
                    }
                    LiveInput::Drawn => {
                        if let Some((data, name)) = pictures.on_drawn() {
                            output.send(picture(&data)?).await?;
                            to_page.send(message(None, "Page.screencastFrameAck", json!({ "sessionId": name })))?;
                        }
                    }
                    LiveInput::Mute { muted: next } => {
                        *muted = next;
                        to_page.sync_audio(*muted)?;
                    }
                    action => {
                        if action.matches_viewport(pictures.size, page.cdp.size())
                            && let Some((method, params)) = action.command()
                        {
                            to_page.send(message(None, method, params))?;
                        }
                    }
                }
            }
            Ok(()) = watching.question.changed() => {
                let question = watching.question.borrow_and_update().clone();
                output.send(LiveEvent::Note(question.unwrap_or_else(|| json!({ "type": "answered" })))).await?;
            }
            Ok(()) = control.changed() => {
                let note = control_note(&control.borrow_and_update(), viewer.id);
                output.send(LiveEvent::Note(note)).await?;
            }
            // Another view wants the page. Its owner's screen says "drawn" to a picture, if it's still there.
            Ok(()) = wanted.changed() => pictures.still_at = Some(Instant::now()),
            Ok(()) = downloads.changed() => {
                let note = json!({ "type": "downloads", "files": *downloads.borrow_and_update() });
                output.send(LiveEvent::Note(note)).await?;
            }
            Ok(()) = recording.changed() => {
                let progress = *recording.borrow_and_update();
                let about = progress.map(|now| json!({ "seconds": now.started.elapsed().as_secs(), "steps": now.steps, "over": now.over }));
                output.send(LiveEvent::Note(json!({ "type": "recording", "now": about }))).await?;
            }
            Ok(()) = crashed.changed() => {
                let note = json!({ "type": "crashed", "crashed": *crashed.borrow_and_update() });
                output.send(LiveEvent::Note(note)).await?;
            }
            Ok(()) = problems.changed() => {
                problems.mark_unchanged();
                let (errors, failed_requests) = page.cdp.mistakes().await;
                output.send(LiveEvent::Note(json!({ "type": "problems", "count": errors.len() + failed_requests.len() }))).await?;
            }
            () = tokio::time::sleep_until(pictures.still_at.unwrap_or_else(Instant::now)), if pictures.still_at.is_some() => {
                if let Some(ask) = pictures.sharp_picture(page.cdp.size().is_some()) {
                    // Another connection doesn't know the size this one gave the page, and would change it.
                    let (cdp, arrived) = (page.cdp.clone(), arrived.clone());
                    tokio::spawn(async move {
                        if let Ok(data) = cdp.picture(ask).await {
                            let _ = arrived.send(data);
                        }
                    });
                }
            }
            () = tokio::time::sleep_until(pictures.blank_until.unwrap_or_else(Instant::now)), if pictures.blank_until.is_some() => {
                pictures.blank_until = None;
                to_page.send(start_screencast(*view))?;
            }
            Some(data) = sharp.recv() => {
                if pictures.sharp {
                    output.send(picture(&data)?).await?;
                    pictures.undrawn += 1;
                }
            }
            () = tokio::time::sleep_until(waits_until.unwrap_or_else(Instant::now)), if waits_until.is_some() => waits_until = None,
            () = tokio::time::sleep_until(may_ask_until.unwrap_or_else(Instant::now)), if may_ask_until.is_some() => {
                may_ask_until = None;
                to_page.send(message(None, "Page.setInterceptFileChooserDialog", json!({ "enabled": false })))?;
            }
            text = from_page.recv() => {
                let Some(text) = text else { return Ok(()) };
                let event: Value = serde_json::from_str(&text)?;
                let params = &event["params"];
                let on_main_frame = params["frameId"] == main_frame;
                if matches!(event["method"].as_str(), Some("Page.frameNavigated" | "Page.navigatedWithinDocument")) {
                    looked_at = None;
                }
                if asks && event["method"] == "Page.frameNavigated" && params["frame"]["id"] == main_frame {
                    asks = false;
                    output.send(asks_to_load(false, false)).await?;
                }
                let note = match event["method"].as_str() {
                    Some("Page.screencastFrame") => {
                        pictures.blank_until = None;
                        let about = |name: &str| params["metadata"][name].as_f64().unwrap_or(0.0);
                        let size = (about("deviceWidth"), about("deviceHeight"));
                        // Chrome gives the page another size while it draws a part of it. Nobody should see that.
                        if page.cdp.size().is_some_and(|own| own != (size.0.round() as u32, size.1.round() as u32)) {
                            to_page.send(message(None, "Page.screencastFrameAck", json!({ "sessionId": params["sessionId"] })))?;
                            continue;
                        }
                        pictures.scrolled = (about("scrollOffsetX"), about("scrollOffsetY"));
                        if size.0 > 0.0 && pictures.size.replace(size) != Some(size) {
                            output.send(LiveEvent::Note(json!({ "type": "size", "width": size.0, "height": size.1 }))).await?;
                        }
                        let data = params["data"].as_str().unwrap_or_default();
                        let (send_now, done) = pictures.receive(data, params["sessionId"].clone());
                        if send_now {
                            output.send(picture(data)?).await?;
                        }
                        if let Some(name) = done {
                            to_page.send(message(None, "Page.screencastFrameAck", json!({ "sessionId": name })))?;
                        }
                        continue;
                    }
                    Some("Media.audioFrame") => {
                        if *muted {
                            continue;
                        }
                        let Some(note) = audio_note(params) else { continue };
                        note
                    }
                    Some("Page.frameNavigated") if params["frame"]["id"] == main_frame => {
                        context = None;
                        early.clear(); // It was about the page before.
                        to_page.send(world())?;
                        if *view > 0 {
                            pictures.blank_until = Some(Instant::now() + DRAWS_WITHIN);
                        }
                        went_to(&params["frame"]["url"])
                    }
                    Some("Page.navigatedWithinDocument") if on_main_frame => went_to(&params["url"]),
                    Some("Page.frameStartedLoading") if on_main_frame => json!({ "type": "loading", "loading": true }),
                    Some("Page.frameStoppedLoading") if on_main_frame => json!({ "type": "loading", "loading": false }),
                    // An agent's own upload also shows up here.
                    Some("Page.fileChooserOpened") if !matches!(desk.who(), Control::Agent(_)) => {
                        asked_for_file = Some(params["backendNodeId"].clone());
                        json!({ "type": "files_wanted", "several": params["mode"] == "selectMultiple" })
                    }
                    None if event["id"] == HEARS_OF_FILES => {
                        waits_until = None;
                        continue;
                    }
                    None if event["id"] == WORLD => {
                        context = event["result"]["executionContextId"].as_i64();
                        if let Some(context) = context {
                            to_page.send(message(None, "Runtime.evaluate", json!({ "expression": PAGE_JS, "contextId": context })))?;
                            for question in early.drain(..) {
                                to_page.send(ask(context, &question))?;
                            }
                        }
                        continue;
                    }
                    None if event["result"]["result"]["value"].is_object() => event["result"]["result"]["value"].clone(),
                    _ => continue,
                };
                output.send(LiveEvent::Note(note)).await?;
            }
        }
    }
}

/// Asks what `PAGE_JS` knows about the page.
fn ask(context: i64, question: &str) -> Message {
    let params = json!({ "expression": question, "contextId": context, "returnByValue": true, "awaitPromise": true });
    message(None, "Runtime.evaluate", params)
}

/// Where the page is now.
fn went_to(url: &Value) -> Value {
    json!({ "type": "address", "url": without_password(url.as_str().unwrap_or_default()) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(input: &str) -> (&'static str, Value) {
        serde_json::from_str::<LiveInput>(input).expect("a known input").command().expect("a command")
    }

    #[tokio::test]
    async fn what_was_meant_for_the_page_before_is_dropped_and_nothing_else() {
        let (sends, arrives) = mpsc::unbounded_channel();
        let mut inputs = Inputs { arrives, kept: VecDeque::new() };
        for input in [
            r#"{ "type": "text", "text": "test pass 1" }"#,
            r#"{ "type": "mouse", "kind": "pressed", "x": 1, "y": 1, "button": "left", "buttons": 1, "clicks": 1, "modifiers": 0 }"#,
            r#"{ "type": "give_back" }"#,
        ] {
            sends.send(serde_json::from_str(input).expect("a known input")).unwrap();
        }
        inputs.drop_acts();
        sends.send(LiveInput::Drawn).unwrap();
        assert!(matches!(inputs.next().await, Some(LiveInput::GiveBack)));
        assert!(matches!(inputs.next().await, Some(LiveInput::Drawn)));
    }

    #[test]
    fn keys_type_and_edit_the_same_on_every_computer() {
        let (method, typed) = command(r#"{"type":"key","down":true,"key":"a","code":"KeyA","key_code":65,"text":"a","modifiers":0}"#);
        assert_eq!((method, &typed["type"], &typed["text"]), ("Input.dispatchKeyEvent", &json!("keyDown"), &json!("a")));
        assert!(typed.get("commands").is_none(), "a plain letter must not select everything");

        for modifier in [CONTROL, META] {
            let (_, all) =
                command(&format!(r#"{{"type":"key","down":true,"key":"a","code":"KeyA","key_code":65,"modifiers":{modifier}}}"#));
            assert_eq!((&all["type"], &all["commands"]), (&json!("rawKeyDown"), &json!(["selectAll"])));
        }
        let (_, up) = command(r#"{"type":"key","down":false,"key":"a","code":"KeyA","key_code":65,"text":"a","modifiers":2}"#);
        assert_eq!(up["type"], "keyUp");
        assert!(up.get("text").is_none() && up.get("commands").is_none(), "letting go must not type again");
    }

    #[test]
    fn only_known_input_reaches_the_page() {
        assert!(serde_json::from_str::<LiveInput>(r#"{"type":"command","method":"Browser.close"}"#).is_err());
        assert!(serde_json::from_str::<LiveInput>(r#"{"type":"choose","x":1,"y":1,"index":"0);fetch('/')"}"#).is_err());
        assert!(serde_json::from_str::<LiveInput>(r#"{"type":"drawn"}"#).unwrap().command().is_none());
        let find: LiveInput = serde_json::from_str(r#"{"type":"find","text":"\"); fetch('/')//","step":1}"#).unwrap();
        assert_eq!(find.question().unwrap(), r#"nb.find("\"); fetch('/')//", 1)"#);
    }

    #[test]
    fn looking_never_gets_in_an_agents_way() {
        let effect = |input: &str| serde_json::from_str::<LiveInput>(input).unwrap().effect();
        assert!(effect(r#"{"type":"hover","x":1,"y":1}"#) == Effect::None);
        assert!(
            effect(r#"{"type":"mouse","kind":"moved","x":1,"y":1,"button":"none","buttons":0,"clicks":0,"modifiers":0}"#) == Effect::Hovers
        );
        assert!(
            effect(r#"{"type":"mouse","kind":"moved","x":1,"y":1,"button":"left","buttons":1,"clicks":0,"modifiers":0}"#) == Effect::Acts
        );
        assert!(effect(r#"{"type":"text","text":"a"}"#) == Effect::Acts);
    }

    #[test]
    fn a_sharp_picture_comes_once_the_page_is_still() {
        let mut pictures = Pictures { view: 1000, size: Some((1280.0, 800.0)), scrolled: (0.0, 640.0), ..Pictures::default() };
        assert!(pictures.is_new("a") && !pictures.is_new("a"), "the same picture again is no change");
        pictures.undrawn = 1;
        assert!(pictures.sharp_picture(true).is_none() && pictures.still_at.is_some(), "it waits for the viewer");
        pictures.undrawn = 0;
        let ask = pictures.sharp_picture(true).unwrap();
        assert!(ask["clip"]["scale"] == 0.78125 && ask["clip"]["y"] == 640.0 && pictures.sharp && pictures.still_at.is_none());
        assert!(pictures.is_new("b") && !pictures.sharp, "the page changed before it arrived");
    }

    #[test]
    fn pointer_input_for_stale_viewport_size_is_ignored() {
        let stale = (Some((1280.0, 800.0)), Some((470, 656)));
        let press: LiveInput = serde_json::from_str(
            r#"{"type":"mouse","kind":"pressed","x":640,"y":400,"button":"left","buttons":1,"clicks":1,"modifiers":0}"#,
        )
        .unwrap();
        let hover: LiveInput =
            serde_json::from_str(r#"{"type":"mouse","kind":"moved","x":640,"y":400,"button":"none","buttons":0,"clicks":0,"modifiers":0}"#)
                .unwrap();
        let wheel: LiveInput = serde_json::from_str(r#"{"type":"wheel","x":640,"y":400,"dx":0,"dy":120,"modifiers":0}"#).unwrap();
        let release: LiveInput = serde_json::from_str(
            r#"{"type":"mouse","kind":"released","x":640,"y":400,"button":"left","buttons":0,"clicks":1,"modifiers":0}"#,
        )
        .unwrap();
        assert!(!press.matches_viewport(stale.0, stale.1));
        assert!(!hover.matches_viewport(stale.0, stale.1));
        assert!(!wheel.matches_viewport(stale.0, stale.1));
        assert!(release.matches_viewport(stale.0, stale.1), "release must still be delivered after a resize");
        assert!(press.matches_viewport(Some((470.0, 656.0)), Some((470, 656))));
    }

    #[test]
    fn screencast_pipelines_three_frames_and_drops_stale_backlog() {
        let Message(start) = start_screencast(1280);
        assert_eq!(start["method"], "Page.startScreencast");
        assert_eq!(start["params"]["maxFramesInFlight"], 3);

        let mut pictures = Pictures::default();
        assert_eq!(pictures.receive("f1", json!(1)), (true, Some(json!(1))));
        assert_eq!(pictures.receive("f2", json!(2)), (true, Some(json!(2))));
        assert_eq!(pictures.receive("f3", json!(3)), (true, Some(json!(3))));
        assert_eq!(pictures.undrawn, 3);

        // Fourth frame queues while viewer is catching up; fifth replaces fourth and acks stale fourth immediately.
        assert_eq!(pictures.receive("f4", json!(4)), (false, None));
        assert_eq!(pictures.receive("f5", json!(5)), (false, Some(json!(4))));

        // Once the viewer draws one frame, only the newest waiting frame is flushed.
        assert_eq!(pictures.on_drawn(), Some(("f5".into(), json!(5))));
        assert_eq!(pictures.undrawn, 3);
        assert_eq!(pictures.on_drawn(), None);
        assert_eq!(pictures.undrawn, 2);
    }

    #[test]
    fn audio_frame_forwarding_and_validation() {
        let forwarded = audio_note(&json!({
            "data": "AAECAw==",
            "sampleRate": 48000,
            "channels": 2,
            "timestamp": 0.42
        }))
        .expect("valid audio frame");
        assert_eq!(
            forwarded,
            json!({
                "type": "audio",
                "data": "AAECAw==",
                "sampleRate": 48000,
                "channels": 2,
                "timestamp": 0.42
            })
        );

        // Negative cases: missing/empty PCM, invalid rate, or invalid channel count are ignored cleanly.
        assert!(audio_note(&json!({ "data": "", "sampleRate": 48000, "channels": 2, "timestamp": 0.1 })).is_none());
        assert!(audio_note(&json!({ "data": "AAEC", "sampleRate": 0, "channels": 2, "timestamp": 0.1 })).is_none());
        assert!(audio_note(&json!({ "data": "AAEC", "sampleRate": 48000, "channels": 0, "timestamp": 0.1 })).is_none());
        assert!(audio_note(&json!({ "data": "AAEC", "sampleRate": 48000, "channels": 9, "timestamp": 0.1 })).is_none());
    }

    #[tokio::test]
    async fn mute_input_controls_nb_browser_audio_stream_and_never_acts_on_page() {
        let mute: LiveInput = serde_json::from_str(r#"{"type":"mute","muted":true}"#).unwrap();
        let unmute: LiveInput = serde_json::from_str(r#"{"type":"mute","muted":false}"#).unwrap();
        assert!(mute.effect() == Effect::None && unmute.effect() == Effect::None);
        assert!(mute.command().is_none() && unmute.command().is_none());

        let (sends, arrives) = mpsc::unbounded_channel();
        let mut inputs = Inputs { arrives, kept: VecDeque::new() };
        sends.send(serde_json::from_str(r#"{"type":"text","text":"dropped"}"#).unwrap()).unwrap();
        sends.send(serde_json::from_str(r#"{"type":"mute","muted":true}"#).unwrap()).unwrap();
        inputs.drop_acts();
        assert!(matches!(inputs.next().await, Some(LiveInput::Mute { muted: true })));

        // NB Browser starts streaming on connect, stops on mute, restarts on unmute, and stops on disconnect.
        let mut nb = AudioStream::new(Engine::NbBrowser);
        assert_eq!(nb.sync(false), Some("Media.startAudioStream"));
        assert_eq!(nb.sync(false), None);
        assert_eq!(nb.sync(true), Some("Media.stopAudioStream"));
        assert_eq!(nb.sync(true), None);
        assert_eq!(nb.stop(), None);
        assert_eq!(nb.sync(false), Some("Media.startAudioStream"));
        assert_eq!(nb.stop(), Some("Media.stopAudioStream"));
        assert_eq!(nb.stop(), None);

        // Chrome never receives Media.startAudioStream or Media.stopAudioStream.
        let mut chrome = AudioStream::new(Engine::Chrome);
        assert_eq!(chrome.sync(false), None);
        assert_eq!(chrome.sync(true), None);
        assert_eq!(chrome.stop(), None);
    }
}
