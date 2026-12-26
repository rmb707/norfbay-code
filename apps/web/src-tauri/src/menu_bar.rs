//! The item in the menu bar: how many agents work or wait for someone, and a way to each of them.

use crate::append_daemon_log;
use crate::background::{self, Thread};
use tauri::menu::{MenuBuilder, MenuItemBuilder};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, include_image};

const ID: &str = "agents";
const THREAD: &str = "agents:thread:";
const OPEN: &str = "agents:open";
const QUIT: &str = "agents:quit";
/// More would not fit on a small screen. The rest is in the window.
const MOST_ROWS: usize = 12;
const LONGEST_NAME: usize = 46;

#[derive(Debug, Clone, PartialEq)]
enum Row {
    Heading(String),
    Thread { id: String, label: String },
    Line,
}

#[derive(Debug, Clone, PartialEq)]
struct Look {
    /// Someone has to answer, which the icon shows with a dot.
    waits: bool,
    count: Option<String>,
    /// Shown on hover, and read out instead of the picture.
    summary: String,
    rows: Vec<Row>,
}

fn look(threads: &[Thread]) -> Look {
    let (waiting, working): (Vec<&Thread>, Vec<&Thread>) = threads.iter().partition(|thread| thread.waits);
    let mut rows = Vec::new();
    let mut parts = Vec::new();
    for (group, heading) in [(&waiting, "need you"), (&working, "working")] {
        if group.is_empty() {
            continue;
        }
        let heading =
            if heading == "need you" && group.len() == 1 { "1 needs you".to_string() } else { format!("{} {heading}", group.len()) };
        parts.push(heading.clone());
        rows.push(Row::Heading(heading));
        let room = MOST_ROWS.saturating_sub(rows.iter().filter(|row| matches!(row, Row::Thread { .. })).count());
        rows.extend(group.iter().take(room).map(|thread| Row::Thread { id: thread.id.clone(), label: label(thread) }));
        rows.push(Row::Line);
    }
    if threads.is_empty() {
        rows.extend([Row::Heading("No agent is working".into()), Row::Line]);
        parts.push("no agent is working".into());
    }
    let count = if waiting.is_empty() { working.len() } else { waiting.len() };
    Look {
        waits: !waiting.is_empty(),
        count: (count > 0).then(|| count.to_string()),
        summary: format!("NB Code: {}", parts.join(", ")),
        rows,
    }
}

fn label(thread: &Thread) -> String {
    let title = if thread.title.chars().count() > LONGEST_NAME {
        thread.title.chars().take(LONGEST_NAME - 1).chain(['…']).collect()
    } else {
        thread.title.clone()
    };
    format!("{title}  ·  {}", thread.project)
}

pub fn update(app: &AppHandle, wanted: bool, threads: &[Thread]) {
    let (handle, look) = (app.clone(), look(threads));
    // Menus belong to the main thread.
    let _ = app.run_on_main_thread(move || {
        if !wanted {
            handle.remove_tray_by_id(ID);
        } else if let Err(e) = draw(&handle, &look) {
            append_daemon_log(&format!("menu bar item: {e}"));
        }
    });
}

fn draw(app: &AppHandle, look: &Look) -> tauri::Result<()> {
    let mut menu = MenuBuilder::new(app);
    for row in &look.rows {
        menu = match row {
            Row::Heading(text) => menu.item(&MenuItemBuilder::new(text).enabled(false).build(app)?),
            // An `&` in a menu would underline the letter after it.
            Row::Thread { id, label } => menu.text(format!("{THREAD}{id}"), label.replace('&', "&&")),
            Row::Line => menu.separator(),
        };
    }
    let menu = menu.text(OPEN, "Open NB Code").text(QUIT, "Quit NB Code").build()?;
    let icon = if look.waits { include_image!("icons/menu-bar-waits.png") } else { include_image!("icons/menu-bar.png") };
    let tray = match app.tray_by_id(ID) {
        Some(tray) => tray,
        None => TrayIconBuilder::with_id(ID).show_menu_on_left_click(true).build(app)?,
    };
    #[cfg(target_os = "macos")]
    {
        tray.set_icon_templated(Some(icon))?;
        tray.set_title(look.count.as_deref())?;
    }
    #[cfg(not(target_os = "macos"))]
    {
        tray.set_icon(Some(icon))?;
    }
    tray.set_tooltip(Some(&look.summary))?;
    tray.set_menu(Some(menu))
}

/// While it is there, closing the window only puts it away.
pub fn is_shown(app: &AppHandle) -> bool {
    app.tray_by_id(ID).is_some()
}

/// True for an item of this menu.
pub fn chosen(app: &AppHandle, item: &str) -> bool {
    if let Some(thread) = item.strip_prefix(THREAD) {
        background::open(app, Some(&format!("/?thread={thread}")));
    } else if item == OPEN {
        background::open(app, None);
    } else if item == QUIT {
        app.exit(0);
    } else {
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thread(id: &str, waits: bool) -> Thread {
        Thread { id: id.into(), title: format!("Fix {id}"), project: "Site".into(), waits }
    }

    fn row(id: &str) -> Row {
        Row::Thread { id: id.into(), label: format!("Fix {id}  ·  Site") }
    }

    #[test]
    fn those_who_wait_come_first_and_are_counted() {
        let look = look(&[thread("a", false), thread("b", true), thread("c", false)]);
        assert!(look.waits);
        assert_eq!(look.count.as_deref(), Some("1"));
        assert_eq!(look.summary, "NB Code: 1 needs you, 2 working");
        let heading = |text: &str| Row::Heading(text.into());
        assert_eq!(look.rows, [heading("1 needs you"), row("b"), Row::Line, heading("2 working"), row("a"), row("c"), Row::Line]);
    }

    #[test]
    fn it_is_only_an_icon_when_nothing_happens() {
        let look = look(&[]);
        assert_eq!((look.waits, look.count, look.rows.len()), (false, None, 2));
    }

    #[test]
    fn a_long_list_stays_on_the_screen() {
        let mut many: Vec<Thread> = (0..30).map(|n| thread(&n.to_string(), n < 10)).collect();
        many[0].title = "x".repeat(80);
        let look = look(&many);
        assert_eq!(look.rows.iter().filter(|row| matches!(row, Row::Thread { .. })).count(), MOST_ROWS);
        assert_eq!(look.summary, "NB Code: 10 need you, 20 working");
        assert!(matches!(&look.rows[1], Row::Thread { label, .. } if label.chars().count() < 60));
    }
}
