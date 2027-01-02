//! What agents remember from one chat to the next, and the rules a project has for them.

use crate::access::ByAgent;
use crate::api::fail;
use crate::goals::Reply;
use crate::in_sandbox::Asker;
use crate::orchestrator::AppState;
use crate::project_keys::is_in_outside_copy;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post, put};
use axum::{Json, Router};
use nb_context::Guidance;
use nb_context::rules::{Discovered, RuleSource, count_sources, discover_rules, evaluate_rules, normalize_rel_path, save_nb_rule};
use nb_core::memory::{Memory, MemoryKind, MemoryPatch, MemoryScope, MemoryStatus, NewMemory, extract_corrections};
use nb_core::organize::NO_PROJECT;
use nb_core::settings::Remembering;
use nb_core::{Project, ProviderDriverKind, Thread, TimelineItem};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path as FsPath;
use std::sync::Arc;

/// How many files a message can be about, the ones named last first.
const MOST_FILES: usize = 32;
const MESSAGES_LOOKED_AT: usize = 8;
const CHARS_LOOKED_AT: usize = 20_000;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/memories", get(list_memories_api).post(create_memory_api))
        .route("/api/memories/{id}", patch(update_memory_api).delete(delete_memory_api))
        .route("/api/memories/{id}/forget", post(forget_memory_api))
        .route("/api/projects/{project_id}/rules", get(list_rules_api))
        .route("/api/projects/{project_id}/rules/nb", put(save_nb_rule_api))
        .route("/api/projects/{project_id}/rules/test", post(test_rules_api))
}

#[derive(Deserialize)]
struct ListMemoriesQuery {
    project_id: Option<String>,
    q: Option<String>,
    #[serde(default)]
    include_forgotten: bool,
    /// What NB Code's tools say, also for an agent that NB Code didn't start and that names no chat.
    agent_folder: Option<String>,
}

#[derive(Deserialize)]
struct CreateMemoryReq {
    scope: MemoryScope,
    project_id: Option<String>,
    kind: MemoryKind,
    title: String,
    content: String,
    globs: Option<String>,
    #[serde(default)]
    pinned: bool,
    /// What NB Code's tools say, also for an agent that NB Code didn't start and that names no chat.
    agent_folder: Option<String>,
}

#[derive(Deserialize)]
struct SaveNbRuleReq {
    /// False to change one that is there.
    new: bool,
    filename: String,
    description: Option<String>,
    always_apply: bool,
    globs: String,
    body: String,
}

#[derive(Deserialize)]
struct TestRulesReq {
    path: String,
}

/// Tells every open page. A memory about the person belongs to no project.
fn changed(state: &AppState, project_id: Option<&str>) {
    state.emit_ws_event("", project_id.unwrap_or_default(), json!({ "type": "memories_changed" }));
}

/// What an agent wants to remember reaches other chats, and a page or a file may have told it to. So it always waits for
/// the person, also when their own corrections count at once.
fn status_by(by_agent: bool) -> MemoryStatus {
    if by_agent { MemoryStatus::PendingReview } else { MemoryStatus::Active }
}

/// The chat of the agent that asks, or an error when it may not know what is remembered: files that a stranger wrote can
/// tell it to pass that on, unless the person allows it. When nobody can say where it works, that can't be told either.
pub(crate) fn chat_of_agent(state: &AppState, headers: &HeaderMap, folder: Option<&str>) -> Result<Option<Thread>, Response> {
    let asker = headers.get(crate::nb_mcp::ASKER_HEADER).and_then(|asker| asker.to_str().ok());
    if asker == Some(crate::nb_mcp::ANOTHER_COMPUTER) {
        return Ok(None);
    }
    let chat = asker.and_then(|id| state.store.get_thread(id).ok().flatten());
    let is_ours = |folder: &str| !is_in_outside_copy(state, folder);
    let may_know = match (asker, &chat) {
        (Some(_), Some(_)) if crate::outside_agents::is_let_through(headers) => true,
        (Some(_), chat) => chat.as_ref().is_some_and(|chat| chat.worktree_path.as_deref().is_none_or(is_ours)),
        (None, _) => folder.is_some_and(is_ours),
    };
    if may_know {
        Ok(chat)
    } else {
        Err(fail(StatusCode::FORBIDDEN, "Only agents that work on the project's own files can ask what is remembered."))
    }
}

pub(crate) fn only_the_person(ByAgent(by_agent): ByAgent) -> Result<(), Response> {
    if by_agent {
        Err(fail(StatusCode::FORBIDDEN, "Only the person changes what is remembered. Suggest a new memory instead."))
    } else {
        Ok(())
    }
}

fn project_of(state: &AppState, id: &str) -> Result<Project, Response> {
    match state.store.get_project(id) {
        Ok(Some(project)) => Ok(project),
        Ok(None) => Err(fail(StatusCode::NOT_FOUND, "Project not found.")),
        Err(e) => Err(fail(StatusCode::INTERNAL_SERVER_ERROR, e)),
    }
}

async fn list_memories_api(
    State(state): State<Arc<AppState>>,
    by: ByAgent,
    headers: HeaderMap,
    Query(query): Query<ListMemoriesQuery>,
) -> Response {
    let by_agent = by.0 || query.agent_folder.is_some();
    if by_agent && let Err(refused) = chat_of_agent(&state, &headers, query.agent_folder.as_deref()) {
        return refused;
    }
    let project_id = query.project_id.as_deref();
    if let Err(refused) = project_id.map_or(Ok(()), |project| Asker::of(&state, &headers).stays_in(project)) {
        return refused.into_response();
    }
    match (state.store.list_memories(project_id, query.include_forgotten, query.q.as_deref()), state.store.memory_counts(project_id)) {
        (Ok(mut memories), Ok(counts)) => {
            // What waits, and what the person said no to, is only for the person to read.
            if by_agent {
                memories.retain(|memory| memory.status == MemoryStatus::Active);
            }
            let from: HashMap<&str, String> = memories
                .iter()
                .filter_map(|memory| memory.source_thread_id.as_deref())
                .filter_map(|id| Some((id, state.store.get_thread(id).ok()??.title)))
                .collect();
            Json(json!({ "memories": memories, "counts": counts, "threads": from })).into_response()
        }
        (Err(e), _) | (_, Err(e)) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

async fn create_memory_api(
    State(state): State<Arc<AppState>>,
    by: ByAgent,
    headers: HeaderMap,
    Json(req): Json<CreateMemoryReq>,
) -> Response {
    let by_agent = by.0 || req.agent_folder.is_some();
    let chat = match by_agent.then(|| chat_of_agent(&state, &headers, req.agent_folder.as_deref())).transpose() {
        Ok(chat) => chat.flatten(),
        Err(refused) => return refused,
    };
    if let Err(refused) = req.project_id.as_deref().map_or(Ok(()), |project| Asker::of(&state, &headers).stays_in(project)) {
        return refused.into_response();
    }
    // A chat without a project has nothing that only goes for its project.
    let of_nothing = req.project_id.as_deref() == Some(NO_PROJECT);
    let input = NewMemory {
        scope: if of_nothing { MemoryScope::User } else { req.scope },
        project_id: req.project_id,
        kind: req.kind,
        title: req.title,
        content: req.content,
        globs: req.globs,
        source_thread_id: chat.map(|chat| chat.id),
        pinned: req.pinned && !by_agent,
        status: status_by(by_agent),
        by_agent,
    };
    match state.store.save_memory(input) {
        Ok((memory, replaced)) => {
            changed(&state, memory.project_id.as_deref());
            (StatusCode::CREATED, Json(json!({ "memory": memory, "replaced": replaced }))).into_response()
        }
        Err(e) => fail(StatusCode::BAD_REQUEST, e),
    }
}

async fn update_memory_api(
    State(state): State<Arc<AppState>>,
    by: ByAgent,
    Path(id): Path<String>,
    Json(patch): Json<MemoryPatch>,
) -> Response {
    if let Err(refused) = only_the_person(by) {
        return refused;
    }
    match state.store.update_memory(&id, patch) {
        Ok(Some((memory, replaced))) => {
            changed(&state, memory.project_id.as_deref());
            Json(json!({ "memory": memory, "replaced": replaced })).into_response()
        }
        Ok(None) => fail(StatusCode::NOT_FOUND, "Memory not found."),
        Err(e) => fail(StatusCode::BAD_REQUEST, e),
    }
}

async fn forget_memory_api(State(state): State<Arc<AppState>>, by: ByAgent, Path(id): Path<String>) -> Response {
    if let Err(refused) = only_the_person(by) {
        return refused;
    }
    gone(&state, state.store.forget_memory(&id))
}

async fn delete_memory_api(State(state): State<Arc<AppState>>, by: ByAgent, Path(id): Path<String>) -> Response {
    if let Err(refused) = only_the_person(by) {
        return refused;
    }
    gone(&state, state.store.delete_memory(&id))
}

fn gone(state: &AppState, done: anyhow::Result<bool>) -> Response {
    match done {
        Ok(true) => {
            changed(state, None);
            Json(json!({ "ok": true })).into_response()
        }
        Ok(false) => fail(StatusCode::NOT_FOUND, "Memory not found."),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

/// Away from the threads that answer requests, which many files would hold up.
async fn apart<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    tokio::task::spawn_blocking(work).await.expect("reading rules doesn't panic")
}

async fn rules_in(root: &FsPath) -> Discovered {
    let (names, root) = (crate::file_index::names(root).await, root.to_path_buf());
    apart(move || discover_rules(&root, &names)).await
}

async fn list_rules_api(State(state): State<Arc<AppState>>, Path(project_id): Path<String>) -> Response {
    let project = match project_of(&state, &project_id) {
        Ok(project) => project,
        Err(refused) => return refused,
    };
    let Discovered { rules, left_out } = rules_in(FsPath::new(&project.workspace_root)).await;
    Json(json!({ "sources": count_sources(&rules), "rules": rules, "left_out": left_out })).into_response()
}

async fn save_nb_rule_api(State(state): State<Arc<AppState>>, Path(project_id): Path<String>, Json(req): Json<SaveNbRuleReq>) -> Response {
    let project = match project_of(&state, &project_id) {
        Ok(project) => project,
        Err(refused) => return refused,
    };
    let root = FsPath::new(&project.workspace_root);
    match save_nb_rule(root, req.new, &req.filename, req.description.as_deref(), req.always_apply, &req.globs, &req.body) {
        Ok(rule) => {
            changed(&state, Some(&project_id));
            Json(json!({ "rule": rule })).into_response()
        }
        Err(e) => fail(StatusCode::BAD_REQUEST, e),
    }
}

async fn test_rules_api(State(state): State<Arc<AppState>>, Path(project_id): Path<String>, Json(req): Json<TestRulesReq>) -> Response {
    let project = match project_of(&state, &project_id) {
        Ok(project) => project,
        Err(refused) => return refused,
    };
    let root = FsPath::new(&project.workspace_root);
    let path = normalize_rel_path(Some(root), &req.path);
    let rules = rules_in(root).await.rules;
    let file = path.clone();
    let matches = apart(move || evaluate_rules(&rules, &[file])).await;
    Json(json!({ "matches": matches, "path": path })).into_response()
}

/// `/remember <fact>`, or `/remember [user] <fact>` for something that goes for every project.
fn parse_remember_command(message: &str) -> Option<(Option<MemoryScope>, &str)> {
    let rest = message.trim().strip_prefix("/remember")?;
    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let rest = rest.trim();
    let scoped = |mark: &str, scope| rest.strip_prefix(mark).map(|fact| (Some(scope), fact.trim()));
    scoped("[user]", MemoryScope::User).or_else(|| scoped("[project]", MemoryScope::Project)).or(Some((None, rest)))
}

fn short_title(text: &str) -> String {
    let first = text.lines().next().unwrap_or_default().trim();
    if first.chars().count() <= 72 { first.into() } else { first.chars().take(71).collect::<String>() + "…" }
}

/// Looks at a message on its way to a thread. `/remember` ends here, without a model. From any other of the person's
/// messages it keeps how they want things done.
pub fn listen(state: &AppState, thread_id: &str, message: &str, by_agent: bool) -> Option<Reply> {
    let thread = state.store.get_thread(thread_id).ok().flatten()?;
    let in_project = (thread.project_id != NO_PROJECT).then(|| thread.project_id.clone());
    let own_scope = if in_project.is_some() { MemoryScope::Project } else { MemoryScope::User };
    let Some((scope, fact)) = parse_remember_command(crate::references::without_shown(message).0) else {
        if !by_agent {
            capture_corrections(state, in_project.as_deref(), own_scope, thread_id, message);
        }
        return None;
    };
    let refuse = |why: String| Some(Err((StatusCode::BAD_REQUEST, Json(json!({ "error": why })))));
    if fact.is_empty() {
        return refuse("Say what to remember, for example: /remember Always use pnpm instead of npm".into());
    }
    let saved = state.store.save_memory(NewMemory {
        scope: scope.unwrap_or(own_scope),
        project_id: in_project,
        kind: MemoryKind::Preference,
        // Before it is cut: what is left of a key isn't found any more.
        title: short_title(&nb_core::redact_text(fact)),
        content: fact.into(),
        globs: None,
        source_thread_id: Some(thread.id.clone()),
        pinned: !by_agent,
        status: status_by(by_agent),
        by_agent,
    });
    let (memory, replaced) = match saved {
        Ok(saved) => saved,
        Err(e) => return refuse(format!("{e:#}")),
    };
    if let Err(e) = crate::crew::write_down(state, &thread, None, &nb_core::redact_text(message.trim()), json!({ "kind": "remember" })) {
        return refuse(format!("The message could not be saved: {e:#}"));
    }
    let place = if memory.scope == MemoryScope::User { "every project" } else { "this project" };
    let said = match memory.status {
        MemoryStatus::Active if replaced.is_empty() => format!("Remembered for {place}"),
        MemoryStatus::Active => format!("Remembered for {place}, in place of: {}", replaced.join("; ")),
        _ => format!("Waits for your approval to be remembered for {place}"),
    };
    state.say(thread_id, &said, json!({ "kind": "remembered" }));
    changed(state, memory.project_id.as_deref());
    Some(Ok((
        StatusCode::OK,
        Json(json!({ "ok": true, "mode": "remembered", "thread_id": thread.id, "memory": memory, "replaced": replaced })),
    )))
}

fn capture_corrections(state: &AppState, project_id: Option<&str>, scope: MemoryScope, thread_id: &str, message: &str) {
    let status = match nb_core::load_user_settings().harness.remember_corrections {
        Remembering::Off => return,
        Remembering::Save => MemoryStatus::Active,
        Remembering::Suggest => MemoryStatus::PendingReview,
    };
    // Sent again by the person, it still says who wrote it.
    if message.lines().any(|line| crate::fleet_harness::sender_mark(line).is_some()) {
        return;
    }
    // What they quote or attach is not what they say themselves.
    let own: Vec<String> = crate::references::own_lines(message).collect();
    let mut kept = Vec::new();
    for found in extract_corrections(&own.join("\n")) {
        let memory =
            NewMemory { scope, project_id: project_id.map(String::from), source_thread_id: Some(thread_id.into()), status, ..found };
        match state.store.save_memory(memory) {
            Ok((memory, _)) => kept.push(memory),
            Err(e) => tracing::warn!("a memory could not be saved: {e:#}"),
        }
    }
    if !kept.is_empty() {
        let waiting = |memory: &&Memory| memory.status == MemoryStatus::PendingReview;
        let suggested: Vec<Value> = kept.iter().filter(waiting).map(|memory| json!({ "id": memory.id, "title": memory.title })).collect();
        let event = json!({ "type": "memories_changed", "suggested": suggested });
        state.emit_ws_event(thread_id, project_id.unwrap_or_default(), event);
    }
}

/// The files a message is about: those it names, then those of the steps and messages before it, the latest first.
fn files_in_play(root: &FsPath, message: &str, earlier: &[TimelineItem]) -> Vec<String> {
    let mut files: Vec<String> = Vec::new();
    // `C:\folder` has a colon, which ends a word below, and its backslashes are doubled in the steps.
    let on_a_drive = root.to_str().filter(|root| root.contains(':')).map(|root| format!("{}/", root.replace('\\', "/")));
    let mut look = |text: &str| {
        let text = text.get(..text.floor_char_boundary(CHARS_LOOKED_AT)).unwrap_or(text);
        let text = match &on_a_drive {
            Some(root) => &text.replace("\\\\", "/").replace('\\', "/").replace(&format!("file:///{root}"), "").replace(root, ""),
            None => text,
        };
        for word in text.split(|c: char| c.is_whitespace() || "`\"'()[]{}<>,;:|=#".contains(c)) {
            if files.len() >= MOST_FILES {
                return;
            }
            let word = word.trim_start_matches('@').trim_end_matches(['.', '!', '?', '*', '\\']);
            // `file:///folder/a.ts` leaves three slashes, an address two.
            let word = word.strip_prefix("//").filter(|path| path.starts_with('/')).unwrap_or(word);
            if word.len() < 3 || word.starts_with("//") || word.contains("..") || !word.contains('.') {
                continue;
            }
            let path = normalize_rel_path(Some(root), word);
            // A file can be new, but a word with a dot and no folder is mostly something else.
            let is_file = !path.starts_with(['/', '~']) && (path.contains('/') || nb_core::inside::is_file(&root.join(&path)));
            if is_file && !files.contains(&path) {
                files.push(path);
            }
        }
    };
    look(message);
    for item in earlier.iter().rev().take(MESSAGES_LOOKED_AT) {
        let details: Value = serde_json::from_str(&item.metadata_json).unwrap_or_default();
        for step in details["tools"].as_array().into_iter().flatten().rev() {
            look(step["arguments"].as_str().unwrap_or_default());
        }
        look(&item.content);
    }
    files
}

/// The files that an agent's own program puts before it. It would only read them twice.
fn reads_itself(driver: &ProviderDriverKind) -> &'static [RuleSource] {
    match driver {
        // NB Code writes the whole request, or knows nothing about the program.
        ProviderDriverKind::OpenAiCompat | ProviderDriverKind::AnthropicApi | ProviderDriverKind::AcpAgent => &[],
        ProviderDriverKind::ClaudeCli => &[RuleSource::ClaudeMd, RuleSource::AgentsMd],
        ProviderDriverKind::CursorCli => &[RuleSource::CursorRule, RuleSource::AgentsMd, RuleSource::ClaudeMd],
        ProviderDriverKind::CodexCli | ProviderDriverKind::AntigravityAcp | ProviderDriverKind::GrokAcp | ProviderDriverKind::MuseCli => {
            &[RuleSource::AgentsMd]
        }
    }
}

/// Whose words and files an agent works with.
#[derive(Clone, Copy, PartialEq)]
pub enum Work {
    Own,
    /// A stranger wrote the files.
    FilesFromOutside,
    /// A stranger asked for it, and hears what comes of it. The files are what the project has committed.
    AskedFromOutside,
}

/// The work in `folder` for a chat, or for a helper of it. A helper answers the chat, so the folder of that one counts too,
/// also when the helper has a copy of the project's own files.
pub fn whose_work(state: &AppState, chat: Option<&str>, folder: &str) -> Work {
    if chat.is_some_and(|id| state.store.is_from_outside(id)) {
        return Work::AskedFromOutside;
    }
    let with_files_from_outside = chat.is_some_and(|id| has_files_from_outside(state, id));
    if with_files_from_outside || is_in_outside_copy(state, folder) { Work::FilesFromOutside } else { Work::Own }
}

/// Whether a stranger asked for a chat or wrote its files, so that only those get it whom the person chose for it.
pub fn is_from_strangers(state: &AppState, thread_id: &str) -> bool {
    state.store.is_from_outside(thread_id) || has_files_from_outside(state, thread_id)
}

/// Whether the folder of a chat is a copy of what someone outside wrote. When that can't be read, it is.
fn has_files_from_outside(state: &AppState, thread_id: &str) -> bool {
    match state.store.get_thread(thread_id) {
        Ok(Some(chat)) => chat.worktree_path.is_some_and(|folder| is_in_outside_copy(state, &folder)),
        _ => true,
    }
}

/// What an agent is told of the memories and rules for a message. In work from outside nothing is said of what the person
/// wants remembered. Where a stranger wrote the files, the rules are those of the project's own folder. One who asked for the
/// work gets those of the copy instead: the own folder can have some that nobody committed. `own_folder` is where the agent finds
/// that folder.
pub async fn guidance(
    state: &AppState,
    project: &Project,
    root: &FsPath,
    driver: &ProviderDriverKind,
    message: &str,
    earlier: &[TimelineItem],
    work: Work,
    own_folder: &FsPath,
) -> Guidance {
    let memories = if work == Work::Own { state.store.list_memories(Some(&project.id), false, None) } else { Ok(Vec::new()) };
    let memories: Vec<Memory> = memories.unwrap_or_else(|e| {
        tracing::warn!("could not read the memories of {}: {e:#}", project.id);
        Vec::new()
    });
    let mut rules = rules_in(if work == Work::FilesFromOutside { FsPath::new(&project.workspace_root) } else { root }).await.rules;
    // From outside it is started without them, or would read the stranger's files of these names.
    let reads_itself = if work == Work::Own { reads_itself(driver) } else { &[] };
    if work == Work::FilesFromOutside {
        // At the same path it would find theirs.
        for rule in &mut rules {
            rule.path = own_folder.join(&rule.path).to_string_lossy().into_owned();
        }
    }
    let (root, message) = (root.to_path_buf(), message.to_string());
    let earlier = earlier[earlier.len().saturating_sub(MESSAGES_LOOKED_AT)..].to_vec();
    if rules.len() <= 32 && memories.len() <= 64 {
        return Guidance::new(rules, reads_itself, &memories, &files_in_play(&root, &message, &earlier), &message);
    }
    apart(move || Guidance::new(rules, reads_itself, &memories, &files_in_play(&root, &message, &earlier), &message)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_rule_counts_from_the_moment_it_is_written() {
        let root = std::env::temp_dir().join(nb_core::new_id("nb-rules"));
        std::fs::create_dir_all(&root).unwrap();
        let paths = async || rules_in(&root).await.rules.into_iter().map(|rule| rule.path).collect::<Vec<_>>();
        assert!(paths().await.is_empty());
        save_nb_rule(&root, true, "ui.md", Some("Looks"), true, "", "Use the theme.").unwrap();
        assert_eq!(paths().await, [".nb/rules/ui.md"]);
        std::fs::write(root.join("AGENTS.md"), "Be brief.").unwrap();
        assert_eq!(paths().await.len(), 2);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn remember_is_a_command_only_at_the_start() {
        assert_eq!(parse_remember_command("Please /remember this"), None);
        assert_eq!(parse_remember_command("/remembered something"), None);
        assert_eq!(parse_remember_command(" /remember Always run the tests"), Some((None, "Always run the tests")));
        assert_eq!(parse_remember_command("/remember [user] Be brief"), Some((Some(MemoryScope::User), "Be brief")));
        assert_eq!(parse_remember_command("/remember [project]\nUse pnpm"), Some((Some(MemoryScope::Project), "Use pnpm")));
        assert_eq!(parse_remember_command("/remember"), Some((None, "")));
    }

    #[test]
    fn files_on_a_windows_drive_are_found_too() {
        let message = r#"Fix C:\work\app\src\page.ts, then {"file_path":"C:\\work\\app\\db\\001.sql"} and D:\other\b.ts"#;
        assert_eq!(files_in_play(FsPath::new(r"C:\work\app"), message, &[]), ["src/page.ts", "db/001.sql"]);
    }

    #[test]
    fn files_are_found_in_words_links_and_steps() {
        let root = std::env::temp_dir().join(nb_core::new_id("nb-files"));
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("Cargo.toml"), "").unwrap();
        let link = reqwest::Url::from_file_path(root.join("db/a.sql")).unwrap();
        let message = format!(
            "Fix `src/api/users.ts:12` and Cargo.toml, not version 1.2. See [a.sql]({link}#L3), https://example.com/x/y.html, \
             /etc/hosts.conf and ../other/b.ts. @docs/start.md!"
        );
        let step = json!({ "tools": [{ "arguments": r#"{"file_path":"web/page.tsx","old_string":"a"}"# }] });
        let earlier = TimelineItem {
            id: "m".into(),
            project_id: "p".into(),
            epoch_id: "e".into(),
            thread_id: None,
            lane_id: None,
            role: "assistant".into(),
            content: "I changed src/api/users.ts and lib/new.rs.".into(),
            metadata_json: step.to_string(),
            tokens_in: 0,
            tokens_out: 0,
            cached_tokens: 0,
            provider_id: None,
            model: None,
            node: None,
            latency_ms: None,
            created_at: chrono::Utc::now(),
        };
        let found = files_in_play(&root, &message, &[earlier]);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(found, ["src/api/users.ts", "Cargo.toml", "db/a.sql", "docs/start.md", "web/page.tsx", "lib/new.rs"]);
    }
}
