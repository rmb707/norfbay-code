//! What someone does with the mouse and the keyboard, as single steps for the display.

use super::SIZE;
use serde::Deserialize;

/// A longer text would keep everything else waiting.
const LONGEST_TEXT: usize = 2_000;
/// Pictures are taken in between.
const LETTERS_AT_ONCE: usize = 16;
const MOST_NOTCHES: i32 = 20;

#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Button {
    #[default]
    Left = 1,
    Middle = 2,
    Right = 3,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Press {
    Move,
    Down,
    Up,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Modifier {
    Ctrl = 0xffe3,
    Alt = 0xffe9,
    Shift = 0xffe1,
    Super = 0xffeb,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case", deny_unknown_fields)]
pub enum Act {
    /// One part of a click or of dragging something.
    Pointer {
        press: Press,
        x: u32,
        y: u32,
        #[serde(default)]
        button: Button,
    },
    Click {
        x: u32,
        y: u32,
        #[serde(default)]
        button: Button,
        /// 2 for a double click.
        #[serde(default = "once")]
        count: u32,
    },
    /// In notches of the wheel, down and to the right.
    Scroll {
        x: u32,
        y: u32,
        #[serde(default)]
        dx: i32,
        #[serde(default)]
        dy: i32,
    },
    /// A key by the name browsers give it.
    Key {
        key: String,
        #[serde(default)]
        modifiers: Vec<Modifier>,
    },
    Text {
        text: String,
    },
}

fn once() -> u32 {
    1
}

/// Keys are named by the numbers that X11 has for what they type.
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Go(u16, u16),
    Down(u8),
    Up(u8),
    Press { symbol: u32, held: Vec<u32> },
    Type(Vec<u32>),
}

impl Act {
    pub fn steps(&self) -> Result<Vec<Step>, String> {
        match self {
            Self::Pointer { press, x, y, button } => {
                let to = go_to(*x, *y)?;
                Ok(match press {
                    Press::Move => vec![to],
                    Press::Down => vec![to, Step::Down(*button as u8)],
                    Press::Up => vec![to, Step::Up(*button as u8)],
                })
            }
            Self::Click { x, y, button, count } => {
                if !(1..=3).contains(count) {
                    return Err("A click counts one, two or three times.".into());
                }
                Ok([vec![go_to(*x, *y)?], clicks(*button as u8, *count)].concat())
            }
            Self::Scroll { x, y, dx, dy } => {
                // The wheel counts as four more buttons.
                let turn = |notches: i32, back: u8, on: u8| {
                    clicks(if notches < 0 { back } else { on }, notches.clamp(-MOST_NOTCHES, MOST_NOTCHES).unsigned_abs())
                };
                Ok([vec![go_to(*x, *y)?], turn(*dy, 4, 5), turn(*dx, 6, 7)].concat())
            }
            Self::Key { key, modifiers } => {
                let symbol = symbol(key).ok_or("There is no such key.")?;
                // A letter is already the one that Shift makes of it.
                let is_letter = key.chars().count() == 1 && key != " ";
                let held = modifiers.iter().filter(|held| !is_letter || **held != Modifier::Shift).map(|held| *held as u32);
                Ok(vec![Step::Press { symbol, held: held.collect() }])
            }
            Self::Text { text } => {
                if text.chars().count() > LONGEST_TEXT {
                    return Err(format!("The text is longer than {LONGEST_TEXT} characters. Type it in parts."));
                }
                let symbols: Vec<u32> = text.replace("\r\n", "\n").chars().filter_map(letter).collect();
                Ok(symbols.chunks(LETTERS_AT_ONCE).map(|symbols| Step::Type(symbols.into())).collect())
            }
        }
    }
}

fn clicks(button: u8, count: u32) -> Vec<Step> {
    (0..count).flat_map(|_| [Step::Down(button), Step::Up(button)]).collect()
}

fn go_to(x: u32, y: u32) -> Result<Step, String> {
    if x >= SIZE.0 || y >= SIZE.1 {
        return Err(format!("{x}, {y} is outside of the screen, which has {} × {} pixels.", SIZE.0, SIZE.1));
    }
    Ok(Step::Go(x as u16, y as u16))
}

const ENTER: u32 = 0xff0d;
const TAB: u32 = 0xff09;

fn letter(letter: char) -> Option<u32> {
    match letter {
        '\n' | '\r' => Some(ENTER),
        '\t' => Some(TAB),
        letter if letter.is_control() => None,
        letter if (letter as u32) < 0x100 => Some(letter as u32),
        letter => Some(0x0100_0000 | letter as u32),
    }
}

fn symbol(key: &str) -> Option<u32> {
    let mut letters = key.chars();
    if let (Some(only), None) = (letters.next(), letters.next()) {
        return letter(only);
    }
    Some(match key {
        "Enter" => ENTER,
        "Tab" => TAB,
        "Escape" => 0xff1b,
        "Backspace" => 0xff08,
        "Delete" => 0xffff,
        "Insert" => 0xff63,
        "Home" => 0xff50,
        "ArrowLeft" => 0xff51,
        "ArrowUp" => 0xff52,
        "ArrowRight" => 0xff53,
        "ArrowDown" => 0xff54,
        "PageUp" => 0xff55,
        "PageDown" => 0xff56,
        "End" => 0xff57,
        "ContextMenu" => 0xff67,
        _ => 0xffbd + (1..=12).find(|number| key == format!("F{number}"))?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn steps(act: Value) -> Result<Vec<Step>, String> {
        serde_json::from_value::<Act>(act).map_err(|e| e.to_string())?.steps()
    }

    #[tokio::test]
    async fn background_key_aliases_reach_the_desktop() {
        use axum::{
            Json, Router,
            routing::{get, post},
        };
        use std::collections::HashMap;

        // Exercise the MCP dispatcher and the desktop's own input decoder without sending a key to a real window.
        let (sent, mut received) = tokio::sync::mpsc::unbounded_channel();
        let app = Router::new()
            .route("/api/threads/thr_keys/state", get(|| async { Json(json!({"thread":{"project_id":"proj_keys"}})) }))
            .route("/api/projects/proj_keys/capabilities", get(|| async { Json(json!({})) }))
            .route(
                "/api/projects/proj_keys/threads/thr_keys/desktop/input",
                post(move |Json(request): Json<Value>| async move {
                    sent.send(request).unwrap();
                    Json(json!({"ok":true}))
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let who = HashMap::from([("NB_CODE_THREAD_ID".to_string(), "thr_keys".to_string())]);
        for (key, symbol, held) in [
            ("cmd+a", 0x61, vec![0xffeb]),
            ("option+b", 0x62, vec![0xffe9]),
            ("Esc", 0xff1b, vec![]),
            ("Return", 0xff0d, vec![]),
            ("Cmd+Option+Return", 0xff0d, vec![0xffeb, 0xffe9]),
        ] {
            let args = json!({"state_id":"window:desktop_keys:47","action":"key","key":key});
            let message = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"computer_act","arguments":args}});
            let reply = crate::nb_mcp::handle_for(who.clone(), &base, &Default::default(), message).await.unwrap();
            assert_eq!(reply["result"]["isError"], false, "{key}: {reply}");
            let mut input = received.try_recv().unwrap();
            assert_eq!(input["session"], "desktop_keys");
            assert_eq!(input["frame"], 47);
            assert_eq!(steps(input["act"].take()).unwrap(), [Step::Press { symbol, held }], "{key}");
        }
        server.abort();
    }

    #[test]
    fn what_someone_does_becomes_steps() {
        use Step::*;
        let done = |act| steps(act).unwrap();
        let press = |symbol, held: &[u32]| vec![Press { symbol, held: held.into() }];
        assert_eq!(done(json!({ "do": "pointer", "press": "down", "x": 3, "y": 4 })), [Go(3, 4), Down(1)]);
        assert_eq!(done(json!({ "do": "pointer", "press": "up", "x": 3, "y": 4, "button": "right" })), [Go(3, 4), Up(3)]);
        assert_eq!(done(json!({ "do": "click", "x": 0, "y": 0, "count": 2 })), [Go(0, 0), Down(1), Up(1), Down(1), Up(1)]);
        assert_eq!(done(json!({ "do": "scroll", "x": 1, "y": 1, "dx": 1, "dy": -1 })), [Go(1, 1), Down(4), Up(4), Down(7), Up(7)]);
        assert_eq!(done(json!({ "do": "scroll", "x": 1, "y": 1, "dy": i32::MIN })).len(), 41);
        assert_eq!(done(json!({ "do": "key", "key": "z", "modifiers": ["ctrl"] })), press(0x7a, &[0xffe3]));
        assert_eq!(done(json!({ "do": "key", "key": "Z", "modifiers": ["ctrl", "shift"] })), press(0x5a, &[0xffe3]));
        assert_eq!(done(json!({ "do": "key", "key": "Tab", "modifiers": ["shift"] })), press(0xff09, &[0xffe1]));
        assert_eq!(done(json!({ "do": "key", "key": "F12" })), press(0xffc9, &[]));
        assert_eq!(done(json!({ "do": "text", "text": "é\r\n\u{7}世" })), [Type(vec![0xe9, 0xff0d, 0x0100_4e16])]);
        assert_eq!(done(json!({ "do": "text", "text": "a".repeat(40) })).len(), 3);
    }

    #[test]
    fn what_makes_no_sense_is_refused() {
        for act in [
            json!({ "do": "click", "x": SIZE.0, "y": 0 }),
            json!({ "do": "click", "x": 0, "y": SIZE.1 }),
            json!({ "do": "click", "x": -1, "y": 0 }),
            json!({ "do": "click", "x": 0, "y": 0, "count": 1000 }),
            json!({ "do": "click", "x": 0, "y": 0, "button": "8" }),
            json!({ "do": "text", "text": "a".repeat(2_001) }),
            json!({ "do": "exec", "command": "id" }),
            json!({ "do": "key", "key": "a", "command": "id" }),
        ] {
            assert!(steps(act.clone()).is_err(), "{act}");
        }
        for key in ["F13", "F+1", "F01", "", "ab", "XF86Sleep", "\u{7}"] {
            assert!(steps(json!({ "do": "key", "key": key })).is_err(), "{key:?}");
        }
    }
}
