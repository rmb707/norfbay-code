//! Brings the picture of a window back when it is gone.
//!
//! WebKit draws in a process of its own. When that one hangs, WebKit ends it and starts another. On a very busy Mac the
//! next one can hang too, before the page is connected to it. Then the page never asks for a third: its scripts go on,
//! even its animation frames, and the window stays black. Loading the page again doesn't help, because its process keeps
//! the dead connection. A new process for the page does. The daemon and its agents notice nothing of it.
//!
//! So this looks which process draws. Only when that has changed, the page has to draw something and read it back: it
//! waits for the answer, which is no work for every second.

use serde::Serialize;
use std::time::Duration;

const LOOK_EVERY: Duration = Duration::from_secs(1);
/// WebKit connects a page to its next drawing process by itself, and until then nothing can be read back.
const WRONG_LIMIT: Duration = Duration::from_secs(4);
/// A page that says nothing may be busy, or wait for a drawing process that takes long to start.
const SILENT_LIMIT: Duration = Duration::from_secs(30);
/// How many seconds the picture has to be gone before the second try, the third, and so on. More tries make a busy Mac busier.
const AGAIN: [u64; 6] = [5, 15, 30, 60, 120, 300];
/// After this long without a try, the next one is a first one.
const CALM: Duration = Duration::from_secs(600);

#[derive(Debug, Clone, Copy, PartialEq)]
enum Read {
    /// What the page drew was there.
    Right,
    Wrong,
    /// It wasn't asked, or has not answered yet.
    Nothing,
}

/// What can be seen of a window from outside.
#[derive(Debug, Clone, Copy)]
struct Look {
    /// Someone could see it. A covered or closed window doesn't draw, and that is fine.
    visible: bool,
    /// The number of the process that draws, 0 for none.
    drawing: i32,
    read: Read,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Failed {
    NoPicture,
    PageEnded,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Step {
    Nothing,
    /// Give the page a new process.
    NewPage,
    Back,
}

struct Case {
    failed: Failed,
    began: Duration,
    tried: usize,
}

/// Decides for one window. Time is what this app was awake and running for, so sleep doesn't count.
#[derive(Default)]
struct Watch {
    now: Duration,
    /// The drawing process that is known to work for this page.
    works: Option<i32>,
    wrong: Duration,
    silent: Duration,
    case: Option<Case>,
    tries: usize,
    last_try: Option<Duration>,
    ended: bool,
}

impl Watch {
    /// Whether the page has to be asked: only then is there doubt.
    fn doubts(&self, look: Look) -> bool {
        self.case.is_some() || (look.visible && self.works != Some(look.drawing))
    }

    fn page_ended(&mut self) {
        self.ended = true;
    }

    fn look(&mut self, passed: Duration, look: Look) -> Step {
        // A longer gap means that the Mac slept, or that this app itself had to wait.
        let passed = passed.min(LOOK_EVERY * 2);
        self.now += passed;
        if self.last_try.is_some_and(|at| self.now - at > CALM) && self.case.is_none() {
            (self.tries, self.last_try) = (0, None);
        }
        if self.ended {
            let long_enough = self.last_try.is_none_or(|at| self.now - at >= self.pause());
            return if long_enough { self.new_page(Failed::PageEnded, Duration::ZERO) } else { Step::Nothing };
        }
        if look.read == Read::Right {
            self.works = Some(look.drawing);
            (self.wrong, self.silent) = (Duration::ZERO, Duration::ZERO);
            return if self.case.is_some() { Step::Back } else { Step::Nothing };
        }
        if !look.visible || !self.doubts(look) {
            (self.wrong, self.silent) = (Duration::ZERO, Duration::ZERO);
            return Step::Nothing;
        }
        if look.read == Read::Wrong || !self.wrong.is_zero() {
            self.wrong += passed;
        }
        self.silent += passed;
        // Before the first picture a silent page is one that is still starting.
        let starts = self.works.is_none() && self.case.is_none();
        let is_gone = look.read == Read::Wrong && self.wrong >= WRONG_LIMIT.max(self.pause());
        let is_stuck = !starts && self.silent >= SILENT_LIMIT.max(self.pause());
        if is_gone || is_stuck { self.new_page(Failed::NoPicture, self.silent) } else { Step::Nothing }
    }

    fn pause(&self) -> Duration {
        self.tries.checked_sub(1).map_or(Duration::ZERO, |before| Duration::from_secs(AGAIN[before.min(AGAIN.len() - 1)]))
    }

    fn new_page(&mut self, failed: Failed, since: Duration) -> Step {
        let case = self.case.get_or_insert(Case { failed, began: self.now.saturating_sub(since), tried: 0 });
        case.tried += 1;
        self.tries += 1;
        self.last_try = Some(self.now);
        (self.wrong, self.silent, self.ended) = (Duration::ZERO, Duration::ZERO, false);
        Step::NewPage
    }
}

/// A line in `logs/window.jsonl`. Each case has two with the same `id`: one when it is noticed, so that it is kept even
/// when the person quits, and one when it is over. The last one counts.
#[derive(Serialize)]
struct Line<'a> {
    id: String,
    /// When it began, in Unix milliseconds.
    at: u64,
    version: &'a str,
    window: &'a str,
    failed: Failed,
    tried: Vec<&'static str>,
    came_back: Option<bool>,
    after_ms: Option<u64>,
    /// How busy the Mac was in the last minute.
    load: i64,
}

#[cfg(target_os = "macos")]
pub use system::{on_page_ended, on_page_load, start};

#[cfg(target_os = "macos")]
mod system {
    use super::*;
    use crate::{append_daemon_log, nb_home};
    use objc2::runtime::AnyObject;
    use objc2::{msg_send, sel};
    use std::collections::BTreeMap;
    use std::io::Write;
    use std::sync::{Mutex, MutexGuard};
    use std::time::{Instant, SystemTime, UNIX_EPOCH};
    use tauri::webview::PageLoadEvent;
    use tauri::{AppHandle, Manager, WebviewWindow};

    /// As large as this, WebKit gives it to the process that draws the window. A small one it draws in the page's own.
    const DRAW_AND_READ: &str = r#"(() => {
        const canvas = document.createElement("canvas");
        canvas.width = canvas.height = 300;
        const pen = canvas.getContext("2d");
        if (!pen) return false;
        pen.fillStyle = "rgb(10, 200, 30)";
        pen.fillRect(0, 0, 300, 300);
        const [red, green, blue] = pen.getImageData(1, 1, 1, 1).data;
        return Math.abs(red - 10) < 9 && Math.abs(green - 200) < 9 && Math.abs(blue - 30) < 9;
    })()"#;

    /// `NSWindowOcclusionStateVisible`, by which WebKit decides too whether a page draws.
    const VISIBLE: usize = 1 << 1;

    struct Window {
        watch: Watch,
        /// None until the main thread has looked again.
        look: Option<Look>,
        looked_at: Instant,
        /// The question that is on its way. A page that hangs gets no second one.
        asked: Option<u64>,
        is_loaded: bool,
        /// It was told to start anew and hasn't begun. WebKit can report the end of the process before only now.
        starts_anew: bool,
        case: Option<(String, u64, i64)>,
    }

    static WINDOWS: Mutex<BTreeMap<String, Window>> = Mutex::new(BTreeMap::new());

    fn windows() -> MutexGuard<'static, BTreeMap<String, Window>> {
        WINDOWS.lock().unwrap_or_else(|broken| broken.into_inner())
    }

    fn with(label: &str, change: impl FnOnce(&mut Window)) {
        change(windows().entry(label.into()).or_insert_with(|| Window {
            watch: Watch::default(),
            look: None,
            looked_at: Instant::now(),
            asked: None,
            is_loaded: false,
            starts_anew: false,
            case: None,
        }));
    }

    /// What was asked of the page before is lost with it.
    pub fn on_page_load(label: &str, event: PageLoadEvent) {
        with(label, |window| {
            window.asked = None;
            window.starts_anew = false;
            window.is_loaded = event == PageLoadEvent::Finished;
        });
    }

    pub fn on_page_ended(label: &str) {
        with(label, |window| {
            window.asked = None;
            if !window.starts_anew {
                window.watch.page_ended();
            }
        });
    }

    pub fn start(app: &AppHandle) {
        let app = app.clone();
        std::thread::spawn(move || {
            let mut question = 0;
            loop {
                std::thread::sleep(LOOK_EVERY);
                let open = app.webview_windows();
                windows().retain(|label, _| open.contains_key(label));
                for (label, window) in open {
                    if decide(&app, &label) == Step::NewPage {
                        new_page(&window);
                    } else {
                        question += 1;
                        look_at(&window, question);
                    }
                }
            }
        });
    }

    fn decide(app: &AppHandle, label: &str) -> Step {
        let mut step = Step::Nothing;
        with(label, |window| {
            // Without a look the main thread is busy, and nothing is known.
            let ended = Look { visible: false, drawing: 0, read: Read::Nothing };
            let Some(look) = window.look.take().or(window.watch.ended.then_some(ended)) else { return };
            // An open case goes on while the page loads, because that can hang as well.
            if !window.is_loaded && window.watch.case.is_none() && !window.watch.ended {
                window.looked_at = Instant::now();
                return;
            }
            let passed = std::mem::replace(&mut window.looked_at, Instant::now()).elapsed();
            step = window.watch.look(passed, look);
            let Some(case) = window.watch.case.as_ref().filter(|_| step != Step::Nothing) else { return };
            let after = (window.watch.now - case.began).as_millis() as u64;
            let (id, at, load) = window.case.get_or_insert_with(|| {
                let at = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |now| now.as_millis() as u64) - after;
                (format!("{at}-{label}"), at, load())
            });
            let is_back = step == Step::Back;
            write(&Line {
                id: id.clone(),
                at: *at,
                version: &app.package_info().version.to_string(),
                window: label,
                failed: case.failed,
                tried: vec!["new_page"; case.tried],
                came_back: is_back.then_some(true),
                after_ms: is_back.then_some(after),
                load: *load,
            });
            if is_back {
                append_daemon_log(&format!("The window {label} draws again after {after} ms"));
                (window.watch.case, window.case) = (None, None);
            } else {
                append_daemon_log(&format!(
                    "The window {label} lost its page or its picture ({:?}): its page gets a new process",
                    case.failed
                ));
            }
        });
        step
    }

    fn look_at(window: &WebviewWindow, question: u64) {
        let (label, page) = (window.label().to_string(), window.clone());
        let _ = window.with_webview(move |view| {
            // SAFETY: both are alive here, on the main thread, and the process number is only asked for when WebKit has it.
            let (visible, drawing) = unsafe {
                let (web, window) = (&*view.inner().cast::<AnyObject>(), &*view.ns_window().cast::<AnyObject>());
                let has_number: bool = msg_send![web, respondsToSelector: sel!(_gpuProcessIdentifier)];
                if !has_number {
                    return;
                }
                let state: usize = msg_send![window, occlusionState];
                let drawing: i32 = msg_send![web, _gpuProcessIdentifier];
                (state & VISIBLE != 0, drawing)
            };
            let look = Look { visible, drawing, read: Read::Nothing };
            let mut asks = false;
            with(&label, |window| {
                window.look = Some(look);
                asks = window.is_loaded && window.asked.is_none() && window.watch.doubts(look);
                if asks {
                    window.asked = Some(question);
                }
            });
            if asks {
                let _ = page.eval_with_callback(DRAW_AND_READ, move |answer| {
                    with(&label, |window| {
                        if window.asked != Some(question) {
                            return;
                        }
                        window.asked = None;
                        let read = match answer.as_str() {
                            "true" => Read::Right,
                            "false" => Read::Wrong,
                            // The page went away meanwhile.
                            _ => Read::Nothing,
                        };
                        let look = window.look.get_or_insert(look);
                        look.read = read;
                    });
                });
            }
        });
    }

    fn new_page(window: &WebviewWindow) {
        let label = window.label().to_string();
        let page = window.clone();
        let _ = window.with_webview(move |view| {
            with(&label, |window| {
                window.asked = None;
                window.is_loaded = false;
                window.starts_anew = true;
                window.watch.works = None;
            });
            // SAFETY: the view is alive here, on the main thread, and WebKit is only told what it knows.
            unsafe {
                let web = &*view.inner().cast::<AnyObject>();
                let can_end: bool = msg_send![web, respondsToSelector: sel!(_killWebContentProcessAndResetState)];
                if can_end {
                    let _: () = msg_send![web, _killWebContentProcessAndResetState];
                }
            }
            if let Err(problem) = page.reload() {
                append_daemon_log(&format!("The page of {label} could not be loaded again: {problem}"));
            }
        });
    }

    fn load() -> i64 {
        unsafe extern "C" {
            fn getloadavg(loads: *mut f64, count: i32) -> i32;
        }
        let mut load = 0.0;
        // SAFETY: it writes one number at most.
        unsafe { getloadavg(&mut load, 1) };
        load.round() as i64
    }

    /// The daemon moves the file away when it is long, so it is opened anew for each line.
    fn write(line: &Line) {
        let folder = nb_home().join("logs");
        let text = serde_json::to_string(line).expect("a line of plain values");
        let done = std::fs::create_dir_all(&folder)
            .and_then(|()| std::fs::OpenOptions::new().create(true).append(true).open(folder.join("window.jsonl")))
            .and_then(|mut file| file.write_all(format!("{text}\n").as_bytes()));
        if let Err(problem) = done {
            append_daemon_log(&format!("could not note what happened to the window: {problem}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FINE: Look = Look { visible: true, drawing: 7, read: Read::Nothing };
    const RIGHT: Look = Look { read: Read::Right, ..FINE };
    const BLACK: Look = Look { visible: true, drawing: 0, read: Read::Wrong };
    const SILENT: Look = Look { read: Read::Nothing, ..BLACK };
    const HIDDEN: Look = Look { visible: false, ..SILENT };

    fn drawing() -> Watch {
        let mut watch = Watch::default();
        assert_eq!(watch.look(LOOK_EVERY, RIGHT), Step::Nothing);
        watch
    }

    /// The second at which the page gets a new process.
    fn tried_after(watch: &mut Watch, look: Look, longest: u32) -> Option<u32> {
        (1..=longest).find(|_| watch.look(LOOK_EVERY, look) == Step::NewPage)
    }

    #[test]
    fn a_window_without_a_picture_gets_a_new_page_and_is_back() {
        let mut watch = drawing();
        assert_eq!(tried_after(&mut watch, BLACK, 60), Some(4));
        assert_eq!(watch.look(LOOK_EVERY, SILENT), Step::Nothing);
        assert_eq!(watch.look(LOOK_EVERY, Look { drawing: 8, ..RIGHT }), Step::Back);
        let case = watch.case.take().unwrap();
        assert_eq!((case.failed, case.tried, watch.now - case.began), (Failed::NoPicture, 1, Duration::from_secs(6)));
        assert_eq!(tried_after(&mut watch, Look { drawing: 8, ..FINE }, 1000), None);
    }

    #[test]
    fn each_try_waits_longer_than_the_one_before() {
        let mut watch = drawing();
        let waits: Vec<_> = (0..8).map(|_| tried_after(&mut watch, BLACK, 1000).unwrap()).collect();
        assert_eq!(waits, [4, 5, 15, 30, 60, 120, 300, 300]);
        // It came back, and is soon gone again.
        assert_eq!(watch.look(LOOK_EVERY, RIGHT), Step::Back);
        watch.case = None;
        assert_eq!(tried_after(&mut watch, BLACK, 1000), Some(300));
        watch.look(LOOK_EVERY, RIGHT);
        watch.case = None;
        assert_eq!(tried_after(&mut watch, FINE, 601), None);
        assert_eq!(tried_after(&mut watch, BLACK, 60), Some(4), "after a calm time it is a first try");
    }

    #[test]
    fn a_hidden_window_is_never_black() {
        let mut watch = drawing();
        assert!(!watch.doubts(HIDDEN));
        assert_eq!(tried_after(&mut watch, HIDDEN, 1000), None);
        assert_eq!(tried_after(&mut watch, Look { visible: false, ..BLACK }, 1000), None);
        assert!(watch.doubts(SILENT), "once it can be seen it has to show that it draws");
        assert_eq!(tried_after(&mut watch, BLACK, 60), Some(4), "the time before doesn't count");
    }

    #[test]
    fn a_slow_page_is_left_alone() {
        let mut watch = drawing();
        assert!(!watch.doubts(FINE), "it isn't even asked");
        assert_eq!(tried_after(&mut watch, FINE, 1000), None);
        // It has a new drawing process and needs long to answer.
        assert_eq!(tried_after(&mut watch, Look { drawing: 8, ..SILENT }, 29), None);
        assert_eq!(watch.look(LOOK_EVERY, Look { drawing: 8, ..RIGHT }), Step::Nothing);
        // WebKit connects the page again by itself.
        assert_eq!(tried_after(&mut watch, BLACK, 3), None);
        assert_eq!(watch.look(LOOK_EVERY, Look { drawing: 9, ..RIGHT }), Step::Nothing);
        assert!(watch.case.is_none());
        // One that has never drawn is still starting.
        assert_eq!(tried_after(&mut Watch::default(), SILENT, 1000), None);
    }

    #[test]
    fn a_page_that_hangs_with_its_drawing_process_gets_a_new_one() {
        assert_eq!(tried_after(&mut drawing(), SILENT, 60), Some(30));
    }

    #[test]
    fn sleep_does_not_count() {
        let mut watch = drawing();
        assert_eq!(watch.look(Duration::from_secs(8 * 3600), BLACK), Step::Nothing);
        assert_eq!(watch.look(LOOK_EVERY, Look { drawing: 8, ..RIGHT }), Step::Nothing);
    }

    #[test]
    fn a_page_that_ended_is_loaded_at_once_and_not_in_a_loop() {
        let mut watch = drawing();
        let mut tried = Vec::new();
        for second in 0..200 {
            watch.page_ended();
            if watch.look(LOOK_EVERY, HIDDEN) == Step::NewPage {
                tried.push(second);
            }
        }
        assert_eq!(tried, [0, 5, 20, 50, 110]);
        assert_eq!(watch.case.unwrap().failed, Failed::PageEnded);
    }

    #[test]
    fn the_line_has_what_the_crash_record_reads() {
        let line = Line {
            id: "5-main".into(),
            at: 5,
            version: "1.2.3",
            window: "main",
            failed: Failed::NoPicture,
            tried: vec!["new_page"],
            came_back: None,
            after_ms: None,
            load: 98,
        };
        assert_eq!(
            serde_json::to_string(&line).unwrap(),
            r#"{"id":"5-main","at":5,"version":"1.2.3","window":"main","failed":"no_picture","tried":["new_page"],"came_back":null,"after_ms":null,"load":98}"#
        );
    }
}
