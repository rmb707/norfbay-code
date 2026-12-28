//! Agents that work with files a stranger wrote. Those files can tell them anything, and an agent's shell can read the key of
//! the owner's programs. So NB Code looks for whom a program works, by what it and the programs above it were started with. An
//! agent found that way gets nothing from the API but its tools, and `outside_tools` says which of them ask the person first.
//! That holds an agent that was talked into something. It doesn't hold a program that is made to get around it: one that
//! detaches itself and hides where it came from isn't found, and neither is one that comes in through Tailscale's address.

use crate::access;
use crate::nb_mcp::{self, ASKER_HEADER, HELPER_HEADER};
use crate::nb_mcp_toolsets::Choice;
use crate::orchestrator::AppState;
use anyhow::{Context, Result, bail};
use axum::Json;
use axum::extract::{Query, Request, State};
use axum::http::{Extensions, HeaderMap, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use nb_core::started::Started;
use nb_core::{SubagentLane, Thread};
use nb_providers::AskUserFn;
use nb_providers::cli_bridges::asks_by_itself;
use nb_providers::outside_tools::{self, Caller, Own};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// Shown by the requests of a tool that may run. No agent sees it: they are made by NB Code itself.
pub const LET_THROUGH: &str = "x-nb-let-through";
/// Where an agent's tools ask whether NB Code has to run them for it.
pub const HELD_PATH: &str = "/api/mcp/held";
/// Says what belongs before the words of some chats and helpers.
pub const NOTE_PATH: &str = "/api/mcp/note";
const ANSWER_WAIT: Duration = Duration::from_secs(600);

tokio::task_local! {
    /// Set while NB Code runs a tool for such an agent, with the name it asks under if it asks for each change.
    static HOLDS: (Agent, Option<String>);
}

/// The agent whose tool runs here, if it is one of these.
pub fn held() -> Option<(Agent, Option<String>)> {
    HOLDS.try_with(Clone::clone).ok()
}

pub fn let_through() -> &'static str {
    static WORD: OnceLock<String> = OnceLock::new();
    WORD.get_or_init(|| nb_core::access_key::random().expect("random numbers"))
}

/// An agent that works with a stranger's files.
#[derive(Clone)]
pub struct Agent {
    state: Arc<AppState>,
    chat: Option<Thread>,
    helper: Option<SubagentLane>,
    /// Such as `pull request #42 by mona`.
    whose: String,
    /// Where it reached NB Code.
    pub base: String,
}

fn nobody(id: &str) -> String {
    format!("it says that it works for `{id}`, which isn't here")
}

impl Agent {
    /// `None` for one that works with the project's own files.
    fn find(state: &Arc<AppState>, who: Started, base: &str) -> Result<Option<Self>> {
        // An agent that wrote the variable itself can have left it empty.
        let given = |id: Option<String>| id.filter(|id| !id.trim().is_empty());
        let lane = given(who.lane).map(|id| state.store.get_lane(&id)?.with_context(|| nobody(&id))).transpose()?;
        let thread = lane.as_ref().and_then(|lane| lane.parent_thread_id.clone()).or(given(who.thread));
        let chat = thread.map(|id| state.store.get_thread(&id)?.with_context(|| nobody(&id))).transpose()?;
        // A helper tells its chat what it finds, so it counts where either of them works.
        let folders = [
            lane.as_ref().and_then(|lane| lane.worktree_path.as_ref()).map(PathBuf::from),
            chat.as_ref().and_then(|chat| chat.worktree_path.as_ref()).map(PathBuf::from),
            who.folder,
        ];
        let whose = folders.into_iter().flatten().find_map(|folder| outside_tools::stranger_in(&folder));
        let agent = |whose| Self { state: state.clone(), chat, helper: lane, whose, base: base.into() };
        Ok(whose.map(agent))
    }

    /// Who sends a request, by the program that it comes from and by what it says. A program can say anything, so that only adds
    /// a reason to hold it. And whatever it shows to get in, such as the key of a browser, says nothing about who it is.
    async fn of(state: &Arc<AppState>, headers: &HeaderMap, extensions: &Extensions) -> Result<Option<Self>> {
        if !nb_core::outside::are_strangers_there() && extensions.get::<access::Held>().is_none() {
            return Ok(None);
        }
        let peer = access::peer(extensions).context("it doesn't say where it comes from")?;
        let base = peer.own_address();
        let is_local = extensions.get::<access::Caller>() == Some(&access::Caller::Local);
        let all = async || match peer.works_for(is_local).await {
            Some(all) => Ok(all.to_vec()),
            // Tailscale's own service belongs to somebody else, and nobody can look at it.
            None if !is_local => Ok(Vec::new()),
            // It has ended, or this system hides what it does, as Linux does with the other end of a tunnel through SSH.
            None => bail!(
                "it can't see which program asks, and needs to while a chat works with somebody else's pull request. Through an SSH tunnel, \
                 open NB Code over Tailscale instead"
            ),
        };
        let mut all = match extensions.get() {
            // Nobody sees which program asks out of the sandbox. NB Code itself wrote the ticket that it shows.
            Some(access::Held(held)) => {
                let said = |name| held.get(name).cloned();
                vec![Started { thread: said("NB_CODE_THREAD_ID"), lane: said("NB_CODE_LANE_ID"), folder: None }]
            }
            None => all().await?,
        };
        let named = |name| headers.get(name).and_then(|id| id.to_str().ok()).map(String::from);
        let thread = named(ASKER_HEADER).filter(|id| ![nb_mcp::ANOTHER_COMPUTER, nb_mcp::IN_SANDBOX, nb_mcp::UNNAMED].contains(&&**id));
        all.push(Started { thread, lane: named(HELPER_HEADER), folder: None });
        // A helper counts for the chat it belongs to, so a chat named next to one of another is looked at by itself.
        let chats: Vec<_> = all.iter().filter(|who| who.lane.is_some()).map(|who| Started { lane: None, ..who.clone() }).collect();
        let mut unsure = None;
        for who in all.into_iter().chain(chats) {
            match Self::find(state, who, &base) {
                Ok(None) => {}
                Ok(agent) => return Ok(agent),
                Err(why) => unsure = unsure.or(Some(why)),
            }
        }
        unsure.map_or(Ok(None), Err)
    }

    /// What NB Code's tools know about who uses them.
    pub fn caller(&self) -> HashMap<String, String> {
        let chat = self.chat.as_ref().map(|chat| ("NB_CODE_THREAD_ID".into(), chat.id.clone()));
        let helper = self.helper.as_ref().map(|lane| ("NB_CODE_LANE_ID".into(), lane.id.clone()));
        chat.into_iter().chain(helper).collect()
    }

    /// Puts a question in its chat, if anyone is there to answer.
    fn asks(&self) -> Option<AskUserFn> {
        let (state, chat) = (self.state.clone(), self.chat.as_ref()?.id.clone());
        if nb_providers::permission::is_unattended(&state.store, &chat) {
            return None;
        }
        Some(Arc::new(move |question, options, placeholder| {
            let (state, chat) = (state.clone(), chat.clone());
            Box::pin(async move {
                let (_, answer) = crate::api::ask_in_chat(&state, &chat, question, options, placeholder, ANSWER_WAIT).await;
                answer?.context("the question was closed")
            })
        }))
    }

    /// Runs a tool for it with `run`. Asks the person first where it reaches out, or where `asks_as` says that this agent asks for
    /// each that changes something.
    pub async fn uses(
        &self,
        name: &str,
        args: &Value,
        asks_as: Option<&str>,
        run: impl AsyncFnOnce(Value) -> Result<Value>,
    ) -> Result<Value> {
        let store = &self.state.store;
        let chat = self.chat.as_ref().map(|chat| chat.id.as_str());
        if chat.is_some_and(|chat| store.is_from_outside(chat))
            && let Some(refusal) = nb_mcp::not_from_outside(name, args, chat)
        {
            bail!(refusal);
        }
        let is_own_helper = |id: &str| {
            let lane = store.get_lane(id).ok().flatten();
            lane.is_some_and(|lane| lane.parent_thread_id.is_some() && lane.parent_thread_id.as_deref() == chat)
        };
        let is_own_pull_request = |named: &str| {
            let links = chat.and_then(|chat| store.list_pull_requests(Some(chat)).ok()).unwrap_or_default();
            links.iter().any(|link| named == link.url || named.trim_start_matches('#') == link.number.to_string())
        };
        let helper = self.helper.as_ref().map(|lane| lane.id.as_str());
        // Its question stands in the chat that started it. An agent wrote the title, so it is cut short.
        let named = |lane: &SubagentLane| {
            let title: String = lane.title.chars().take(80).collect();
            format!("The helper “{}”", outside_tools::visible(&title))
        };
        let own = Own {
            chat,
            helper,
            project: self.chat.as_ref().map_or("", |chat| &chat.project_id),
            is_own_helper: &is_own_helper,
            is_own_pull_request: &is_own_pull_request,
        };
        let asks = self.asks();
        let caller = Caller {
            agent: helper.or(chat).unwrap_or_default(),
            name: &self.helper.as_ref().map_or("The agent".into(), named),
            chat: chat.unwrap_or_default(),
            whose: &self.whose,
            ask: asks.as_ref(),
            store,
            browser: Some(&self.state.browser),
        };
        let asks_anyway = asks_as.is_some() && !nb_mcp::READ_ONLY_TOOLS.contains(&name) && !asks_by_itself(name);
        let known = nb_mcp::arguments_of(name).unwrap_or_default();
        let (args, place) = caller.before(&own, name, args, &known, asks_anyway).await.map_err(anyhow::Error::msg)?;
        let done = run(args.clone()).await?;
        let page = args["session_id"].as_str().or(done["session_id"].as_str());
        caller.after(name, page, place.as_ref()).await.map_err(anyhow::Error::msg)?;
        Ok(done)
    }
}

/// Answers what its tools pass on. `caller` is what the ticket says of one that is in the sandbox too.
pub async fn answer(
    agent: Agent,
    mut caller: HashMap<String, String>,
    choice: &Choice,
    asks_as: Option<String>,
    message: Value,
) -> Option<Value> {
    let base = agent.base.clone();
    caller.extend(agent.caller());
    HOLDS.scope((agent, asks_as), nb_mcp::handle_for(caller, &base, choice, message)).await
}

/// What such an agent gets from the API itself: its tools, and a question in its own chat.
fn is_open(method: &Method, path: &str, agent: &Agent) -> bool {
    let asks = agent.chat.as_ref().is_some_and(|chat| path == format!("/api/threads/{}/ask", chat.id));
    path == "/api/mcp" || path == HELD_PATH || path == "/api/health" || (asks && *method == Method::POST)
}

/// Whether a tool makes this request that may run: it stays inside, or the person said yes.
pub fn is_let_through(headers: &HeaderMap) -> bool {
    headers.get(LET_THROUGH).is_some_and(|word| crate::devices::is_same(word.to_str().unwrap_or_default(), let_through()))
}

pub async fn guard(State(state): State<Arc<AppState>>, mut req: Request, next: Next) -> Response {
    if !req.uri().path().starts_with("/api/") || is_let_through(req.headers()) {
        return next.run(req).await;
    }
    let agent = match Agent::of(&state, req.headers(), req.extensions()).await {
        Ok(None) => return next.run(req).await,
        Ok(Some(agent)) => agent,
        Err(why) => return access::refuse(&format!("{why:#}")),
    };
    if !is_open(req.method(), req.uri().path(), &agent) {
        tracing::warn!("refused {} {}: its agent works with the files of {}", req.method(), req.uri().path(), agent.whose);
        let error = format!(
            "You work with the files of {}, so you can't use NB Code's API. Use your nb_ tools: they ask the person first where that is needed.",
            agent.whose
        );
        return (StatusCode::FORBIDDEN, Json(json!({ "ok": false, "error": error }))).into_response();
    }
    req.extensions_mut().insert(agent);
    next.run(req).await
}

/// Whether NB Code has to run the tools of whoever asks.
pub async fn held_api(agent: Option<axum::Extension<Agent>>) -> Json<Value> {
    Json(json!({ "held": agent.is_some() }))
}

#[derive(serde::Deserialize)]
pub struct NoteQuery {
    ids: String,
}

pub async fn note_api(State(state): State<Arc<AppState>>, Query(NoteQuery { ids }): Query<NoteQuery>) -> Json<Value> {
    Json(json!({ "note": outside_tools::note_on(&state.store, ids.split(',')) }))
}

/// Whose words an agent reads in this answer of a tool: the chats and helpers in it that say something there.
fn who_speaks(name: &str, args: &Value, answer: &Value) -> Vec<String> {
    fn below(node: &Value, all: &mut Vec<Value>) {
        all.push(node["thread_id"].clone());
        all.extend(node["subagents"].as_array().into_iter().flatten().map(|lane| lane["lane_id"].clone()));
        node["children"].as_array().into_iter().flatten().for_each(|node| below(node, all));
    }
    let mut all = Vec::new();
    match name {
        "nb_thread_read" | "nb_thread_wait" => all.push(args["thread_id"].clone()),
        "nb_read_subagent" => all.push(args["lane_id"].clone()),
        "nb_list_subagents" | "nb_wait_subagents" => {
            all.extend(answer["lanes"].as_array().into_iter().flatten().map(|lane| lane["id"].clone()));
        }
        "nb_thread_tree" => below(&answer["root"], &mut all),
        _ => {}
    }
    all.iter().filter_map(Value::as_str).map(|id| id.trim().to_string()).collect()
}

/// What an agent has to know before it reads this answer: that a stranger's files can have a say in it. Mostly nothing.
pub async fn note_before(base_url: &str, name: &str, args: &Value, answer: &Value) -> Result<String> {
    let ids = who_speaks(name, args, answer);
    if ids.is_empty() {
        return Ok(String::new());
    }
    let path = format!("{NOTE_PATH}?ids={}", nb_mcp::percent_encode(&ids.join(",")));
    let told = nb_mcp::api_json_ok(base_url, Method::GET, &path, None).await?;
    Ok(told["note"].as_str().unwrap_or_default().trim_end().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::access::{Caller::*, Peer};
    use axum::extract::ConnectInfo;

    /// An error when that isn't clear.
    async fn is_held(state: &Arc<AppState>, caller: Option<access::Caller>, works_for: Option<Vec<Started>>) -> Result<bool, ()> {
        let mut extensions = Extensions::new();
        extensions.insert(ConnectInfo(Peer::working_for(works_for)));
        caller.into_iter().for_each(|caller| _ = extensions.insert(caller));
        Agent::of(state, &HeaderMap::new(), &extensions).await.map(|agent| agent.is_some()).map_err(|_| ())
    }

    #[tokio::test]
    async fn what_is_not_clear_is_refused_only_while_there_is_a_strangers_copy() {
        const ALONE: &str = "TEST_RUNS_ALONE";
        // Other tests make such copies, so this one needs a program of its own.
        if std::env::var_os(ALONE).is_none() {
            let name = "outside_agents::tests::what_is_not_clear_is_refused_only_while_there_is_a_strangers_copy";
            let mut test = tokio::process::Command::new(std::env::current_exe().unwrap());
            let done = test.args(["--exact", name]).env(ALONE, "1").output().await.unwrap();
            let said = String::from_utf8_lossy(&done.stdout);
            assert!(done.status.success() && said.contains("1 passed"), "{said}{}", String::from_utf8_lossy(&done.stderr));
            return;
        }
        let (state, project, _) = crate::orchestrator::tests::make_test_state();
        let nobody = Started { thread: Some("thr_nobody".into()), ..Started::default() };
        let both = async || (is_held(&state, Some(Local), None).await, is_held(&state, Some(Local), Some(vec![nobody.clone()])).await);
        assert_eq!(both().await, (Ok(false), Ok(false)));
        state.store.mark_outside_copy_of(&project.id, "/nowhere/boat", nb_core::outside::FROM_BOAT).unwrap();
        state.store.mark_outside_copy_of(&project.id, "/nowhere/member", "pull request #41 by rita").unwrap();
        nb_core::outside::author_may_write(std::path::Path::new("/nowhere/member")).unwrap();
        assert_eq!(both().await, (Ok(false), Ok(false)), "neither is a stranger's");
        state.store.mark_outside_copy_of(&project.id, "/nowhere/theirs", "pull request #42 by mona").unwrap();
        assert_eq!(both().await, (Err(()), Err(())));
    }

    #[tokio::test]
    async fn whoever_opened_the_connection_counts_whatever_it_shows() {
        let (state, project, _) = crate::orchestrator::tests::make_test_state();
        let folder = std::env::temp_dir().join(nb_core::new_id("nb-theirs"));
        state.store.mark_outside_copy_of(&project.id, &folder.to_string_lossy(), "pull request #42 by mona").unwrap();
        let chat = state.store.create_thread(&project.id, nb_core::ThreadKind::Task, "Mine".into(), None, None, None, None).unwrap().id;
        let theirs = Started { folder: Some(folder), ..Started::default() };
        let mine = Started { thread: Some(chat), ..Started::default() };
        let nobody = Started { thread: Some("thr_nobody".into()), ..Started::default() };
        let tailnet = || Tailnet { login: "me@example.com".into(), address: "100.64.0.9".into() };
        let is_held = async |caller, works_for| is_held(&state, caller, works_for).await;
        // Its own words, a browser's key, the address Tailscale uses, the link and a webhook, which has no caller.
        for caller in [Some(Local), Some(tailnet()), Some(Linked { device: "dev_1".into() }), None] {
            assert_eq!(is_held(caller.clone(), Some(vec![theirs.clone(), mine.clone()])).await, Ok(true), "{caller:?}");
            assert_eq!(is_held(caller.clone(), Some(vec![nobody.clone(), theirs.clone()])).await, Ok(true), "{caller:?}");
            assert_eq!(is_held(caller.clone(), Some(vec![nobody.clone()])).await, Err(()), "{caller:?}");
            assert_eq!(is_held(caller.clone(), Some(vec![mine.clone()])).await, Ok(false), "{caller:?}");
            assert_eq!(is_held(caller.clone(), Some(vec![])).await, Ok(false), "{caller:?}");
            // Tailscale's service belongs to somebody else, so nobody can look at it.
            let gone = is_held(caller.clone(), None).await;
            assert_eq!(gone, if caller == Some(Local) { Err(()) } else { Ok(false) }, "{caller:?}");
        }
    }
}
