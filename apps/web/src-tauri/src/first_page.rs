//! Windows and Linux show a window at once, and until its page is there it is empty or lets the desktop through. So it
//! waits for the page. When none comes, it says why.

use crate::{append_daemon_log, daemon_port, fetch_daemon_health, nb_home};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;
use tauri::webview::PageLoadEvent;
use tauri::{Manager, Runtime, Url, WebviewWindow, WebviewWindowBuilder};

/// Whoever starts an app waits about this long before they start it again.
const LONGEST_WAIT: Duration = Duration::from_secs(10);
const LOOK_AGAIN: Duration = Duration::from_secs(2);

/// How long the log was when the app started. What stands before that is about an earlier time.
static OLD_LOG: AtomicU64 = AtomicU64::new(0);

pub fn remember_log() {
    OLD_LOG.store(std::fs::metadata(log()).map_or(0, |log| log.len()), Ordering::SeqCst);
}

fn log() -> PathBuf {
    nb_home().join("logs").join("nbd.log")
}

/// Builds the window, and shows it as soon as there is something to see. That happens once: later its page can load again
/// while the person has closed it.
pub fn build<R: Runtime>(builder: WebviewWindowBuilder<'_, R, impl Manager<R>>, home: Url) -> tauri::Result<WebviewWindow<R>> {
    let is_shown = Arc::new(AtomicBool::new(false));
    let was_shown = is_shown.clone();
    let comes_back = Arc::new(AtomicBool::new(false));
    let window = builder
        .visible(false)
        .on_page_load(move |window, page| {
            if page.event() != PageLoadEvent::Finished {
                return;
            }
            if page.url().scheme() == "about" || !answers() {
                say_why(&window);
                come_back(window.clone(), home.clone(), comes_back.clone());
            }
            show(&window, &is_shown);
        })
        .build()?;
    let late = window.clone();
    std::thread::spawn(move || {
        std::thread::sleep(LONGEST_WAIT);
        if was_shown.load(Ordering::SeqCst) {
            return;
        }
        // Without a page there is nothing that words could stand on.
        let _ = late.navigate("about:blank".parse().expect("an address"));
        show(&late, &was_shown);
    });
    Ok(window)
}

/// The window is black behind its page, and most themes draw the menu without a background of its own. So it gets the
/// colours that the theme has for both.
#[cfg(target_os = "linux")]
pub fn make_menu_readable() {
    use gtk::prelude::CssProviderExt;
    let colors = "menubar { background-color: @theme_bg_color; } menubar > menuitem:not(:hover) { color: @theme_fg_color; }";
    let css = gtk::CssProvider::new();
    if css.load_from_data(colors.as_bytes()).is_ok()
        && let Some(screen) = gtk::gdk::Screen::default()
    {
        gtk::StyleContext::add_provider_for_screen(&screen, &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }
}

fn show<R: Runtime>(window: &WebviewWindow<R>, is_shown: &AtomicBool) {
    if !is_shown.swap(true, Ordering::SeqCst)
        && let Err(e) = window.show()
    {
        append_daemon_log(&format!("could not show the window: {e}"));
    }
}

/// Something else can have the port, so a connection isn't enough.
fn answers() -> bool {
    fetch_daemon_health(daemon_port()).is_some()
}

/// Opens NB Code in the window once it answers. When it is open already, somebody may be writing there. Only one of these
/// is on its way: a second would stop the page of the first, which on Linux counts as a page that has finished, and so on.
fn come_back<R: Runtime>(window: WebviewWindow<R>, home: Url, comes_back: Arc<AtomicBool>) {
    if comes_back.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        // The next page would come before the words are drawn.
        std::thread::sleep(LOOK_AGAIN);
        while !answers() {
            std::thread::sleep(LOOK_AGAIN);
        }
        comes_back.store(false, Ordering::SeqCst);
        let _ = window.eval(unless_open(&format!("location.replace({});", serde_json::json!(home))));
    });
}

/// NB Code's own page says by itself that it is still opening, or that the connection is gone.
fn unless_open(script: &str) -> String {
    format!(r#"if (!document.getElementById("root")) {{ {script} }}"#)
}

fn say_why<R: Runtime>(window: &WebviewWindow<R>) {
    let texts = if answers() { vec!["NB Code is starting…".into()] } else { reason(&log()) };
    let _ = window.eval(page_with(&texts));
}

fn reason(log: &Path) -> Vec<String> {
    let mut texts = vec![
        "NB Code's background service doesn't answer".to_string(),
        "NB Code keeps trying, and this window opens NB Code as soon as it does.".into(),
    ];
    texts.extend(last_line(log, OLD_LOG.load(Ordering::SeqCst)));
    texts.push(format!("Its log is {}", log.display()));
    texts
}

/// The last thing in a log after its `old` part. That can be long.
fn last_line(log: &Path, old: u64) -> Option<String> {
    let mut file = std::fs::File::open(log).ok()?;
    let start = file.metadata().ok()?.len().saturating_sub(4096).max(old);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut end = Vec::new();
    file.read_to_end(&mut end).ok()?;
    let end = String::from_utf8_lossy(&end);
    end.lines().map(str::trim).rfind(|line| !line.is_empty()).map(|line| line.chars().take(400).collect())
}

fn page_with(texts: &[String]) -> String {
    unless_open(&format!(
        r#"
  const body = document.createElement("body");
  body.style = "margin: 0; min-height: 100vh; display: grid; place-content: center; background: #09090c; color: #a1a1aa; font: 14px system-ui";
  for (const text of {}) {{
    const line = document.createElement("p");
    line.textContent = text;
    line.style = "margin: 6px 32px; max-width: 560px; overflow-wrap: anywhere; user-select: text";
    body.append(line);
  }}
  body.firstChild.style.cssText += "font-size: 18px; color: #f4f4f5";
  document.documentElement.replaceChildren(document.createElement("head"), body);
"#,
        serde_json::json!(texts)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_reason_is_the_last_thing_in_the_log() {
        let log = std::env::temp_dir().join(format!("nb-last-line-{}.log", std::process::id()));
        assert_eq!(last_line(&log, 0), None, "there is no log yet");
        let text = format!("{}\nError: \"</script>\" is in the way\n\n", "ü".repeat(5000));
        std::fs::write(&log, &text).unwrap();
        let last = last_line(&log, 0).unwrap();
        assert_eq!(last_line(&log, text.len() as u64), None, "all of it is from an earlier time");
        std::fs::remove_file(&log).unwrap();
        assert_eq!(last, "Error: \"</script>\" is in the way");
        assert!(page_with(&[last]).contains(r#""Error: \"</script>\" is in the way""#), "it stays a text");
    }
}
