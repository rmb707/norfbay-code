//! The few facts about a project that every agent would otherwise look up first. More than that makes agents slower and
//! no better: they find the rest themselves, when they need it (see docs/agents.md).

use crate::orchestrator::AppState;
use crate::project_actions::Place;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, PoisonError, Weak};

const FOLDERS: usize = 10;
const COMMANDS: usize = 8;
const RULES: usize = 8;
const LISTS_KEPT: usize = 128;

/// What the names of the files say. Counting 100,000 of them takes a while, and many agents start in one folder.
struct Counted {
    /// The list that was counted. No other one can come to lie at its place while this points there.
    names: Weak<Vec<String>>,
    how_many: usize,
    kinds: String,
    folders: String,
    rules: Vec<String>,
}

static COUNTED: LazyLock<Mutex<HashMap<PathBuf, Arc<Counted>>>> = LazyLock::new(Mutex::default);

fn counted(root: &Path, names: Arc<Vec<String>>) -> Arc<Counted> {
    let known = || COUNTED.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(same) = known().get(root).filter(|last| last.names.as_ptr() == Arc::as_ptr(&names)) {
        return same.clone();
    }
    let counted = Arc::new(Counted::of(&names));
    let mut known = known();
    if known.len() >= LISTS_KEPT && !known.contains_key(root) {
        known.clear();
    }
    known.insert(root.to_path_buf(), counted.clone());
    counted
}

impl Counted {
    fn of(names: &Arc<Vec<String>>) -> Self {
        let mut kinds: BTreeMap<&str, usize> = BTreeMap::new();
        let mut folders: BTreeMap<String, usize> = BTreeMap::new();
        let mut rules: Vec<String> = Vec::new();
        for name in names.iter() {
            let path = Path::new(name);
            if let Some(kind) = path.extension().and_then(|kind| kind.to_str()) {
                *kinds.entry(kind).or_default() += 1;
            }
            if path.file_name().is_some_and(|file| file == "AGENTS.md" || file == "CLAUDE.md") {
                rules.push(name.clone());
            }
            // Two folders deep, because `src` and `packages` alone say little.
            let mut parts = name.split('/').rev().skip(1).collect::<Vec<_>>().into_iter().rev();
            if let Some(first) = parts.next() {
                let folder = parts.next().map_or_else(|| format!("{first}/"), |second| format!("{first}/{second}/"));
                *folders.entry(folder).or_default() += 1;
            }
        }
        rules.sort_by_key(|rule| rule.matches('/').count());
        rules.truncate(RULES);
        let (kinds, folders) = (most(&kinds, 3, "."), most(&folders, FOLDERS, ""));
        Self { names: Arc::downgrade(names), how_many: names.len(), kinds, folders, rules }
    }
}

pub async fn of(state: &AppState, place: &Place) -> String {
    let counted = counted(&place.root, crate::file_index::names(&place.root).await);
    let file = place.file();
    let commands = file.actions.iter().chain(&file.suggested).take(COMMANDS).map(|action| {
        let folder = if action.folder.is_empty() { String::new() } else { format!(" in `{}`", action.folder) };
        format!("{}: `{}`{folder}", action.name, action.command.lines().next().unwrap_or_default())
    });
    let commands: Vec<String> = commands.collect();
    // No exact numbers: the text stays the same from turn to turn, so models can keep it in their cache.
    let size = match counted.how_many {
        0..100 => "Under a hundred",
        100..1000 => "Hundreds of",
        _ => "Thousands of",
    };
    let mut lines = vec![format!("[The project {}. {size} files, mostly {}]", place.project.title, counted.kinds)];
    if !counted.folders.is_empty() {
        lines.push(format!("Folders with the most files: {}", counted.folders));
    }
    if !commands.is_empty() {
        lines.push(format!("Its commands: {}", commands.join("; ")));
    }
    if !counted.rules.is_empty() {
        lines.push(format!("Its rules for agents: {}. Read those above a file before you change it.", counted.rules.join(", ")));
    }
    // Files from outside don't get them, and whoever sent those doesn't learn which there are.
    if !place.from_outside(state) {
        lines.extend(Some(crate::project_keys::told(&place.project.id)).filter(|keys| !keys.is_empty()));
    }
    lines.join("\n")
}

fn most<K: AsRef<str>>(counts: &BTreeMap<K, usize>, how_many: usize, before: &str) -> String {
    let mut counts: Vec<(&K, &usize)> = counts.iter().collect();
    counts.sort_by_key(|(_, count)| std::cmp::Reverse(**count));
    counts.into_iter().take(how_many).map(|(name, _)| format!("{before}{}", name.as_ref())).collect::<Vec<_>>().join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn it_names_what_an_agent_would_look_up_first() {
        let root = std::env::temp_dir().join(nb_core::new_id("nb-brief"));
        for (file, text) in [
            ("package.json", r#"{ "scripts": { "test": "vitest", "dev": "vite" } }"#),
            ("AGENTS.md", "Be brief."),
            ("src/pages/home.ts", ""),
            ("src/pages/cart.ts", ""),
            ("docs/start.md", ""),
        ] {
            std::fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
            std::fs::write(root.join(file), text).unwrap();
        }
        let (state, project, _) = crate::orchestrator::tests::make_test_state();
        let project = nb_core::Project { title: "Shop".into(), workspace_root: root.display().to_string(), ..project };
        let place = Place { project, root: root.clone(), thread_id: None };
        let brief = of(&state, &place).await;
        std::fs::write(root.join("package.json"), r#"{ "scripts": { "lint": "eslint ." } }"#).unwrap();
        let next = of(&state, &place).await;
        std::fs::remove_dir_all(&root).unwrap();
        assert!(next.contains("`npm run lint`") && !next.contains("`npm run test`"), "a command that changed counts at once: {next}");
        for fact in
            ["Shop. Under a hundred files, mostly .md, .ts", "src/pages/, docs/", "`npm run test`", "Its rules for agents: AGENTS.md."]
        {
            assert!(brief.contains(fact), "{fact} is missing in: {brief}");
        }
        assert!(brief.len() < 600, "{} characters", brief.len());
    }
}
