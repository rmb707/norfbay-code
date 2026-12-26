//! Finds where in the project an element of a page was written. Frameworks remember that while someone develops, and
//! source maps say which line the code in the browser was made from.

use crate::browser::CdpClient;
use anyhow::{Context, Result};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

const TRACE_JS: &str = include_str!("browser_source.js");
/// A page can have hundreds of scripts, and someone waits.
const PATIENCE: Duration = Duration::from_secs(6);
/// The map of a large app. Anything above is no use to anyone.
const LARGEST_MAP: usize = 60_000_000;

/// Where an element comes from.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Origin {
    /// The components it is in, from the inside out.
    pub components: Vec<String>,
    /// From the project's folder when the file was found there. Otherwise as the page's tools name it.
    pub file: Option<String>,
    pub line: Option<u32>,
    pub in_project: bool,
}

#[derive(Debug, PartialEq, Clone)]
struct Line {
    file: String,
    line: Option<u32>,
}

/// Reads the errors of one page.
pub(crate) struct Sources<'a> {
    cdp: &'a CdpClient,
    project: Option<&'a Path>,
    scripts: Option<Scripts>,
}

impl<'a> Sources<'a> {
    pub(crate) fn new(cdp: &'a CdpClient, project: Option<&'a Path>) -> Self {
        Self { cdp, project, scripts: None }
    }

    /// An error with the lines someone wrote in its stack instead of those the browser ran, and without the calls
    /// inside of packages.
    pub(crate) async fn explain(&mut self, error: &str) -> String {
        let mut told = Vec::new();
        for line in error.lines() {
            let Some((url, at, column)) = calls_in(line).pop() else {
                if !line.trim_start().starts_with("at ") {
                    told.push(line.to_string());
                }
                continue;
            };
            let mut origin = Origin::default();
            let found = tokio::time::timeout(PATIENCE, async {
                let line = scripts_of(self.cdp, &mut self.scripts).await.ok()?.original(self.cdp, &url, at - 1, column - 1).await?;
                settle(&mut origin, line, self.project).await;
                Some(())
            });
            let _ = found.await;
            let name = line
                .trim()
                .strip_prefix("at ")
                .and_then(|call| call.split_once(" ("))
                .map_or(String::new(), |(name, _)| format!("{name} "));
            told.push(match (&origin.file, origin.line) {
                (Some(file), Some(line)) => format!("    at {name}({file}:{line})"),
                _ => line.to_string(),
            });
        }
        told.truncate(12);
        told.join("\n").chars().take(1500).collect()
    }
}

/// `element` is the page's own object. `project` is where to look for the file.
pub(crate) async fn trace(cdp: &CdpClient, element: &str, project: Option<&Path>) -> Origin {
    let mut origin = Origin::default();
    // What was found until then still helps.
    let _ = tokio::time::timeout(PATIENCE, fill(cdp, element, project, &mut origin)).await;
    origin
}

async fn fill(cdp: &CdpClient, element: &str, project: Option<&Path>, origin: &mut Origin) -> Result<()> {
    let traced = cdp.call("Runtime.callFunctionOn", json!({ "objectId": element, "functionDeclaration": TRACE_JS })).await?;
    let traced = cdp.call("Runtime.getProperties", json!({ "objectId": traced["result"]["objectId"], "ownProperties": true })).await?;
    let part = |name: &str| {
        traced["result"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|part| part["name"] == name)
            .map(|part| part["value"].clone())
            .unwrap_or_default()
    };
    let found: Value = serde_json::from_str(part("found")["value"].as_str().context("nothing found")?)?;
    origin.components = serde_json::from_value(found["names"].clone())?;

    let mut scripts = None;
    for place in found["places"].as_array().into_iter().flatten() {
        let lines = match place["stack"].as_str() {
            None => {
                vec![Line { file: place["file"].as_str().unwrap_or_default().into(), line: place["line"].as_u64().map(|line| line as u32) }]
            }
            Some(stack) => {
                let scripts = scripts_of(cdp, &mut scripts).await?;
                let mut lines = Vec::new();
                for (url, line, column) in calls_in(stack) {
                    lines.extend(scripts.original(cdp, &url, line - 1, column - 1).await);
                }
                lines
            }
        };
        for line in lines {
            if settle(origin, line, project).await {
                return Ok(());
            }
        }
    }
    // A finished build keeps only its functions, and maybe the maps for them.
    if origin.file.is_none()
        && let Some(component) = part("component")["objectId"].as_str()
    {
        let scripts = scripts_of(cdp, &mut scripts).await?;
        let about = cdp.call("Runtime.getProperties", json!({ "objectId": component, "ownProperties": true })).await?;
        let at = about["internalProperties"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|p| p["name"] == "[[FunctionLocation]]")
            .map(|p| p["value"]["value"].clone())
            .unwrap_or_default();
        let url = scripts.names.get(at["scriptId"].as_str().unwrap_or_default()).cloned();
        if let (Some(url), Some(line), Some(column)) = (url, at["lineNumber"].as_u64(), at["columnNumber"].as_u64())
            && let Some(line) = scripts.original(cdp, &url, line as u32, column as u32).await
        {
            settle(origin, line, project).await;
        }
    }
    Ok(())
}

/// Takes a line as the origin if it is better than what is known. True when nothing can be better.
async fn settle(origin: &mut Origin, line: Line, project: Option<&Path>) -> bool {
    if line.file.contains("node_modules") || line.file.is_empty() {
        return false;
    }
    let ours = match project {
        Some(project) => {
            let (project, file) = (project.to_path_buf(), line.file.clone());
            tokio::task::spawn_blocking(move || find_in(&project, &file)).await.ok().flatten()
        }
        None => None,
    };
    if ours.is_some() || origin.file.is_none() {
        origin.in_project = ours.is_some();
        origin.file = Some(ours.unwrap_or(line.file));
        origin.line = line.line;
    }
    origin.in_project
}

/// The file of a project that a build calls by this path. Builds name files from their own folder, which can be above
/// or below the project's, or a copy of it.
fn find_in(project: &Path, named: &str) -> Option<String> {
    let parts: Vec<&str> = named.split('/').filter(|part| !part.is_empty() && *part != "." && *part != "..").collect();
    for from in 0..parts.len() {
        let path = parts[from..].join("/");
        // A bare file name says too little unless that is all there is.
        if (from + 1 < parts.len() || parts.len() == 1) && project.join(&path).is_file() {
            return Some(path);
        }
    }
    let end = format!("/{}", parts.join("/"));
    let skip = |name: &str| name.starts_with('.') || matches!(name, "node_modules" | "target" | "dist" | "build" | "vendor");
    let inside = walkdir::WalkDir::new(project)
        .max_depth(10)
        .into_iter()
        .filter_entry(|entry| entry.depth() == 0 || !skip(&entry.file_name().to_string_lossy()));
    let mut found = inside.flatten().take(60_000).filter(|entry| entry.file_type().is_file()).filter_map(|entry| {
        let path = format!("/{}", entry.path().strip_prefix(project).ok()?.to_string_lossy().replace('\\', "/"));
        path.ends_with(&end).then(|| path[1..].to_string())
    });
    // Two files that end the same can't be told apart.
    let first = found.next()?;
    found.next().is_none().then_some(first)
}

/// The calls in a stack that are not the framework's own: address, line and column.
fn calls_in(stack: &str) -> Vec<(String, u32, u32)> {
    let calls = stack.lines().filter_map(|line| {
        let place = line.trim().strip_prefix("at ")?;
        let place = place.split_once(" (").map_or(place, |(_, place)| place.strip_suffix(')').unwrap_or(place));
        let (rest, column) = place.rsplit_once(':')?;
        let (url, line) = rest.rsplit_once(':')?;
        Some((url.to_string(), line.parse().ok().filter(|line| *line > 0)?, column.parse().ok().filter(|column| *column > 0)?))
    });
    calls
        .filter(|(url, ..)| {
            url.contains("://") && !["node_modules", "/@vite/", "/@react-refresh", "react-dom"].iter().any(|own| url.contains(own))
        })
        .take(4)
        .collect()
}

/// The scripts of a page and the maps that some of them have.
struct Scripts {
    frame: String,
    /// Address by the number that the debugger gave it.
    names: HashMap<String, String>,
    /// Where the map of a script is, by the script's address.
    maps: HashMap<String, String>,
    loaded: HashMap<String, Option<SourceMap>>,
}

async fn scripts_of<'a>(cdp: &CdpClient, known: &'a mut Option<Scripts>) -> Result<&'a mut Scripts> {
    if known.is_none() {
        let mut events = cdp.events();
        // This only lists the scripts. A `debugger` line in one of them must not stop the page.
        cdp.call("Debugger.setSkipAllPauses", json!({ "skip": true })).await.ok();
        cdp.call("Debugger.enable", json!({})).await?;
        cdp.call("Debugger.setSkipAllPauses", json!({ "skip": true })).await?;
        let tree = cdp.call("Page.getFrameTree", json!({})).await?;
        let frame = tree["frameTree"]["frame"]["id"].as_str().unwrap_or_default().to_string();
        let mut scripts = Scripts { frame, names: HashMap::new(), maps: HashMap::new(), loaded: HashMap::new() };
        while let Ok(event) = events.try_recv() {
            if event["method"] == "Debugger.scriptParsed" {
                let text = |name: &str| event["params"][name].as_str().unwrap_or_default().to_string();
                scripts.names.insert(text("scriptId"), text("url"));
                if !text("sourceMapURL").is_empty() {
                    scripts.maps.insert(text("url"), text("sourceMapURL"));
                }
            }
        }
        *known = Some(scripts);
    }
    Ok(known.as_mut().expect("filled above"))
}

impl Scripts {
    /// The line that a place in a script was made from. Lines and columns count from 0 here.
    async fn original(&mut self, cdp: &CdpClient, url: &str, line: u32, column: u32) -> Option<Line> {
        if !self.loaded.contains_key(url) {
            let map = match self.maps.get(url) {
                Some(at) => load_map(cdp, &self.frame, url, at).await,
                None => None,
            };
            self.loaded.insert(url.into(), map);
        }
        match &self.loaded[url] {
            Some(map) => {
                let (source, line) = map.find(line, column)?;
                Some(Line { file: plain_path(&source, url), line: Some(line + 1) })
            }
            // Served as it was written.
            None if !self.maps.contains_key(url) => Some(Line { file: plain_path(url, url), line: Some(line + 1) }),
            None => None,
        }
    }
}

async fn load_map(cdp: &CdpClient, frame: &str, script: &str, at: &str) -> Option<SourceMap> {
    let text = match at.strip_prefix("data:") {
        Some(data) => {
            let (_, encoded) = data.split_once("base64,")?;
            base64::engine::general_purpose::STANDARD.decode(encoded).ok()?
        }
        None => {
            let url = reqwest::Url::parse(script).ok()?.join(at).ok()?;
            load(cdp, frame, url.as_str()).await.ok()?
        }
    };
    // Some servers put this in front, so that no other site can load the file as a script.
    let text = text.strip_prefix(b")]}'\n").unwrap_or(&text);
    serde_json::from_slice(text).ok()
}

/// Loads a file the way the page would.
async fn load(cdp: &CdpClient, frame: &str, url: &str) -> Result<Vec<u8>> {
    let options = json!({ "disableCache": false, "includeCredentials": true });
    let resource = cdp.call("Network.loadNetworkResource", json!({ "frameId": frame, "url": url, "options": options })).await?;
    let stream = resource["resource"]["stream"].as_str().context("not there")?;
    let mut all = Vec::new();
    loop {
        let part = cdp.call("IO.read", json!({ "handle": stream, "size": 4_000_000 })).await?;
        let data = part["data"].as_str().unwrap_or_default();
        match part["base64Encoded"] == true {
            true => all.extend(base64::engine::general_purpose::STANDARD.decode(data)?),
            false => all.extend(data.as_bytes()),
        }
        if part["eof"] == true || all.len() > LARGEST_MAP {
            break;
        }
    }
    let _ = cdp.call("IO.close", json!({ "handle": stream })).await;
    Ok(all)
}

/// A path out of what build tools call a source: "webpack://app/./src/App.tsx?1a2b" is src/App.tsx.
fn plain_path(source: &str, script: &str) -> String {
    let source = source.split(['?', '#']).next().unwrap_or(source);
    let folder = |url: &str| {
        let path = url.split_once("://").map_or(url, |(_, rest)| rest.split_once('/').map_or("", |(_, path)| path));
        path.rsplit_once('/').map_or("", |(folder, _)| folder).to_string()
    };
    let path = match source.split_once("://") {
        Some(("file", path)) => path.to_string(),
        Some((_, rest)) => rest.split_once('/').map_or("", |(_, path)| path).to_string(),
        None if source.starts_with('/') => source.into(),
        None => format!("{}/{source}", folder(script.split(['?', '#']).next().unwrap_or(script))),
    };
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => drop(parts.pop()),
            // "(app-pages-browser)" and "[project]" are names a tool gives its own parts, always in front.
            _ if parts.is_empty() && ((part.starts_with('(') && part.ends_with(')')) || part == "[project]" || part == "@fs") => {}
            _ => parts.push(part),
        }
    }
    let path = parts.join("/");
    if source.starts_with('/') || source.starts_with("file:") { format!("/{path}") } else { path }
}

#[derive(Deserialize)]
struct SourceMap {
    #[serde(default)]
    sources: Vec<Option<String>>,
    #[serde(default, rename = "sourceRoot")]
    root: Option<String>,
    #[serde(default)]
    mappings: String,
    /// Maps of several files put together, each for the code from its own place on.
    #[serde(default)]
    sections: Vec<Section>,
}

#[derive(Deserialize)]
struct Section {
    offset: Offset,
    map: SourceMap,
}

#[derive(Deserialize)]
struct Offset {
    line: u32,
    column: u32,
}

impl SourceMap {
    /// The source file and line of a place in the generated code, counted from 0.
    fn find(&self, line: u32, column: u32) -> Option<(String, u32)> {
        if let Some(section) = self.sections.iter().rev().find(|s| (s.offset.line, s.offset.column) <= (line, column)) {
            let column = if section.offset.line == line { column - section.offset.column } else { column };
            return section.map.find(line - section.offset.line, column);
        }
        let (mut source, mut from_line) = (0_i64, 0_i64);
        let mut found = None;
        for (at, mapped) in self.mappings.split(';').enumerate().take(line as usize + 1) {
            let mut start = 0_i64;
            for segment in mapped.split(',').filter(|segment| !segment.is_empty()) {
                let numbers = numbers_in(segment);
                start += numbers.first()?;
                if let [_, source_step, line_step, ..] = numbers[..] {
                    source += source_step;
                    from_line += line_step;
                    if at == line as usize && start <= i64::from(column) {
                        found = Some((source, from_line));
                    }
                }
            }
        }
        let (source, line) = found?;
        let name = self.sources.get(usize::try_from(source).ok()?)?.clone()?;
        let root = self.root.as_deref().filter(|root| !root.is_empty() && !name.contains("://") && !name.starts_with('/'));
        Some((root.map_or(name.clone(), |root| format!("{}/{name}", root.trim_end_matches('/'))), u32::try_from(line).ok()?))
    }
}

/// Numbers as source maps write them: six bits to a letter, the lowest first, the sign in the last bit.
fn numbers_in(segment: &str) -> Vec<i64> {
    const LETTERS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let (mut numbers, mut value, mut shift) = (Vec::with_capacity(5), 0_i64, 0);
    for letter in segment.bytes() {
        let Some(bits) = LETTERS.iter().position(|l| *l == letter) else { return numbers };
        value |= (bits as i64 & 31) << shift;
        if bits & 32 == 0 {
            numbers.push(if value & 1 == 1 { -(value >> 1) } else { value >> 1 });
            (value, shift) = (0, 0);
        } else {
            shift = (shift + 5).min(55);
        }
    }
    numbers
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_map_leads_back_to_the_line_that_was_written() {
        // Two lines of code out of line 1 of a.ts and line 5 of b.tsx.
        let map: SourceMap =
            serde_json::from_value(json!({ "sources": ["a.ts", "b.tsx"], "sourceRoot": "src/", "mappings": "AAAA,IAAI;ACIJ,SAAS" }))
                .unwrap();
        assert_eq!(map.find(0, 9), Some(("src/a.ts".into(), 0)));
        assert_eq!(map.find(1, 20), Some(("src/b.tsx".into(), 4)));
        assert_eq!(map.find(7, 0), None);

        let parts: SourceMap = serde_json::from_value(json!({ "sections": [
            { "offset": { "line": 0, "column": 0 }, "map": { "sources": ["one.ts"], "mappings": "AAAA" } },
            { "offset": { "line": 10, "column": 4 }, "map": { "sources": ["two.ts"], "mappings": "AAEA" } },
        ] }))
        .unwrap();
        assert_eq!(parts.find(10, 6), Some(("two.ts".into(), 2)));
        assert_eq!(parts.find(10, 2).map(|(file, _)| file), None, "nothing maps the lines in between");
    }

    #[test]
    fn every_build_tool_names_files_in_its_own_way() {
        let script = "http://localhost:5173/src/pages/Home.tsx?t=17";
        for (named, path) in [
            ("Home.tsx", "src/pages/Home.tsx"),
            ("../App.tsx", "src/App.tsx"),
            ("webpack://my-app/./src/App.tsx?1a2b", "src/App.tsx"),
            ("webpack-internal:///(app-pages-browser)/./app/(shop)/page.tsx", "app/(shop)/page.tsx"),
            ("turbopack:///[project]/app/page.tsx", "app/page.tsx"),
            ("file:///home/sam/shop/app/page.tsx", "/home/sam/shop/app/page.tsx"),
            ("/home/sam/shop/src/App.vue", "/home/sam/shop/src/App.vue"),
            (script, "src/pages/Home.tsx"),
        ] {
            assert_eq!(plain_path(named, script), path, "{named}");
        }
    }

    #[test]
    fn only_calls_of_the_project_count() {
        let stack = "Error: react-stack-top-frame\n    at exports.jsxDEV (http://localhost:5173/node_modules/.vite/deps/react_jsx-dev-runtime.js?v=1:245:30)\n    at Header (http://localhost:5173/src/Header.tsx?t=9:21:7)\n    at http://localhost:5173/src/main.tsx:4:2\n    at Page (webpack-internal:///(app)/./app/page.tsx:12:87)\n    at renderWithHooks (http://localhost:5173/node_modules/.vite/deps/react-dom_client.js:1:1)";
        assert_eq!(
            calls_in(stack),
            [
                ("http://localhost:5173/src/Header.tsx?t=9".into(), 21, 7),
                ("http://localhost:5173/src/main.tsx".into(), 4, 2),
                ("webpack-internal:///(app)/./app/page.tsx".into(), 12, 87)
            ]
        );
    }

    #[test]
    fn a_file_is_found_from_wherever_the_build_looks() {
        let project = std::env::temp_dir().join(format!("nb-source-{}", std::process::id()));
        for file in [
            "apps/web/src/Header.tsx",
            "apps/web/src/index.ts",
            "apps/docs/src/index.ts",
            "apps/web/node_modules/kit/Button.tsx",
            "root.js",
        ] {
            std::fs::create_dir_all(project.join(file).parent().unwrap()).unwrap();
            std::fs::write(project.join(file), "").unwrap();
        }
        let find = |named: &str| find_in(&project, named);
        assert_eq!(find("src/Header.tsx").as_deref(), Some("apps/web/src/Header.tsx"), "the build runs in a folder of the project");
        assert_eq!(find("/home/sam/copy/apps/web/src/Header.tsx").as_deref(), Some("apps/web/src/Header.tsx"), "or in another copy of it");
        assert_eq!(find("/root.js").as_deref(), Some("root.js"));
        assert_eq!(find("src/index.ts"), None, "either could be meant");
        assert_eq!(find("lib/root.js"), None, "the same name is not the same file");
        assert_eq!(find("kit/Button.tsx"), None, "a package is not the project");
        std::fs::remove_dir_all(project).unwrap();
    }
}
