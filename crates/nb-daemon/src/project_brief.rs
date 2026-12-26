//! The few facts about a project that every agent would otherwise look up first. More than that makes agents slower and
//! no better: they find the rest themselves, when they need it (see docs/agents.md).

use crate::orchestrator::AppState;
use crate::project_actions::Place;
use std::collections::BTreeMap;
use std::path::Path;

const FOLDERS: usize = 10;
const COMMANDS: usize = 8;
const RULES: usize = 8;

pub async fn of(state: &AppState, place: &Place) -> String {
    let names = crate::file_index::names(&place.root).await;
    let mut kinds: BTreeMap<&str, usize> = BTreeMap::new();
    let mut folders: BTreeMap<String, usize> = BTreeMap::new();
    let mut rules: Vec<&str> = Vec::new();
    for name in names.iter() {
        let path = Path::new(name);
        if let Some(kind) = path.extension().and_then(|kind| kind.to_str()) {
            *kinds.entry(kind).or_default() += 1;
        }
        if path.file_name().is_some_and(|file| file == "AGENTS.md" || file == "CLAUDE.md") {
            rules.push(name);
        }
        // Two folders deep, because `src` and `packages` alone say little.
        let mut parts = name.split('/').rev().skip(1).collect::<Vec<_>>().into_iter().rev();
        if let Some(first) = parts.next() {
            let folder = parts.next().map_or_else(|| format!("{first}/"), |second| format!("{first}/{second}/"));
            *folders.entry(folder).or_default() += 1;
        }
    }
    let file = place.file();
    let commands = file.actions.iter().chain(&file.suggested).take(COMMANDS).map(|action| {
        let folder = if action.folder.is_empty() { String::new() } else { format!(" in `{}`", action.folder) };
        format!("{}: `{}`{folder}", action.name, action.command.lines().next().unwrap_or_default())
    });
    let commands: Vec<String> = commands.collect();
    // No exact numbers: the text stays the same from turn to turn, so models can keep it in their cache.
    let size = match names.len() {
        0..100 => "Under a hundred",
        100..1000 => "Hundreds of",
        _ => "Thousands of",
    };
    let mut lines = vec![format!("[The project {}. {size} files, mostly {}]", place.project.title, most(&kinds, 3, "."))];
    if !folders.is_empty() {
        lines.push(format!("Folders with the most files: {}", most(&folders, FOLDERS, "")));
    }
    if !commands.is_empty() {
        lines.push(format!("Its commands: {}", commands.join("; ")));
    }
    if !rules.is_empty() {
        rules.sort_by_key(|rule| rule.matches('/').count());
        rules.truncate(RULES);
        lines.push(format!("Its rules for agents: {}. Read those above a file before you change it.", rules.join(", ")));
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
        let brief = of(&state, &Place { project, root: root.clone(), thread_id: None }).await;
        std::fs::remove_dir_all(&root).unwrap();
        for fact in
            ["Shop. Under a hundred files, mostly .md, .ts", "src/pages/, docs/", "`npm run test`", "Its rules for agents: AGENTS.md."]
        {
            assert!(brief.contains(fact), "{fact} is missing in: {brief}");
        }
        assert!(brief.len() < 600, "{} characters", brief.len());
    }
}
