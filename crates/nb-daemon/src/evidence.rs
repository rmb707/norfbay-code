//! What an answer rests on: the pictures it shows and the pages it links to. An agent says quickly that it has looked at
//! something, so NB Code compares that with what it did.

use nb_core::inside;
use regex::Regex;
use serde_json::Value;
use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::SystemTime;

static PICTURE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"!\[[^\]]*\]\((?:<([^>]+)>|([^)\s]+))[^)]*\)").expect("a valid pattern"));
static LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"https?://[^\s<>"'`\\)\]}]+"#).expect("a valid pattern"));

/// The pictures an answer shows, as it names them, and the files they are.
fn pictures<'a>(answer: &'a str, folder: &Path) -> Vec<(&'a str, PathBuf)> {
    let named = PICTURE.captures_iter(answer).filter_map(|found| found.get(1).or(found.get(2))).map(|name| name.as_str());
    let home = PathBuf::from(std::env::var("HOME").unwrap_or_default());
    named
        .filter_map(|name| {
            let path = name.strip_prefix("file://").unwrap_or(name);
            let (from, path) = path.strip_prefix("~/").map_or((folder, path), |rest| (&*home, rest));
            Some((name, inside::join(from, path).ok()?))
        })
        .collect()
}

/// Whether a file is a picture, whatever it is called.
fn is_picture(file: &Path) -> bool {
    let mut start = [0u8; 12];
    inside::open(file).and_then(|mut file| file.read_exact(&mut start)).is_ok()
        && (start.starts_with(b"\x89PNG")
            || start.starts_with(b"\xff\xd8\xff")
            || start.starts_with(b"GIF8")
            || (start.starts_with(b"RIFF") && &start[8..] == b"WEBP"))
}

/// Whether an answer shows a picture that was made since the task `began`, and what is wrong with those it shows if not.
pub fn shows_a_picture(answer: &str, folder: &Path, began: SystemTime) -> Result<usize, String> {
    let shown = pictures(answer, folder);
    let made = |file: &Path| inside::metadata(file).and_then(|meta| meta.modified()).is_ok_and(|made| made >= began);
    let new = shown.iter().filter(|(_, file)| is_picture(file) && made(file)).count();
    match shown.first() {
        _ if new > 0 => Ok(new),
        None => Err("the answer shows no picture".into()),
        Some((name, file)) if !inside::is_file(file) => Err(format!("there is no picture at `{name}`")),
        Some((name, file)) if !is_picture(file) => Err(format!("`{name}` is no picture")),
        Some((name, _)) => Err(format!("`{name}` is older than this task")),
    }
}

/// Brings the pictures of an answer that are in `folder` to where they stay, because that folder goes. Returns the answer
/// with their new places.
pub fn keep_pictures(answer: &str, folder: &Path) -> String {
    let media = nb_core::nb_home_dir().join("media");
    let mut kept = answer.to_string();
    let Ok(real) = inside::real(folder) else { return kept };
    for (name, file) in pictures(answer, folder) {
        let Ok(file) = inside::real(&file) else { continue };
        let ending = file.extension().map_or_else(|| "png".into(), |ending| ending.to_string_lossy().into_owned());
        let stays = media.join(format!("{}.{ending}", nb_core::new_id("shown")));
        let brought = file.starts_with(&real) && is_picture(&file) && std::fs::create_dir_all(&media).is_ok();
        let copy = || inside::place(&file)?.copy_to(&inside::place(&stays)?);
        if brought && copy().is_ok() {
            kept = kept.replace(name, &stays.to_string_lossy());
        }
    }
    kept
}

/// The same page has more than one address: with and without `www.`, a place on it, and what some sites do to theirs.
fn page(link: &str) -> String {
    let link = link.trim_end_matches(['.', ',', ';', ':', '!', '?', '*', '_']);
    let link = link.split_once("://").map_or(link, |(_, rest)| rest).split('#').next().unwrap_or_default().trim_end_matches('/');
    let link = link.strip_prefix("www.").unwrap_or(link);
    let (site, path) = link.split_once('/').unwrap_or((link, ""));
    let site = site.to_lowercase();
    match (site.as_str(), path.split('/').collect::<Vec<_>>().as_slice()) {
        ("raw.githubusercontent.com", [owner, project, "refs", "heads", place @ ..] | [owner, project, place @ ..]) => {
            format!("github.com/{owner}/{project}/blob/{}", place.join("/"))
        }
        ("arxiv.org", ["abs" | "pdf" | "html", paper, ..]) => {
            let paper = paper.trim_end_matches(".pdf");
            let number =
                paper.rsplit_once('v').filter(|(_, version)| version.chars().all(|c| c.is_ascii_digit())).map_or(paper, |(n, _)| n);
            format!("arxiv.org/{number}")
        }
        (_, _) if path.is_empty() => site,
        _ => format!("{site}/{path}"),
    }
}

fn text(value: &Value) -> String {
    value.as_str().map_or_else(|| value.to_string(), String::from)
}

/// The pages that were opened, by the steps of the work.
fn opened(steps: &[Value]) -> HashSet<String> {
    let mut opened = HashSet::new();
    for step in steps.iter().filter(|step| step["is_error"] != true) {
        opened.extend(LINK.find_iter(&text(&step["arguments"])).map(|link| page(link.as_str())));
        // A click leads to another page, which only the browser's answer names. It says first where it is.
        let name = text(&step["name"]).to_lowercase();
        if ["browser", "preview"].iter().any(|word| name.contains(word)) {
            opened.extend(LINK.find(&text(&step["output"])).map(|link| page(link.as_str())));
        }
    }
    opened
}

#[derive(Debug, PartialEq, Eq)]
pub enum Sources {
    /// It links to nothing.
    None,
    /// All of them were opened.
    Opened(usize),
    /// It links to pages it never opened.
    NotOpened(Vec<String>),
    /// It was on the web, but nobody says on which pages.
    NotKnown,
}

/// Whether the pages an answer links to were opened. A line in a search result is no source.
pub fn sources(answer: &str, steps: &[Value]) -> Sources {
    let is_there = |link: &&str| !["http://localhost", "http://127.0.0.1", "http://[::1]"].iter().any(|own| link.starts_with(own));
    let cited: Vec<&str> = LINK.find_iter(answer).map(|link| link.as_str()).filter(is_there).collect();
    let opened = opened(steps);
    let mut missing: Vec<String> =
        cited.iter().filter(|link| !opened.contains(&page(link))).map(|link| link.trim_end_matches(['.', ',', ';', ':']).into()).collect();
    missing.sort();
    missing.dedup();
    // Some models only tell that they searched, and neither what came of it nor what they read then.
    let hides_it = steps.iter().any(|step| {
        let name = format!("{} {}", text(&step["kind"]), text(&step["name"])).to_lowercase();
        name.contains("web") && step["output"].as_str().is_none_or(str::is_empty)
    });
    match (cited.is_empty(), missing.is_empty()) {
        (true, _) => Sources::None,
        (_, true) => Sources::Opened(cited.iter().map(|link| page(link)).collect::<HashSet<_>>().len()),
        _ if opened.is_empty() && hides_it => Sources::NotKnown,
        _ => Sources::NotOpened(missing),
    }
}

/// How often a browser or a screen was used.
pub fn steps_on_a_screen(steps: &[Value]) -> usize {
    let is_on_screen = |step: &&Value| {
        let name = text(&step["name"]).to_lowercase();
        step["is_error"] != true && ["browser_", "preview_", "computer_"].iter().any(|word| name.contains(word))
    };
    steps.iter().filter(is_on_screen).count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_picture_counts_when_it_is_one_and_new() {
        let folder = std::env::temp_dir().join(nb_core::new_id("nb-evidence"));
        std::fs::create_dir(&folder).unwrap();
        let png = b"\x89PNG\r\n\x1a\n0000rest";
        std::fs::write(folder.join("after.png"), png).unwrap();
        std::fs::write(folder.join("fake.png"), "not a picture at all").unwrap();
        let began = SystemTime::now() - std::time::Duration::from_secs(60);
        let says = |answer: &str| shows_a_picture(answer, &folder, began);
        assert_eq!(says("Here: ![After](after.png)"), Ok(1));
        assert_eq!(says(&format!("![After](<{}>)", folder.join("after.png").display())), Ok(1));
        assert_eq!(says("I looked at it."), Err("the answer shows no picture".into()));
        assert_eq!(says("![x](fake.png)"), Err("`fake.png` is no picture".into()));
        assert_eq!(says("![x](/nowhere/a.png)"), Err("there is no picture at `/nowhere/a.png`".into()));
        let later = SystemTime::now() + std::time::Duration::from_secs(60);
        assert_eq!(shows_a_picture("![x](after.png)", &folder, later), Err("`after.png` is older than this task".into()));

        let kept = keep_pictures("See ![After](after.png), and ![x](/nowhere/a.png).", &folder);
        std::fs::remove_dir_all(&folder).unwrap();
        let (_, file) = pictures(&kept, &folder).remove(0);
        assert_eq!(std::fs::read(&file).unwrap(), png, "{kept}");
        assert!(kept.contains("/nowhere/a.png"));
        std::fs::remove_file(file).unwrap();
    }

    #[test]
    fn a_link_counts_when_its_page_was_opened() {
        let step =
            |name: &str, arguments: Value, output: &str| json!({ "name": name, "arguments": arguments.to_string(), "output": output });
        let steps = [
            step("web_search", json!({ "query": "limit" }), "https://never.example/opened"),
            step("WebFetch", json!({ "url": "https://www.example.com/docs/" }), ""),
            step("run_shell", json!({ "command": "curl -s https://raw.githubusercontent.com/o/p/main/src/a.rs" }), ""),
            step("browser_act", json!({ "ref": 3 }), r#"{"url":"https://example.com/after-a-click","title":"x"}"#),
            step("web_fetch", json!({ "url": "https://arxiv.org/pdf/2607.19843v2.pdf" }), ""),
        ];
        let answer = "It is [here](https://example.com/docs#limits), in https://github.com/o/p/blob/main/src/a.rs, \
                      https://example.com/after-a-click and [a paper](https://arxiv.org/abs/2607.19843). Try http://localhost:3000/x.";
        assert_eq!(sources(answer, &steps), Sources::Opened(4));
        assert_eq!(sources("See https://never.example/opened.", &steps), Sources::NotOpened(vec!["https://never.example/opened".into()]));
        assert_eq!(sources("In src/a.rs:3.", &steps), Sources::None);
        let unopened = Sources::NotOpened(vec!["https://a.example/b".into()]);
        assert_eq!(sources("See https://a.example/b", &steps[..1]), unopened, "it only searched");
        let silent = [step("web_search", json!({ "query": "limit" }), "")];
        assert_eq!(sources("See https://a.example/b", &silent), Sources::NotKnown, "nobody says what it read");
        assert_eq!(sources("See https://a.example/b", &[]), unopened);
        assert_eq!(steps_on_a_screen(&steps), 1);
    }
}
