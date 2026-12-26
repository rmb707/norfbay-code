//! NB Code's own files that say what agents may do and which programs they get. A command can name one in many
//! ways, so each word is read as a path from every folder the command may be in by then.

use crate::shell_policy::{COMPUTED, VARIABLE, keeps_keys};
use std::cell::Cell;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;

/// The files right in NB Code's folder that agents may read: this one says how the last update went.
const OPEN_FILES: &[&str] = &["last-swap-result.json"];
/// How many texts one word is followed to, when a variable has several values.
const MOST_VALUES: usize = 64;
/// How many paths one command is followed to.
const MOST_PATHS: usize = 20_000;
/// No path is longer.
const MOST_CHARS: usize = 4096;
pub(crate) const MOST_FOLDERS: usize = 32;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Own {
    Setting,
    /// NB Code's folder as a whole, which has those files in it.
    Folder,
}

/// Where a shell is and what it knows, as far as its commands so far tell.
#[derive(Clone)]
pub(crate) struct Shell {
    /// The folders it can be in when the last command worked.
    pub here: Vec<String>,
    /// Those it can be in at all.
    any: Vec<String>,
    been: Vec<String>,
    variables: HashMap<String, Vec<String>>,
    /// How many paths were followed so far, in every bracket of the command.
    followed: Rc<Cell<usize>>,
}

/// Names of files with keys in them. A folder nobody knows only counts together with one of these.
const KEY_FILES: &[&str] = &["id_rsa", "id_ed25519", "id_ecdsa", "credentials", "config", "hosts.yml"];

impl Shell {
    pub(crate) fn new(folder: &Path) -> Self {
        let folder = vec![folder.to_string_lossy().into_owned()];
        Self { here: folder.clone(), any: folder.clone(), been: folder, variables: HashMap::new(), followed: Rc::default() }
    }

    /// Whether the last command worked no longer matters.
    pub(crate) fn whatever_happened(&mut self) {
        self.here.clone_from(&self.any);
    }

    /// `surely` when nothing but a missing folder can keep it from getting there.
    pub(crate) fn enter(&mut self, folder: Option<&str>, surely: bool) {
        if folder == Some("-") {
            self.any.clone_from(&self.been);
            return self.whatever_happened();
        }
        let mut to = vec![];
        for word in self.spell_out(folder.unwrap_or("~")) {
            // A folder that only the run can tell can also be one it has been in, as from `git rev-parse --show-toplevel`.
            if let Some(rest) = word.strip_prefix(COMPUTED).filter(|rest| rest.is_empty() || rest.starts_with('/')) {
                to.extend(places(&format!(".{rest}"), &self.been));
            }
            to.extend(places(&word, &self.here));
        }
        to.sort();
        to.dedup();
        // Never probe a remote share or device path: Windows would sign in there and stall if it is offline.
        let reachable = |place: &String| {
            let path = Path::new(on_disk(place));
            !nb_core::inside::is_far(path) && nb_core::inside::is_dir(path)
        };
        if surely && folder.is_some_and(is_plain) && to.iter().all(reachable) {
            self.any.clone_from(&to);
        }
        for place in &to {
            for known in [&mut self.any, &mut self.been] {
                if !known.contains(place) {
                    known.push(place.clone());
                }
            }
        }
        self.here = to;
    }

    /// Whether it can mean more than was looked at.
    pub(crate) fn is_lost(&self) -> bool {
        self.any.len() > MOST_FOLDERS || self.followed.get() > MOST_PATHS
    }

    /// Whether so many more paths can still be followed.
    fn follows(&self, paths: usize) -> bool {
        self.followed.set(self.followed.get().saturating_add(paths));
        self.followed.get() <= MOST_PATHS
    }

    /// Keeps `NAME=value`. A loop gives one name several values.
    pub(crate) fn assign(&mut self, assignment: &str) {
        let Some((name, value)) = assignment.split_once('=') else { return };
        let (name, adds) = name.strip_suffix('+').map_or((name, false), |name| (name, true));
        let mut values = self.spell_out(value);
        let known = self.variables.entry(name.into()).or_default();
        if adds && !known.is_empty() {
            let both = known.iter().flat_map(|start| values.iter().map(move |end| format!("{start}{end}")));
            values = both.filter(|text| text.len() <= MOST_CHARS).take(MOST_VALUES + 1).collect();
        }
        known.extend(values);
        if known.len() > MOST_VALUES {
            leave_out_most(known);
        }
        if known.len() > MOST_VALUES {
            known.truncate(MOST_VALUES);
            self.followed.set(usize::MAX);
        }
    }

    /// Whether the command itself gives this variable a value.
    pub(crate) fn sets(&self, name: &str) -> bool {
        self.variables.contains_key(name)
    }

    /// Everything the word can stand for, and as full paths too.
    pub(crate) fn every(&self, word: &str) -> Vec<String> {
        let mut all: Vec<String> = self.spell_out(word).iter().flat_map(|word| self.each_in_braces(word)).collect();
        if !self.follows(all.len() * self.here.len()) {
            return all;
        }
        all.extend(all.iter().flat_map(|word| places(word, &self.here)).collect::<Vec<_>>());
        all
    }

    /// The word with its variables filled in. What only the run can tell stays `COMPUTED`.
    fn spell_out(&self, word: &str) -> Vec<String> {
        if self.sets("HOME")
            && let Some(rest) = word.strip_prefix('~').filter(|rest| rest.is_empty() || rest.starts_with('/'))
        {
            return self.spell_out(&format!("{VARIABLE}{{HOME}}{rest}"));
        }
        let mut all = vec![String::new()];
        let mut rest = word;
        while let Some(at) = rest.find(VARIABLE) {
            all.iter_mut().for_each(|text| text.push_str(&rest[..at]));
            rest = &rest[at + VARIABLE.len_utf8()..];
            let in_braces = rest.strip_prefix('{').and_then(up_to_closing);
            let is_special = rest.starts_with(['?', '@', '*', '#', '$', '!', '-']);
            let (inside, after) = in_braces.unwrap_or_else(|| rest.split_at(if is_special { 1 } else { name_length(rest) }));
            rest = after;
            let (name, more) = inside.split_at(name_length(inside));
            let mut values = match name {
                "HOME" => vec![home()],
                "PWD" => self.here.clone(),
                "OLDPWD" => self.been.clone(),
                "TMPDIR" => vec![std::env::temp_dir().to_string_lossy().into_owned()],
                _ if self.sets(name) => vec![],
                _ => vec![COMPUTED.into()],
            };
            values.extend(self.variables.get(name).into_iter().flatten().cloned());
            // `${NAME:-other}` can also be the other one. What `${NAME%…}` cuts off isn't worked out.
            if let Some(other) = [":-", ":=", ":+", "-", "=", "+"].iter().find_map(|mark| more.strip_prefix(mark)) {
                values.extend(self.spell_out(&other.replace(['"', '\''], "")));
            } else if !more.is_empty() {
                values = vec![COMPUTED.into()];
            }
            if all.len() * values.len() > MOST_VALUES {
                leave_out_most(&mut values);
            }
            if all.len() * values.len() > MOST_VALUES {
                self.followed.set(usize::MAX);
                values.truncate(1);
            }
            all = all.iter().flat_map(|text| values.iter().map(move |value| format!("{text}{value}"))).collect();
            all.retain(|text| text.len() <= MOST_CHARS);
            if all.is_empty() {
                return vec![COMPUTED.into()];
            }
        }
        all.iter_mut().for_each(|text| text.push_str(rest));
        all
    }

    /// What of NB Code a word of a command means, or a part of it as in `--output=…` and `-o…`.
    pub(crate) fn names(&self, word: &str) -> Option<Own> {
        let value = word.split_once('=').map(|(_, value)| value);
        let option = word.starts_with('-') && !word.starts_with("--");
        let joined = word.char_indices().filter(|_| option).skip(2).take(8).map(|(at, _)| &word[at..]);
        let words = [Some(word), value].into_iter().flatten().chain(joined);
        let words: Vec<String> = words.flat_map(|word| self.spell_out(word)).flat_map(|word| self.each_in_braces(&word)).collect();
        if !self.follows(words.len() * self.here.len()) {
            return None;
        }
        let mut found = words.iter().filter_map(|word| named_by(word, &self.here)).collect::<Vec<_>>();
        found.sort_by_key(|own| *own == Own::Folder);
        found.into_iter().next()
    }

    /// `a{b,c}` stands for `ab` and `ac`.
    fn each_in_braces(&self, word: &str) -> Vec<String> {
        if word.len() > MOST_CHARS {
            return vec![word.into()];
        }
        let mut done = vec![];
        let mut open = vec![word.to_string()];
        while let Some(word) = open.pop() {
            match word.match_indices('{').find_map(|(start, _)| braces_at(&word, start)) {
                Some((before, choices, after)) => {
                    if done.len() + open.len() + choices.len() > MOST_VALUES {
                        // With quotes or spaces in it, such a list is a text like JSON. What it names is looked at all the same.
                        if !word.contains(['"', ' ', '\n']) {
                            self.followed.set(usize::MAX);
                        }
                        done.push(word.replace(['{', ',', '}', '"', ' ', '\n'], "/"));
                        break;
                    }
                    open.extend(choices.iter().map(|choice| format!("{before}{choice}{after}")));
                }
                None => done.push(word),
            }
        }
        done
    }
}

/// Of too many values, keeps those that name a file of interest by themselves. `COMPUTED` stands for the others.
fn leave_out_most(values: &mut Vec<String>) {
    values.retain(|value| keeps_keys(value) || value.contains('/') && value.ends_with(".json"));
    values.insert(0, COMPUTED.into());
}

fn name_length(text: &str) -> usize {
    text.find(|c: char| !c.is_ascii_alphanumeric() && c != '_').unwrap_or(text.len())
}

/// What is before and after the `}` of a variable, which may have others in it.
fn up_to_closing(text: &str) -> Option<(&str, &str)> {
    let (mut open, mut last) = (1, ' ');
    for (at, c) in text.char_indices() {
        match c {
            '{' if last == VARIABLE => open += 1,
            '}' if open == 1 => return Some((&text[..at], &text[at + 1..])),
            '}' => open -= 1,
            _ => {}
        }
        last = c;
    }
    None
}

/// Whether a folder is where its name says: without patterns, or a way back out of a folder that may be missing.
fn is_plain(folder: &str) -> bool {
    let folder = folder.strip_prefix('~').filter(|rest| rest.is_empty() || rest.starts_with('/')).unwrap_or(folder);
    let mut parts = folder.split('/').skip_while(|part| matches!(*part, "" | "." | ".."));
    folder.chars().all(|c| c.is_alphanumeric() || "._-/".contains(c)) && !parts.any(|part| part == "..")
}

/// What is before, in and after the list of choices that starts here.
fn braces_at(word: &str, start: usize) -> Option<(&str, Vec<&str>, &str)> {
    let (mut depth, mut from, mut choices) = (0, start + 1, vec![]);
    for (at, c) in word[start..].char_indices().map(|(at, c)| (start + at, c)) {
        match c {
            '{' => depth += 1,
            ',' if depth == 1 => {
                choices.push(&word[from..at]);
                from = at + 1;
            }
            '}' if depth == 1 => {
                choices.push(&word[from..at]);
                return (choices.len() > 1).then(|| (&word[..start], choices, &word[at + 1..]));
            }
            '}' => depth -= 1,
            _ => {}
        }
    }
    None
}

/// Whether `text` names one of those files by its full path anywhere, as in `open('/Users/me/.nb-code/settings.json')`.
pub(crate) fn names_setting(text: &str) -> bool {
    let text = format!("/{}", text.to_lowercase().replace(['\\', ':'], "/"));
    text.match_indices("/.nb-code/").any(|(at, found)| {
        let inside = text[at + found.len()..].trim_start_matches("./");
        let mut in_braces = false;
        let end = inside.find(|c: char| {
            let listed = in_braces && ",}".contains(c);
            in_braces = c == '{' || in_braces && c != '}';
            !(c.is_alphanumeric() || "._-*?{[]".contains(c) || listed)
        });
        let end = end.unwrap_or(inside.len());
        !inside[end..].starts_with('/') && may_be_setting(&inside[..end])
    })
}

/// What of NB Code a path means.
pub(crate) fn named_by(path: &str, from: &[String]) -> Option<Own> {
    let own = [nb_core::nb_home_dir().to_string_lossy().to_lowercase(), format!("{}/.nb-code", home()).to_lowercase()];
    let own = own.map(|folder| plain(&folder));
    let mut whole = false;
    for place in places(path, from) {
        let place = place.to_lowercase();
        if own.iter().any(|folder| fits(&place.replace(COMPUTED, "*"), folder)) {
            whole = true;
        } else if let Some((folder, file)) = place.rsplit_once('/')
            && may_be_setting(file)
            && own.iter().any(|own| fits(folder, own))
        {
            return Some(Own::Setting);
        }
    }
    whole.then_some(Own::Folder)
}

fn home() -> String {
    plain(&std::env::home_dir().unwrap_or_default().to_string_lossy())
}

/// A full path as Windows knows it. Drive paths start with a `/` here; UNC paths (`//server/...`) stay as they are.
pub(crate) fn on_disk(path: &str) -> &str {
    if cfg!(windows)
        && let Some(rest) = path.strip_prefix('/')
        && rest.len() >= 2
        && rest.as_bytes()[0].is_ascii_alphabetic()
        && rest.as_bytes()[1] == b':'
    {
        rest
    } else {
        path
    }
}

/// Every full path that `word` can stand for, without `.` and `..`.
fn places(word: &str, from: &[String]) -> Vec<String> {
    let word = word.replace('\\', "/");
    let word = word.strip_prefix("file://").unwrap_or(&word);
    // A folder that only the run can tell is most likely the one it is in. In a name it can be anything.
    let word = match word.strip_prefix(COMPUTED).filter(|rest| rest.starts_with('/')) {
        Some(rest) => format!(".{rest}"),
        None => word.to_string(),
    };
    let after = |start: &str| word.strip_prefix(start).filter(|rest| rest.is_empty() || rest.starts_with('/'));
    if let Some(rest) = after("~") {
        return vec![plain(&format!("{}{rest}", home()))];
    }
    if word.starts_with('/') || word.as_bytes().get(1) == Some(&b':') {
        return vec![plain(&word)];
    }
    let rest = after("~+").unwrap_or(&word);
    from.iter().map(|folder| plain(&format!("{folder}/{rest}"))).collect()
}

fn plain(path: &str) -> String {
    let path = path.replace('\\', "/");
    let (body, is_unc) = if cfg!(windows) && path.starts_with("//") && !path.starts_with("///") {
        let rest = &path[2..];
        if let Some(after) = rest.strip_prefix("?/").or_else(|| rest.strip_prefix("./")) {
            if let Some(unc) = after.get(..4).filter(|s| s.eq_ignore_ascii_case("unc/")).map(|_| &after[4..]) {
                (unc, true)
            } else {
                (path.as_str(), false)
            }
        } else {
            (rest, true)
        }
    } else {
        (path.as_str(), false)
    };
    let mut parts: Vec<&str> = vec![];
    let min_parts = if is_unc { 2 } else { 0 };
    for part in body.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.len() > min_parts {
                    parts.pop();
                }
            }
            part => parts.push(part),
        }
    }
    if is_unc {
        return format!("//{}", parts.join("/"));
    }
    let path = format!("/{}", parts.join("/"));
    if cfg!(windows) && path.len() > 1 { with_disk(&path) } else { path }
}

/// Git Bash has other names for the same places: `/c/Users`, `/cygdrive/c/Users` and `//?/C:/Users` are `/C:/Users`, and
/// `/tmp` is the temporary folder of Windows.
fn with_disk(path: &str) -> String {
    let parts: Vec<&str> = path[1..].split('/').collect();
    let (disk, rest) = match parts[..] {
        ["tmp", ref rest @ ..] => {
            let folder = std::env::temp_dir().to_string_lossy().replace('\\', "/");
            return format!("/{}/{}", folder.trim_end_matches('/'), rest.join("/")).trim_end_matches('/').into();
        }
        ["proc", "cygdrive", disk, ref rest @ ..] | ["cygdrive", disk, ref rest @ ..] => (disk, rest),
        ["?", disk, ref rest @ ..] if disk.ends_with(':') => (disk, rest),
        _ => (parts[0], &parts[1..]),
    };
    // A pattern can mean the letter of a disk as well.
    let letter = disk.len() == 1 && disk.chars().all(|c| c.is_ascii_alphabetic()) || disk.contains(['*', '?', '[', COMPUTED]);
    let colon = if letter && !disk.contains(':') { ":" } else { "" };
    format!("/{disk}{colon}/{}", rest.join("/")).trim_end_matches('/').into()
}

/// A name, or a pattern for names, of a file such as those.
fn may_be_setting(file: &str) -> bool {
    let end = file.rfind(['*', '?', ']', '}', COMPUTED]).map(|at| &file[at + 1..]);
    !OPEN_FILES.contains(&file) && (file.ends_with(".json") || end.is_some_and(|end| ".json".ends_with(end)))
}

/// Whether a path with the shell's patterns in it can mean `real`.
fn fits(pattern: &str, real: &str) -> bool {
    pattern.split('/').count() == real.split('/').count()
        && pattern.split('/').zip(real.split('/')).all(|(part, name)| {
            // A pattern leaves out hidden names, unless it says the dot.
            let says_dot = part.starts_with(['.', COMPUTED]) || part.starts_with('{') && (part.starts_with("{.") || part.contains(",."));
            (says_dot || !name.starts_with('.')) && name_fits(part, name)
        })
}

/// Whether what `wanted` names in the home folder, such as `.config/gh/`, can be meant by a path with patterns in it.
pub(crate) fn fits_at_home(path: &str, wanted: &str) -> bool {
    if !path.contains(['*', '?', '[', COMPUTED]) {
        return false;
    }
    let (path, home) = (path.to_lowercase(), home().to_lowercase());
    let rest = path.strip_prefix("~/").map(str::to_string).or_else(|| {
        let (parts, own): (Vec<&str>, Vec<&str>) = (path.split('/').collect(), home.split('/').collect());
        let is_home = parts.len() > own.len() && own.iter().zip(&parts).all(|(own, part)| name_fits(part, own));
        is_home.then(|| parts[own.len()..].join("/"))
    });
    let Some(rest) = rest else { return false };
    let parts: Vec<&str> = rest.split('/').collect();
    let wanted: Vec<&str> = wanted.trim_end_matches('/').split('/').collect();
    parts.len() >= wanted.len()
        && parts.iter().zip(&wanted).enumerate().all(|(at, (part, name))| match part.trim_matches(COMPUTED) {
            // `cat ~/$file` and `cat ~/$folder/README.md` are most likely about ordinary files.
            "" => {
                let file = parts.last().filter(|_| !part.is_empty() && at + 1 < parts.len());
                file.is_some_and(|file| KEY_FILES.iter().any(|key| name_fits(file, key)))
            }
            _ => (part.starts_with(['.', COMPUTED]) || !name.starts_with('.')) && name_fits(part, name),
        })
}

#[derive(PartialEq, Clone, Copy)]
enum Piece {
    Is(char),
    One,
    Any,
}

fn name_fits(pattern: &str, name: &str) -> bool {
    let mut pieces: Vec<Piece> = vec![];
    let mut rest = pattern;
    while let Some(c) = rest.chars().next() {
        let close = match c {
            '[' => rest.find(']'),
            '{' => rest.find('}'),
            _ => None,
        };
        rest = &rest[close.map_or(c.len_utf8(), |end| end + 1)..];
        match c {
            '?' => pieces.push(Piece::One),
            '[' if close.is_some() => pieces.push(Piece::One),
            // What the braces list isn't looked at. It may be anything, as for a star.
            '*' | '{' | COMPUTED if c != '{' || close.is_some() => {
                if pieces.last() != Some(&Piece::Any) {
                    pieces.push(Piece::Any);
                }
            }
            c => pieces.push(Piece::Is(c)),
        }
    }
    let name: Vec<char> = name.chars().collect();
    // Which starts of the name the pieces so far can stand for.
    let mut fits: Vec<bool> = (0..=name.len()).map(|at| at == 0).collect();
    for piece in pieces {
        fits = match piece {
            Piece::Any => fits
                .iter()
                .scan(false, |any, fit| {
                    Some({
                        *any |= fit;
                        *any
                    })
                })
                .collect(),
            piece => {
                (0..=name.len()).map(|at| at > 0 && fits[at - 1] && (piece == Piece::One || piece == Piece::Is(name[at - 1]))).collect()
            }
        };
        if !fits.contains(&true) {
            return false;
        }
    }
    fits[name.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_on_windows_has_one_name() {
        for name in ["/c/Users/ann/x", "/cygdrive/c/Users/ann/x", "/proc/cygdrive/c/Users/ann/x", "/?/c:/Users/ann/x", "/c:/Users/ann/x"] {
            assert_eq!(with_disk(name), "/c:/Users/ann/x", "{name}");
        }
        assert_eq!((with_disk("/c").as_str(), with_disk("/usr/bin").as_str()), ("/c:", "/usr/bin"));
        // Whatever a pattern means here, the settings are among it.
        assert!(
            ["/?/nb/settings.json", "/*/nb/settings.json", "/[c]/nb/settings.json"]
                .iter()
                .all(|name| fits(&with_disk(name), "/c:/nb/settings.json"))
        );
        assert!(!with_disk("/tmp/x").starts_with("/tmp:"));
    }

    #[cfg(windows)]
    #[test]
    fn network_shares_keep_their_slashes_without_calling_the_network() {
        for raw in ["//server/share/copy", r"\\server\share\copy", "//?/UNC/server/share/copy", r"\\?\UNC\server\share\copy"] {
            assert_eq!(on_disk(&plain(raw)), "//server/share/copy", "{raw}");
        }
        assert_eq!(on_disk(&plain("//server/share/copy/a/..")), "//server/share/copy");
        assert_eq!(on_disk(&plain("//server/share/copy/../../..")), "//server/share");
        assert_eq!(on_disk(&plain("//?/C:/work/x")), "C:/work/x");
        assert_eq!(on_disk(&plain("//./C:/copy")), "C:/copy");
        assert_eq!(on_disk(&plain(r"\\.\C:\copy")), "C:/copy");
        assert_eq!(on_disk(&plain("//./UNC/server/share/copy")), "//server/share/copy");
        assert_eq!(on_disk(&plain("//s/share/copy")), "//s/share/copy");

        let from = std::path::Path::new(r"C:\project");
        for line in
            ["cd //server/share/copy && npm test", r"cd '\\server\share\copy' && npm test", "git --work-tree=//server/share/copy status"]
        {
            let mut cmds = Vec::new();
            assert!(crate::shell_policy::parse(line, &crate::shell_policy::Cmd::default(), 0, &mut cmds).is_some(), "{line}");
            let named = crate::shell_policy::named_folders(&cmds, from);
            assert!(named.contains(std::path::Path::new("//server/share/copy")), "{line}: {named:?}");
            assert!(!named.contains(std::path::Path::new("server/share/copy")), "{line}: {named:?}");
        }
    }
}
