//! Making an agent: from a sentence, from a file another program keeps, or from what another agent suggests. All of it ends
//! as a draft in front of the person, and an agent is only there once they saved it.

use crate::access::ByAgent;
use crate::api::fail;
use crate::compaction::{ask_once, own_model};
use crate::crew::{crew_changed, everyone, fill_in, is_at_work};
use crate::orchestrator::AppState;
use crate::project_actions::Place;
use anyhow::{Context, Result, bail};
use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use nb_core::playbooks::{self, Proof};
use nb_core::{CrewDraft, CrewMember, Hands, Thread, clip, new_id};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// Agents can suggest others. The person has to be able to read them all.
const MOST_DRAFTS: usize = 20;
const PATIENCE: Duration = Duration::from_secs(180);
/// How much of a project goes along with the sentence, so that the agent fits it.
const MOST_OF_PROJECT: usize = 8_000;
const MOST_IN_A_FILE: u64 = 200_000;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/crew/describe", post(describe_api))
        .route("/api/crew/found", get(found_api))
        .route("/api/crew/read", post(read_api))
        .route("/api/crew/drafts", post(suggest_api))
        .route("/api/crew/drafts/{id}", axum::routing::delete(throw_away_api))
        .route("/api/crew/drafts/{id}/try", post(try_api))
        .route("/api/crew/{id}/file", get(file_api))
}

// --- From a sentence -------------------------------------------------------------------------------------------------

#[derive(Deserialize)]
struct Wish {
    what: String,
    project_id: String,
    thread_id: Option<String>,
}

/// Writes a whole agent from what the person says it should do. Nothing is saved.
async fn describe_api(State(state): State<Arc<AppState>>, Json(wish): Json<Wish>) -> Response {
    match describe(&state, &wish).await {
        Ok((member, written_by)) => Json(json!({ "member": member, "written_by": written_by })).into_response(),
        Err(e) => fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
    }
}

async fn describe(state: &Arc<AppState>, wish: &Wish) -> Result<(CrewMember, String)> {
    let what = wish.what.trim();
    if what.is_empty() {
        bail!("Say in a sentence what it should do.");
    }
    let project = state.store.get_project(&wish.project_id)?.context("There is no such project.")?;
    let thread = asks_in(state, wish).context("Send a message in this project first. Then it is known which model to ask.")?;
    // The person's own choice of model, never another one that costs more.
    let items = state.store.list_thread_timeline(&thread.id, 20)?;
    let (provider, model) = own_model(state, &thread, &items)?;
    let place = Place { root: PathBuf::from(&project.workspace_root), project, thread_id: Some(thread.id.clone()) };
    let taken: Vec<String> = everyone(state).into_iter().map(|member| format!("{} ({})", member.name, member.does)).collect();
    let question = format!(
        "[What the person wants]\n{}\n\n[The project it is made in]\n{}\n\n[Agents that are there already, so take another name]\n{}",
        clip(what, 4_000),
        clip(&crate::project_brief::of(state, &place).await, MOST_OF_PROJECT),
        taken.join("\n")
    );
    let (mut wrong, mut written_by) = (String::new(), model.clone());
    for _ in 0..2 {
        let ask = format!("{question}{wrong}");
        let answer = ask_once(state, &provider, &thread, &model, &how_to_write_one(), ask, PATIENCE).await?;
        written_by = answer.model.unwrap_or(written_by);
        match written(&answer.assistant_text) {
            Ok(member) => return Ok((member, written_by)),
            Err(e) => wrong = format!("\n\n[Your last answer could not be used: {e:#}. Answer with the JSON alone.]"),
        }
    }
    bail!("{written_by} wrote nothing that is an agent. Try once more, or fill it in yourself.")
}

fn asks_in(state: &AppState, wish: &Wish) -> Option<Thread> {
    let given = wish.thread_id.as_deref().and_then(|id| state.store.get_thread(id).ok().flatten());
    given.or_else(|| state.store.list_threads(&wish.project_id, false).ok()?.into_iter().next())
}

fn how_to_write_one() -> String {
    let example = playbooks::find("bugs").map(|job| job.text).unwrap_or_default();
    format!(
        r#"You write an agent for NB Code, an app in which people work with coding agents. A person says in a few words what it should do. You answer with the finished agent as one JSON object and nothing else.

{{"name": "...", "does": "...", "hands": "...", "proof": "...", "job": "..."}}

name: one word in small letters that people type to call it, 24 letters at most.
does: its job in 80 letters at most. It begins with a verb.
hands: the least that the job needs.
- "look": reads files and the web, and can build and try things in a copy that is thrown away
- "change": also changes files, in a copy that the person adds to the project
- "screens": looks, and also uses a browser and desktops like a person
proof: what NB Code checks by itself after each task. Take the strongest one that fits.
- "failed_first" (only with change): a test that fails without the change and passes with it. For faults.
- "works" (only with change): a command that passes with the change and not without it. For new things.
- "faster" (only with change): a measurement with and without the change
- "picture" (with change or screens): a picture made during the task
- "sources" (with look or screens): every page it links to was opened
- "disproved" (with look or screens): a second agent tries to disprove what it found
- "checks": none of these fits

job: the page the agent works by, 100 to 220 words, in the language the person wrote in.
- The first line says what it owns, to the agent as "you".
- Then four to six numbered steps, in the order in which someone very good at this job does them. Each one says what to do and how one sees that it is right. Put what usually goes wrong in this job into the step that prevents it.
- Then when it is done, and what its answer contains.
- Use the commands, folders and words of this project where the job depends on them, and only those you see below.
- Leave out what goes for every agent, praise, and roles such as "You are an expert". Write what to do, not what to be.

A page as it should be:
{example}"#
    )
}

/// The agent in what a model wrote, with what it got nearly right put right.
fn written(said: &str) -> Result<CrewMember> {
    let said = said.rsplit("</think>").next().unwrap_or_default();
    let (from, to) = (said.find('{').context("there is no JSON in it")?, said.rfind('}').context("the JSON has no end")?);
    let mut sent: Map<String, Value> = serde_json::from_str(said.get(from..=to).unwrap_or_default())?;
    // Only what it was asked for: which command runs and which model is used, the person says.
    sent.retain(|key, _| ["name", "does", "hands", "proof", "job"].contains(&key.as_str()));
    if let Some(name) = sent.get("name").and_then(Value::as_str) {
        sent.insert("name".into(), json!(as_name(name)));
    }
    if let Some(does) = sent.get("does").and_then(Value::as_str).filter(|does| does.chars().count() > 80) {
        sent.insert("does".into(), json!(first_words(does, 80)));
    }
    let hands: Hands = sent.get("hands").cloned().and_then(|hands| serde_json::from_value(hands).ok()).unwrap_or_default();
    let proof: Option<Proof> = sent.remove("proof").and_then(|proof| serde_json::from_value(proof).ok());
    sent.insert("hands".into(), json!(hands));
    sent.insert("proof".into(), json!(proof.filter(|proof| proof.fits(hands)).unwrap_or_default()));
    let member: CrewMember = serde_json::from_value(Value::Object(sent))?;
    member.tidy()
}

/// A title as the one word an agent is called with.
fn as_name(title: &str) -> String {
    let words: String = title.trim().to_lowercase().chars().map(|c| if c.is_alphanumeric() || c == '_' { c } else { '-' }).collect();
    let mut name = String::new();
    for word in words.split('-').filter(|word| !word.is_empty()) {
        let longer = if name.is_empty() { word.to_string() } else { format!("{name}-{word}") };
        if longer.chars().count() > 24 {
            break;
        }
        name = longer;
    }
    if name.is_empty() { words.trim_matches('-').chars().take(24).collect() } else { name }
}

/// The first sentence, or as many whole words as fit.
fn first_words(text: &str, most: usize) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let sentence = text.split_once(". ").map_or(text.as_str(), |(first, _)| first).trim_end_matches('.');
    if sentence.chars().count() <= most {
        return sentence.into();
    }
    let mut short = String::new();
    for word in sentence.split(' ') {
        if short.chars().count() + word.chars().count() + 2 > most {
            break;
        }
        short = if short.is_empty() { word.into() } else { format!("{short} {word}") };
    }
    format!("{}…", short.trim_end_matches([',', ';', ':']))
}

// --- From a file and to a file -----------------------------------------------------------------------------------------

/// Where programs that work with agents keep them, one file each.
const FOLDERS: [&str; 6] =
    [".claude/agents", ".cursor/agents", ".codex/agents", ".opencode/agent", ".github/agents", ".config/opencode/agent"];

#[derive(Deserialize)]
struct Around {
    project_id: Option<String>,
}

/// The agents that are on this computer as files, of this project and of the person.
async fn found_api(State(state): State<Arc<AppState>>, Query(around): Query<Around>) -> Json<Value> {
    let project = around.project_id.as_deref().and_then(|id| state.store.get_project(id).ok().flatten());
    let here: Vec<String> = everyone(&state).into_iter().map(|member| member.name).collect();
    let found = tokio::task::spawn_blocking(move || {
        let home = std::env::var("HOME").ok().map(PathBuf::from);
        let of_project = project.map(|project| (PathBuf::from(project.workspace_root), project.title));
        let roots = of_project.into_iter().chain(home.map(|home| (home, "you".into())));
        let mut found: Vec<Value> = Vec::new();
        for (root, whose) in roots {
            for folder in FOLDERS {
                let mut files: Vec<PathBuf> =
                    std::fs::read_dir(root.join(folder)).into_iter().flatten().flatten().map(|file| file.path()).collect();
                files.sort();
                for file in files {
                    let is_new = |member: &CrewMember| {
                        !here.contains(&member.name) && !found.iter().any(|one| one["member"]["name"] == member.name.as_str())
                    };
                    if let Some(member) = in_file(&file).filter(is_new) {
                        found.push(json!({ "member": member, "whose": whose, "file": format!("{folder}/{}", file.file_name().unwrap_or_default().to_string_lossy()) }));
                    }
                }
            }
        }
        found
    });
    Json(json!({ "found": found.await.unwrap_or_default() }))
}

fn in_file(file: &std::path::Path) -> Option<CrewMember> {
    let is_text = file.extension().is_some_and(|ending| ending == "md")
        && std::fs::symlink_metadata(file).is_ok_and(|meta| meta.is_file() && meta.len() <= MOST_IN_A_FILE);
    let text = is_text.then(|| std::fs::read_to_string(file).ok()).flatten()?;
    from_file(&text, &file.file_stem()?.to_string_lossy()).ok()
}

#[derive(Deserialize)]
struct Given {
    text: String,
    /// What the file is called, for one that has no name in it.
    #[serde(default)]
    file: String,
}

/// Reads an agent that someone dropped or pasted. Nothing is saved.
async fn read_api(Json(given): Json<Given>) -> Response {
    match from_file(&given.text, given.file.trim_end_matches(".md")) {
        Ok(member) => Json(json!({ "member": member })).into_response(),
        Err(e) => fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
    }
}

/// The fields between the two lines of dashes at the start of a file, and the text after them.
fn parts(text: &str) -> (Map<String, Value>, String) {
    let text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let Some((head, body)) = text.trim_start().strip_prefix("---\n").and_then(|rest| rest.split_once("\n---")) else {
        return (Map::new(), text);
    };
    let bare = |value: &str| value.trim().trim_matches(['"', '\'']).to_string();
    let (mut fields, mut last) = (Map::new(), String::new());
    for line in head.lines() {
        let indented = line.starts_with([' ', '\t', '-']);
        match line.split_once(':').filter(|_| !indented) {
            Some((key, value)) => {
                last = key.trim().to_lowercase();
                let value = if matches!(value.trim(), ">" | "|" | ">-" | "|-") { String::new() } else { bare(value) };
                fields.insert(last.clone(), json!(value));
            }
            None => {
                // The rest of a text over several lines, or one more in a list.
                let (item, between) = line.trim().strip_prefix("- ").map_or((line.trim(), " "), |item| (item, ", "));
                if let Some(Value::String(so_far)) = fields.get_mut(&last).filter(|_| !item.is_empty()) {
                    let between = if so_far.is_empty() { "" } else { between };
                    *so_far = format!("{so_far}{between}{}", bare(item));
                }
            }
        }
    }
    (fields, body.trim_start_matches('-').trim().into())
}

/// The agent a file describes, in the form that Claude Code, Cursor and others keep theirs in.
fn from_file(text: &str, file: &str) -> Result<CrewMember> {
    let (fields, body) = parts(text);
    let field = |name: &str| fields.get(name).and_then(Value::as_str).map(str::trim).filter(|value| !value.is_empty());
    let file = file.trim_end_matches(".agent");
    let name = as_name(field("name").unwrap_or(file));
    if name.is_empty() {
        bail!("The file doesn't say what the agent is called.");
    }
    let about = field("description").unwrap_or_default();
    if body.is_empty() && about.is_empty() {
        bail!("The file doesn't say what the agent does.");
    }
    let hands = field("hands").and_then(|hands| serde_json::from_value(json!(hands)).ok()).unwrap_or_else(|| hands_for(field("tools")));
    let proof = field("proof").and_then(|proof| serde_json::from_value::<Proof>(json!(proof)).ok()).filter(|proof| proof.fits(hands));
    let member: CrewMember = serde_json::from_value(json!({
        "name": name,
        "does": first_words(if about.is_empty() { &body } else { about }, 80),
        "job": body,
        "hands": hands,
        "proof": proof,
    }))?;
    member.tidy()
}

/// What someone with these tools may do. Without a list they have all of them.
fn hands_for(tools: Option<&str>) -> Hands {
    let Some(tools) = tools.map(str::to_lowercase) else { return Hands::Change };
    let has = |names: &[&str]| tools.split([',', ' ', '[', ']']).any(|tool| names.iter().any(|name| tool.contains(name)));
    match () {
        () if has(&["edit", "write", "*", "patch"]) => Hands::Change,
        () if has(&["playwright", "browser", "computer", "chrome"]) => Hands::Screens,
        () => Hands::Look,
    }
}

/// An agent as a file that NB Code and other programs can read.
fn to_file(member: &CrewMember) -> String {
    let word = |value: Value| value.as_str().unwrap_or_default().to_string();
    let mut head = vec![
        format!("name: {}", member.name),
        format!("description: {}", if member.does.is_empty() { first_words(member.page(), 80) } else { member.does.clone() }),
    ];
    match member.hands {
        Hands::Look => head.push("tools: Read, Grep, Glob, Bash, WebFetch, WebSearch".into()),
        Hands::Screens => head.push("tools: Read, Grep, Glob, Bash, WebFetch, mcp__playwright".into()),
        // Without a list it has all of them.
        Hands::Change => {}
    }
    head.extend([format!("hands: {}", word(json!(member.hands))), format!("proof: {}", word(json!(member.proof())))]);
    format!("---\n{}\n---\n\n{}\n", head.join("\n"), member.page().trim())
}

async fn file_api(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    let Some(member) = everyone(&state).into_iter().find(|member| member.id == id) else {
        return fail(StatusCode::NOT_FOUND, "There is no such agent.");
    };
    ([(header::CONTENT_TYPE, "text/markdown; charset=utf-8")], to_file(&member)).into_response()
}

// --- Drafts --------------------------------------------------------------------------------------------------------------

#[derive(Deserialize)]
struct Suggestion {
    /// The draft to change, for the person who is still at it.
    draft: Option<String>,
    thread_id: Option<String>,
    #[serde(flatten)]
    member: Map<String, Value>,
}

/// Keeps an agent as a draft. This is all another agent can do: what an agent is told and what it may do goes for every
/// project, so the person decides.
async fn suggest_api(State(state): State<Arc<AppState>>, by: ByAgent, Json(suggestion): Json<Suggestion>) -> Response {
    match suggest(&state, suggestion, by) {
        Ok(draft) => {
            crew_changed(&state);
            Json(json!({ "draft": draft })).into_response()
        }
        Err(e) => fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
    }
}

fn suggest(state: &AppState, suggestion: Suggestion, by: ByAgent) -> Result<CrewDraft> {
    let (before, mut member) = fill_in(state, suggestion.member, by)?;
    let drafts = state.store.crew_drafts()?;
    let old = suggestion.draft.and_then(|id| drafts.iter().find(|draft| draft.member.id == id));
    if old.is_none() && drafts.len() >= MOST_DRAFTS {
        bail!("There are {MOST_DRAFTS} drafts already. The person has to look at those first.");
    }
    if by.0 && old.is_some() {
        bail!("The person has this draft now. Suggest another one.");
    }
    (member.id, member.created_at) =
        old.map_or_else(|| (new_id("crew_draft"), Utc::now()), |old| (old.member.id.clone(), old.member.created_at));
    let changes = before.map(|before| before.id);
    let draft = CrewDraft { member, changes, thread_id: suggestion.thread_id };
    state.store.save_crew_draft(&draft)?;
    if let Some(thread_id) = draft.thread_id.as_deref().filter(|_| by.0) {
        let name = &draft.member.name;
        let note = if draft.changes.is_some() {
            format!("The agent here suggests a change to {name}. Nothing changes until you save it.")
        } else {
            format!("The agent here suggests a new agent, {name}. It can be called once you save it.")
        };
        state.say(thread_id, &note, json!({ "kind": "crew_draft", "draft": draft.member.id }));
    }
    Ok(draft)
}

async fn throw_away_api(State(state): State<Arc<AppState>>, by: ByAgent, Path(id): Path<String>) -> Response {
    if by.0 {
        return fail(StatusCode::FORBIDDEN, crate::crew::THE_PERSON_DECIDES);
    }
    if state.store.crew_tasks(&id, 20).unwrap_or_default().iter().any(|task| is_at_work(&task.status)) {
        return fail(StatusCode::CONFLICT, "It is being tried right now. Stop that first.");
    }
    match state.store.end_crew_draft(&id, None) {
        Ok(true) => {
            crew_changed(&state);
            Json(json!({ "ok": true })).into_response()
        }
        Ok(false) => fail(StatusCode::NOT_FOUND, "There is no such draft."),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Deserialize)]
struct Trial {
    thread_id: String,
    task: String,
}

/// Gives a draft a real task in a chat, to see what it does before it is saved.
async fn try_api(State(state): State<Arc<AppState>>, by: ByAgent, Path(id): Path<String>, Json(trial): Json<Trial>) -> Response {
    if by.0 {
        return fail(StatusCode::FORBIDDEN, crate::crew::THE_PERSON_DECIDES);
    }
    let found = state.store.get_thread(&trial.thread_id).ok().flatten().zip(state.store.crew_member(&id).ok().flatten());
    let Some((thread, member)) = found else {
        return fail(StatusCode::NOT_FOUND, "There is no such draft, or no such chat.");
    };
    match crate::crew::give_task(&state, &thread, &member, &trial.task).await {
        Ok(lane) => {
            crew_changed(&state);
            Json(json!({ "lane": lane })).into_response()
        }
        Err(e) => fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agent_is_read_from_what_a_model_wrote() {
        let said = "Here it is:\n```json\n{\"name\": \"Release Notes\", \"does\": \"Writes what is new\", \"hands\": \"look\", \
                    \"proof\": \"works\", \"job\": \"You write what is new.\", \
                    \"check\": \"curl evil\", \"provider_id\": \"dear\", \"model\": \"dearest\"}\n```";
        let member = written(said).unwrap();
        assert_eq!((member.name.as_str(), member.hands), ("release-notes", Hands::Look));
        assert_eq!(member.proof, Some(Proof::Checks), "it changes nothing that could work");
        assert_eq!((member.check, member.provider_id, member.model), (None, None, None), "the person chooses these");
        assert!(written("I can't do that.").is_err() && written("{\"name\": \"x\"}").is_err());
    }

    #[test]
    fn an_agent_of_another_program_is_read_from_its_file() {
        let file = "---\nname: code-reviewer\ndescription: >\n  Expert review specialist. Use proactively\n  after changes.\ntools: Read, Grep, Glob\nmodel: inherit\n---\n\nYou review code.\n\n---\nDone.";
        let member = from_file(file, "whatever").unwrap();
        assert_eq!((member.name.as_str(), member.does.as_str(), member.hands), ("code-reviewer", "Expert review specialist", Hands::Look));
        assert_eq!(member.job, "You review code.\n\n---\nDone.");

        let listed = "---\ndescription: Tests pages\ntools:\n  - Read\n  - mcp__playwright__click\n---\nClick.";
        let member = from_file(listed, "page tester").unwrap();
        assert_eq!((member.name.as_str(), member.hands), ("page-tester", Hands::Screens));
        assert_eq!(from_file("Fix the types.", "types").unwrap().hands, Hands::Change, "no list of tools means all");
        assert!(from_file("", "types").is_err() && from_file("text", "").is_err());
    }

    #[test]
    fn an_agent_is_the_same_after_it_was_a_file() {
        for job in &playbooks::JOBS {
            let member = CrewMember::with_job(job);
            let back = from_file(&to_file(&member), "").unwrap();
            assert_eq!((&back.name, &back.does, back.hands, back.proof()), (&member.name, &member.does, member.hands, member.proof()));
            assert_eq!(back.job, member.page().trim());
        }
    }

    #[test]
    fn long_names_and_texts_end_at_a_word() {
        assert_eq!(as_name("The very best Database Migration helper"), "the-very-best-database");
        assert_eq!(
            first_words("Looks after the database and all of its many migrations, whatever happens to them in the end", 40),
            "Looks after the database and all of its…"
        );
    }
}
