//! The keys of every command. The list of commands and their standard keys is shared with the page; what the
//! user changed is in `shortcuts.json`, a file they can edit too.
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};

const COMMANDS: &str = include_str!("../../../apps/web/src/keyboard/commands.json");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Command {
    pub id: String,
    pub group: String,
    pub label: String,
    /// `mod` is ⌘ on a Mac and Ctrl elsewhere.
    pub keys: Vec<String>,
}

/// What was changed, by command. An empty text means no keys at all.
type Changed = BTreeMap<String, Value>;

#[derive(Debug, Default, PartialEq, Serialize)]
pub struct Shortcuts {
    pub changed: BTreeMap<String, String>,
    /// Lines of the file that can't be used, each with the reason. The standard keys count for those.
    pub problems: Vec<String>,
}

pub fn commands() -> &'static [Command] {
    static ALL: LazyLock<Vec<Command>> = LazyLock::new(|| serde_json::from_str(COMMANDS).expect("the list of commands is valid"));
    &ALL
}

pub fn shortcuts_path() -> PathBuf {
    crate::nb_home_dir().join("shortcuts.json")
}

/// One spelling for "Shift + Cmd + K" and "mod+shift+k".
fn normal(keys: &str) -> Result<String> {
    let mut parts: Vec<String> = keys.to_lowercase().split('+').map(|part| part.trim().to_string()).collect();
    // "mod++" ends in the plus key itself.
    if keys.trim_end().ends_with('+') {
        parts.truncate(parts.len().saturating_sub(2));
        parts.push("+".into());
    }
    let Some(key) = parts.pop().filter(|key| !key.is_empty()) else { bail!("“{keys}” has no key") };
    let (mut main, mut alt, mut shift) = (false, false, false);
    for part in parts {
        match part.as_str() {
            "mod" | "cmd" | "command" | "ctrl" | "control" | "meta" | "⌘" => main = true,
            "alt" | "option" | "opt" | "⌥" => alt = true,
            "shift" | "⇧" => shift = true,
            _ => bail!("“{part}” in “{keys}” is not a key to hold down. Use mod, alt and shift"),
        }
    }
    let function = key.strip_prefix('f').and_then(|n| n.parse::<u8>().ok()).is_some_and(|n| (1..=24).contains(&n));
    let named = [
        "enter",
        "space",
        "tab",
        "backspace",
        "delete",
        "home",
        "end",
        "pageup",
        "pagedown",
        "arrowup",
        "arrowdown",
        "arrowleft",
        "arrowright",
    ];
    if key.chars().count() != 1 && !function && !named.contains(&key.as_str()) {
        bail!("“{key}” is not a key. Letters, digits, signs, f1 to f24, enter, space, tab and the arrows are");
    }
    if !main && !function {
        bail!("“{keys}” is needed for typing. Hold down ⌘ or Ctrl with it, or use a key from F1 to F24");
    }
    let held = [(main, "mod+"), (alt, "alt+"), (shift, "shift+")];
    Ok(held.iter().filter(|(on, _)| *on).map(|(_, name)| *name).collect::<String>() + &key)
}

/// Keys that never reach NB Code, or that every text box needs.
fn taken_elsewhere(keys: &str) -> Option<&'static str> {
    Some(match keys {
        "mod+c" | "mod+v" | "mod+x" | "mod+a" | "mod+z" | "mod+shift+z" | "mod+y" => "copies, pastes, selects or undoes in every text box",
        "mod+w" | "mod+shift+w" | "mod+q" => "closes the window",
        "mod+t" | "mod+shift+t" | "mod+shift+n" => "opens a tab or window in a browser",
        "mod+h" | "mod+m" | "mod+space" | "mod+tab" | "mod+shift+tab" => "belongs to the system",
        "mod+r" | "mod+shift+r" => "loads the page again",
        "mod+0" | "mod+=" | "mod++" | "mod+-" | "mod+shift+=" | "mod+shift++" => "changes the zoom",
        _ if keys.strip_prefix("mod+alt+").is_some_and(|key| key.len() == 1 && key.as_bytes()[0].is_ascii_digit()) => {
            "switches between profiles"
        }
        _ => return None,
    })
}

fn keys_of(command: &Command, changed: &BTreeMap<String, String>) -> Vec<String> {
    match changed.get(&command.id) {
        Some(keys) => Some(keys.clone()).filter(|keys| !keys.is_empty()).into_iter().collect(),
        None => command.keys.clone(),
    }
}

fn user_of<'a>(keys: &str, changed: &BTreeMap<String, String>, except: &str) -> Option<&'a Command> {
    commands().iter().find(|command| command.id != except && keys_of(command, changed).iter().any(|has| has == keys))
}

fn read(file: Changed) -> Shortcuts {
    let mut found = Shortcuts::default();
    let mut wanted = Vec::new();
    for (id, keys) in file {
        if !commands().iter().any(|command| command.id == id) {
            found.problems.push(format!("“{id}” is not a command"));
            continue;
        }
        match keys.as_str() {
            _ if keys.is_null() || keys == "" => {
                found.changed.insert(id, String::new());
            }
            Some(text) => match normal(text) {
                Ok(keys) => match taken_elsewhere(&keys) {
                    Some(what) => found.problems.push(format!("{id}: {keys} {what}")),
                    None => wanted.push((id, keys)),
                },
                Err(error) => found.problems.push(format!("{id}: {error}")),
            },
            None => found.problems.push(format!("{id}: the keys have to be a text such as \"mod+shift+k\"")),
        }
    }
    // Two commands that trade their keys are fine, so everything counts before anything is compared.
    let all: BTreeMap<String, String> = found.changed.clone().into_iter().chain(wanted.iter().cloned()).collect();
    for (id, keys) in wanted {
        match user_of(&keys, &all, &id) {
            Some(other) if other.id < id || !all.contains_key(&other.id) => {
                found.problems.push(format!("{id}: {keys} already belongs to “{}”", other.label))
            }
            _ => {
                found.changed.insert(id, keys);
            }
        }
    }
    found
}

pub fn shortcuts() -> Shortcuts {
    let path = shortcuts_path();
    // The page says so. Reading it as empty would look as if every change was lost.
    if let Ok(text) = std::fs::read(&path)
        && let Err(error) = serde_json::from_slice::<Changed>(&text)
    {
        return Shortcuts { problems: vec![format!("{} can't be read: {error}", path.display())], ..Default::default() };
    }
    read(crate::files::read(&path))
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Saved,
    /// Another command has these keys. Nothing was changed.
    Belongs {
        id: String,
        label: String,
    },
}

/// Gives a command other keys: `Some("")` for none, `None` for the standard ones. With `take`, a command that
/// has the keys now loses them.
pub fn set_shortcut(id: &str, keys: Option<&str>, take: bool) -> Result<Outcome> {
    static TURN: Mutex<()> = Mutex::new(());
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let Some(command) = commands().iter().find(|command| command.id == id) else { bail!("There is no command “{id}”.") };
    let current = shortcuts();
    // Saving over a file with a typing mistake in it would throw away the rest of it.
    if current.changed.is_empty() && current.problems.iter().any(|problem| problem.contains("can't be read")) {
        bail!("{}. Correct the file, or delete it to go back to the standard keys.", current.problems[0]);
    }
    let mut changed = current.changed;
    let wanted = match keys {
        None => {
            changed.remove(id);
            command.keys.clone()
        }
        Some("") => {
            changed.insert(id.into(), String::new());
            vec![]
        }
        Some(keys) => {
            let keys = normal(keys)?;
            if let Some(what) = taken_elsewhere(&keys) {
                bail!("These keys can't be used: {} {what}.", shown(&keys));
            }
            changed.insert(id.into(), keys.clone());
            vec![keys]
        }
    };
    for keys in &wanted {
        while let Some(other) = user_of(keys, &changed, id) {
            if !take {
                return Ok(Outcome::Belongs { id: other.id.clone(), label: other.label.clone() });
            }
            changed.insert(other.id.clone(), String::new());
        }
    }
    // What equals the standard follows it when a later version changes it.
    changed.retain(|id, keys| !commands().iter().any(|command| command.id == *id && command.keys == [keys.as_str()]));
    crate::files::write(&shortcuts_path(), &changed)?;
    Ok(Outcome::Saved)
}

pub fn reset_shortcuts() -> Result<()> {
    crate::files::write(&shortcuts_path(), &Changed::new())
}

/// As they are written on the keys of this computer.
pub fn shown(keys: &str) -> String {
    let names: [(&str, &str); 3] = if cfg!(target_os = "macos") {
        [("mod+", "⌘"), ("alt+", "⌥"), ("shift+", "⇧")]
    } else {
        [("mod+", "Ctrl+"), ("alt+", "Alt+"), ("shift+", "Shift+")]
    };
    let mut rest = keys;
    let mut text = String::new();
    for (name, sign) in names {
        if let Some(after) = rest.strip_prefix(name) {
            text += sign;
            rest = after;
        }
    }
    text + &rest.to_uppercase()
}

/// Every command with its keys, for `nb_shortcuts`.
pub fn shortcut_table() -> Value {
    let changed = shortcuts().changed;
    let rows = commands().iter().map(|command| {
        let keys = keys_of(command, &changed);
        serde_json::json!({ "id": command.id, "does": command.label, "keys": keys.iter().map(|keys| shown(keys)).collect::<Vec<_>>(), "standard": !changed.contains_key(&command.id) })
    });
    rows.collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn file(value: Value) -> Shortcuts {
        read(serde_json::from_value(value).unwrap())
    }

    #[test]
    fn standard_keys_are_valid_and_nobody_shares_them() {
        for command in commands() {
            for keys in &command.keys {
                assert_eq!(&normal(keys).unwrap(), keys);
                assert!(taken_elsewhere(keys).is_none(), "{keys}");
                assert!(user_of(keys, &BTreeMap::new(), &command.id).is_none(), "{keys} is there twice");
            }
        }
    }

    #[test]
    fn keys_are_read_however_a_person_writes_them() {
        for (written, expected) in [
            ("Shift + Cmd + K", "mod+shift+k"),
            ("ctrl+,", "mod+,"),
            ("⌘+⌥+ArrowUp", "mod+alt+arrowup"),
            ("F5", "f5"),
            ("mod++", "mod++"),
            ("shift+f12", "shift+f12"),
        ] {
            assert_eq!(normal(written).unwrap(), expected);
        }
        for wrong in ["", "k", "shift+k", "alt+k", "mod+", "mod+foo", "super+k", "f99", "enter"] {
            assert!(normal(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_file_with_mistakes_keeps_what_is_right() {
        let found = file(json!({ "settings": "mod+;", "terminal": null, "teminal": "mod+u", "browser": "b", "diff": "mod+k", "split": 7 }));
        assert_eq!(found.changed, BTreeMap::from([("settings".into(), "mod+;".into()), ("terminal".into(), String::new())]));
        assert_eq!(found.problems.len(), 4, "{:?}", found.problems);
        assert!(found.problems.iter().any(|problem| problem == "diff: mod+k already belongs to “Search and commands”"));
        let traded = file(json!({ "palette": "mod+,", "settings": "mod+k" }));
        assert_eq!((traded.changed.len(), traded.problems.len()), (2, 0));
        let same = file(json!({ "palette": "mod+u", "settings": "mod+u" }));
        assert_eq!((same.changed.len(), same.problems.len()), (1, 1), "the first one keeps them");
    }

    /// One test, because all of them share the file.
    #[test]
    fn changing_keys_is_saved_and_says_who_has_them() {
        let now = || shortcuts().changed;
        reset_shortcuts().unwrap();
        assert_eq!(set_shortcut("settings", Some("Cmd+;"), false).unwrap(), Outcome::Saved);
        assert_eq!(now()["settings"], "mod+;");
        let belongs = set_shortcut("terminal", Some("mod+;"), false).unwrap();
        assert_eq!(belongs, Outcome::Belongs { id: "settings".into(), label: "Settings".into() });
        assert!(!now().contains_key("terminal"));
        set_shortcut("terminal", Some("mod+;"), true).unwrap();
        assert_eq!((now()["terminal"].as_str(), now()["settings"].as_str()), ("mod+;", ""), "the other one has none now");
        // Going back can find its keys in use too.
        set_shortcut("palette", Some("mod+j"), false).unwrap();
        assert!(matches!(set_shortcut("terminal", None, false).unwrap(), Outcome::Belongs { .. }));
        set_shortcut("terminal", None, true).unwrap();
        assert_eq!((now().get("terminal"), now()["palette"].as_str()), (None, ""));
        set_shortcut("palette", Some("mod+k"), false).unwrap();
        assert!(!now().contains_key("palette"), "the standard keys are no change");
        for refused in ["mod+c", "mod+w", "mod+alt+3", "mod+0", "k"] {
            assert!(set_shortcut("settings", Some(refused), true).is_err(), "{refused}");
        }
        assert!(set_shortcut("nothing", None, false).is_err());

        std::fs::write(shortcuts_path(), "{ \"settings\": \"mod+;\", }").unwrap();
        assert!(shortcuts().problems[0].contains("can't be read"));
        assert!(set_shortcut("settings", None, false).is_err());
        assert!(std::fs::read_to_string(shortcuts_path()).unwrap().contains("mod+;"), "the file is left as it is");
        reset_shortcuts().unwrap();
        assert_eq!(shortcuts(), Shortcuts::default());
    }
}
