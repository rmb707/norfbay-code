//! Records what someone does on a page: a video, a list of steps and a Playwright test. The page tells what happens
//! (`browser_record.js`), over a connection of its own that no other view depends on.

use crate::browser::{CdpClient, Watching, is_file, page_url};
use crate::browser_asks::Asker;
use crate::browser_desk::{Desk, OpenPage};
use crate::browser_live::PAGE_JS;
use crate::browser_look::PageLook;
use crate::browser_pipe::{Place, read_said};
use crate::browser_places::without_password;
use crate::browser_save::keep;
use crate::browser_steps::{Act, Seen, Steps};
use crate::browser_studio::Studio;
use crate::browser_video::{Film, webm};
use anyhow::{Context, Result, bail};
use chrono::{DateTime, TimeDelta, Utc};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;

/// Then a recording ends by itself, so that a forgotten one doesn't fill the disk.
const LONGEST: Duration = Duration::from_secs(300);
/// The video gets no more pictures than this, see `browser_studio.html`.
const EVERY: Duration = Duration::from_millis(80);
/// Pictures that wait for the video. While it can't keep up, it leaves some out.
const MOST_WAITING: usize = 60;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Progress {
    pub(crate) started: Instant,
    pub(crate) steps: usize,
    /// It reached its longest time and waits for someone to look at it.
    pub(crate) over: bool,
}

pub(crate) struct Recorder {
    /// Ends it, also when this goes away.
    stop: oneshot::Sender<()>,
    done: tokio::task::JoinHandle<Recorded>,
    told: mpsc::UnboundedSender<Act>,
    look: PageLook,
    title: String,
}

struct Recorded {
    seconds: f64,
    steps: Steps,
    video: Result<Vec<u8>>,
}

impl Desk {
    pub(crate) fn start_recording(&self, bin: PathBuf, look: PageLook, title: String, url: &str) -> Result<()> {
        let mut recorder = self.recorder.lock().expect("recorder lock");
        if recorder.is_some() {
            bail!("This page is being recorded already. End that first");
        }
        let (stop, stopped) = oneshot::channel();
        let (told, tells) = mpsc::unbounded_channel();
        let steps = Steps::starting_at(url);
        self.recording.send_replace(Some(Progress { started: Instant::now(), steps: 1, over: false }));
        let done = tokio::spawn(record(self.page.subscribe(), self.asker.clone(), self.recording.clone(), steps, tells, stopped, bin));
        *recorder = Some(Recorder { stop, done, told, look, title });
        Ok(())
    }

    /// Ends the recording and saves its video. The steps are good without one, so a problem with it is only told.
    pub(crate) async fn stop_recording(&self, folder: &Path) -> Result<Value> {
        let recorder = self.recorder.lock().expect("recorder lock").take();
        let Recorder { stop, done, look, title, .. } = recorder.context("This page is not being recorded")?;
        let _ = stop.send(()); // it may have ended by itself
        let recorded = done.await;
        self.recording.send_replace(None);
        let Recorded { seconds, steps, video } = recorded?;
        let video = video.and_then(|video| keep(folder, &title, "webm", &video));
        Ok(json!({
            "title": title,
            "seconds": seconds,
            "steps": steps.all.iter().map(|step| json!({ "at": step.at as f64 / 1000.0, "text": step.text() })).collect::<Vec<_>>(),
            "playwright": steps.playwright(&title, &look),
            "video": video.as_ref().ok(),
            "video_problem": video.as_ref().err().map(|problem| format!("{problem:#}")),
        }))
    }

    /// What someone did with the browser around the page, which the page doesn't see.
    pub(crate) fn tell_recorder(&self, act: Act) {
        if let Some(recorder) = &*self.recorder.lock().expect("recorder lock") {
            let _ = recorder.told.send(act); // none listens after the longest time
        }
    }
}

/// How long Chrome can go on showing a page that was left.
const LAST_PICTURE: TimeDelta = TimeDelta::seconds(1);

/// What the video shows from a moment on.
#[derive(Default)]
struct Shot {
    image: Option<String>,
    /// The page's size in its own pixels, which the places below count in.
    page: Option<(f64, f64)>,
    pointer: Option<Value>,
    presses: Vec<Value>,
}

async fn record(
    mut pages: watch::Receiver<OpenPage>,
    asker: Arc<Asker>,
    progress: Arc<watch::Sender<Option<Progress>>>,
    mut steps: Steps,
    mut tells: mpsc::UnboundedReceiver<Act>,
    mut stopped: oneshot::Receiver<()>,
    bin: PathBuf,
) -> Recorded {
    let started = Instant::now();
    let now = || started.elapsed().as_millis() as u64;
    let (to_video, moments) = mpsc::unbounded_channel();
    let waiting = Arc::new(AtomicUsize::new(0));
    let video = tokio::spawn(make_video(bin, moments, waiting.clone()));
    let mut clock = tokio::time::interval(EVERY);
    clock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut shot = Shot::default();
    let mut tabs: Vec<Place> = Vec::new();
    // Its owner can open a file of this computer in the tab. Nothing of that is kept.
    let mut file_until = DateTime::<Utc>::MIN_UTC;
    'recording: loop {
        let page = pages.borrow_and_update().clone();
        let tab = tabs.iter().position(|tab| *tab == page.cdp.place).unwrap_or_else(|| {
            tabs.push(page.cdp.place.clone());
            tabs.len() - 1
        });
        steps.tab(now(), tab);
        // A tab that just closed can't be listened to. The one behind it comes next.
        let listening = listen(&page).await.ok();
        let mut events = listening.as_ref().map(|(cdp, _)| cdp.events());
        if let Some((cdp, _)) = &listening
            && let Ok(url) = page_url(cdp).await
        {
            file_until = if is_file(&url) { DateTime::<Utc>::MAX_UTC } else { DateTime::<Utc>::MIN_UTC };
            if !is_file(&url) {
                steps.arrived(now(), &url);
            }
        }
        // Chrome sends pictures only once something moves, so the first one is taken here, also after a sign-in.
        let mut starts = true;
        loop {
            let is_public = asker.is_public(Utc::now()) && Utc::now() > file_until;
            if is_public && starts {
                first_picture(&page, &mut shot).await;
            }
            starts = !is_public;
            tokio::select! {
                _ = &mut stopped => break 'recording,
                () = tokio::time::sleep_until(started + LONGEST) => {
                    progress.send_modify(|progress| if let Some(progress) = progress { progress.over = true });
                    break 'recording;
                }
                changed = pages.changed() => {
                    if changed.is_err() { break 'recording }
                    break;
                }
                Some(act) = tells.recv() => steps.add(now(), Seen { on: None, act }),
                Some(event) = async { events.as_mut()?.recv().await } => {
                    let (cdp, _) = listening.as_ref().expect("the page that sent this");
                    see(&event, cdp, (&page, &asker, &mut file_until), &mut steps, &mut shot, now()).await;
                }
                _ = clock.tick() => {
                    let moves = shot.image.is_some() || shot.pointer.is_some() || !shot.presses.is_empty();
                    if moves && waiting.load(Ordering::SeqCst) < MOST_WAITING {
                        waiting.fetch_add(1, Ordering::SeqCst);
                        let _ = to_video.send(moment(now(), std::mem::take(&mut shot)));
                    }
                    continue;
                }
            }
            progress.send_if_modified(|progress| {
                let Some(progress) = progress else { return false };
                std::mem::replace(&mut progress.steps, steps.all.len()) != steps.all.len()
            });
        }
    }
    let end = now();
    waiting.fetch_add(1, Ordering::SeqCst);
    let _ = to_video.send(moment(end, shot));
    drop(to_video);
    let video = video.await.context("the video stopped").and_then(|video| video);
    Recorded { seconds: end as f64 / 1000.0, steps, video }
}

async fn first_picture(page: &OpenPage, shot: &mut Shot) {
    if let Ok(image) = page.cdp.picture(json!({ "format": "jpeg", "quality": 85 })).await
        && page_url(&page.cdp).await.is_ok_and(|url| !is_file(&url))
        && let Ok(view) = page.cdp.call("Page.getLayoutMetrics", json!({})).await
    {
        let side = |name: &str| view["cssVisualViewport"][name].as_f64();
        shot.image = Some(image);
        shot.page = side("clientWidth").zip(side("clientHeight"));
    }
}

fn moment(at: u64, shot: Shot) -> Value {
    let page = shot.page.map(|(width, height)| json!({ "width": width, "height": height }));
    json!({ "at": at, "image": shot.image, "page": page, "pointer": shot.pointer, "presses": shot.presses })
}

/// A connection that tells what happens on the page. With it comes that the page's questions are left to others.
async fn listen(page: &OpenPage) -> Result<(CdpClient, Watching)> {
    let cdp = CdpClient::open(&page.cdp.place).await?;
    let watching = cdp.watching();
    for (method, params) in [
        ("Page.enable", json!({})),
        ("Runtime.enable", json!({})),
        ("Runtime.addBinding", json!({ "name": "nbStep", "executionContextName": "nb-record" })),
        (
            "Page.addScriptToEvaluateOnNewDocument",
            json!({ "source": format!("{PAGE_JS}\n{}", include_str!("browser_record.js")), "worldName": "nb-record", "runImmediately": true }),
        ),
        ("Emulation.setFocusEmulationEnabled", json!({ "enabled": true })),
        ("Page.startScreencast", json!({ "format": "jpeg", "quality": 85 })),
    ] {
        cdp.call(method, params).await?;
    }
    Ok((cdp, watching))
}

/// `asker` knows while NB Code types a secret. Nothing of that is kept, nor of a file that the tab shows.
async fn see(
    event: &Value,
    cdp: &CdpClient,
    (page, asker, file_until): (&OpenPage, &Asker, &mut DateTime<Utc>),
    steps: &mut Steps,
    shot: &mut Shot,
    at: u64,
) {
    let params = &event["params"];
    let hidden = *file_until;
    let is_public = |milliseconds: Option<f64>| {
        milliseconds.and_then(|at| DateTime::from_timestamp_millis(at as i64)).is_some_and(|at| at > hidden && asker.is_public(at))
    };
    let main_frame = page.cdp.target();
    match event["method"].as_str() {
        Some("Page.screencastFrame") => {
            let _ = cdp.call("Page.screencastFrameAck", json!({ "sessionId": params["sessionId"] })).await;
            let about = |name: &str| params["metadata"][name].as_f64().unwrap_or(0.0);
            let size = (about("deviceWidth"), about("deviceHeight"));
            let taken = params["metadata"]["timestamp"].as_f64().map(|seconds| seconds * 1000.0);
            // As in the live view: Chrome gives the page another size while it draws a part of it.
            // A picture of a file can come before the word that the tab went there.
            let is_site = async || page_url(cdp).await.is_ok_and(|url| !is_file(&url));
            if is_public(taken)
                && is_site().await
                && page.cdp.size().is_none_or(|own| own == (size.0.round() as u32, size.1.round() as u32))
            {
                shot.image = params["data"].as_str().map(String::from);
                shot.page = Some(size);
            }
        }
        Some("Runtime.bindingCalled") if params["name"] == "nbStep" && Utc::now() > hidden => {
            let Ok(mut told) = read_said::<Value>(params["payload"].as_str().unwrap_or_default()) else { return };
            if told["kind"] == "fill" && !is_public(told["when"].as_f64()) {
                (told["value"], told["secret"]) = (json!(""), json!(true));
            }
            let spot = || json!({ "x": told["x"], "y": told["y"], "at": at });
            match told["kind"].as_str() {
                Some("pointer") => shot.pointer = Some(spot()),
                Some("pressed") => {
                    if told["mouse"] == true {
                        shot.pointer = Some(spot());
                    }
                    shot.presses.push(spot());
                }
                _ => match serde_json::from_value(told) {
                    Ok(seen) => steps.add(at, seen),
                    Err(problem) => tracing::warn!("a step of a recording was not understood: {problem}"),
                },
            }
        }
        Some("Page.frameNavigated") if params["frame"]["id"] == main_frame => {
            let part = |name: &str| params["frame"][name].as_str().unwrap_or_default();
            if is_file(part("url")) {
                *file_until = DateTime::<Utc>::MAX_UTC;
                shot.image = None;
                return;
            }
            if hidden == DateTime::<Utc>::MAX_UTC {
                *file_until = Utc::now() + LAST_PICTURE;
            }
            steps.arrived(at, &without_password(&format!("{}{}", part("url"), part("urlFragment"))));
        }
        Some("Page.navigatedWithinDocument") if params["frameId"] == main_frame && Utc::now() > hidden => {
            steps.arrived(at, &without_password(params["url"].as_str().unwrap_or_default()))
        }
        Some("Page.javascriptDialogOpening") if params["type"] != "beforeunload" => {
            let question = params["message"].as_str().unwrap_or_default().to_string();
            steps.add(at, Seen { on: None, act: Act::Answer { question, accept: false, text: String::new() } });
        }
        Some("Page.javascriptDialogClosed") => {
            steps.answered(params["result"] == true, params["userInput"].as_str().unwrap_or_default());
        }
        _ => {}
    }
}

async fn make_video(bin: PathBuf, moments: mpsc::UnboundedReceiver<Value>, waiting: Arc<AtomicUsize>) -> Result<Vec<u8>> {
    let studio = Studio::open(&bin).await?;
    let film = film(&studio, moments, &waiting).await;
    studio.close().await;
    Ok(webm(&film?))
}

async fn film(studio: &Studio, mut moments: mpsc::UnboundedReceiver<Value>, waiting: &AtomicUsize) -> Result<Film> {
    let mut chunks = Vec::new();
    let mut end = Value::Null;
    while let Some(moment) = moments.recv().await {
        waiting.fetch_sub(1, Ordering::SeqCst);
        end = moment["at"].clone();
        let made = studio.run(&format!("film.add({moment})")).await?;
        // Reading a frame can also mean encoding it when the browser has no WebCodecs.
        if made != json!([]) {
            chunks.extend(nb_core::sign_ins::off_thread(move || Ok(serde_json::from_value::<Vec<_>>(made)?)).await?);
        }
    }
    let done = studio.run(&format!("film.end({end})")).await?;
    let mut film: Film = nb_core::sign_ins::off_thread(move || Ok(serde_json::from_value(done)?)).await?;
    chunks.append(&mut film.chunks);
    film.chunks = chunks;
    Ok(film)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_file_that_the_owner_opens_is_not_in_the_video() {
        let shown = Arc::new(std::sync::Mutex::new("file:///private/letter.txt"));
        let shows = shown.clone();
        let page = crate::browser::test_page_that(move |asked| {
            let url = *shows.lock().unwrap();
            let is_history = asked["method"] == "Page.getNavigationHistory";
            json!({ "result": if is_history { json!({ "currentIndex": 0, "entries": [{ "url": url }] }) } else { json!({}) } })
        })
        .await;
        let asker = Asker::new("brw", "p", false, Arc::default());
        let (mut steps, mut until) = (Steps::starting_at("https://shop.example/cart"), DateTime::<Utc>::MIN_UTC);
        let mut sees = async |event: Value| {
            let mut shot = Shot::default();
            see(&event, &page.cdp, (&page, &asker, &mut until), &mut steps, &mut shot, 0).await;
            shot.image
        };
        let picture = |after: TimeDelta| {
            let taken = (Utc::now() + after).timestamp_millis() as f64 / 1000.0;
            json!({ "method": "Page.screencastFrame", "params": { "data": "seen", "sessionId": 1, "metadata": { "timestamp": taken } } })
        };
        let goes = |url: &str| json!({ "method": "Page.frameNavigated", "params": { "frame": { "id": "page", "url": url } } });
        assert_eq!(sees(picture(TimeDelta::zero())).await, None, "before Chrome said that the tab went there");
        sees(goes("file:///private/letter.txt")).await;
        *shown.lock().unwrap() = "https://shop.example/";
        assert_eq!(sees(picture(TimeDelta::zero())).await, None, "one that was still on its way");
        sees(goes("https://shop.example/")).await;
        assert_eq!(sees(picture(TimeDelta::zero())).await, None, "Chrome can still show the file");
        assert_eq!(sees(picture(LAST_PICTURE * 2)).await.as_deref(), Some("seen"));
        assert!(!format!("{:?}", steps.all).contains("letter"), "{:?}", steps.all);
    }
}
