//! The person's MCP servers that run once in NB Code instead of once for each agent. An agent gets the address of one under
//! its usual name. The program starts with the first call that needs it and ends when nobody does for a while: which tools it
//! has is known from the last time it ran.
//!
//! Only servers that somebody looked into are here, see `scope_of`. All others start with each agent, as ever. So does every
//! server of an agent in a sandbox or with a stranger's files: a program out here would do for it what it can't do itself.

use crate::mcp_client::StdioServer;
use crate::{own_tools, tools_ticket};
use anyhow::{Context, Result};
use nb_core::{access_key, outside, started};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// Where agents reach them, followed by the server's id.
pub const PATH: &str = "/api/mcp/shared/";
/// The variable that holds the ticket of an agent's chat, for an agent that is told by its settings to show it. Not the one of
/// `tools_ticket`, which says that an agent is in the sandbox.
pub const TICKET: &str = "NB_CODE_CHAT_TICKET";
/// What a ticket says beside whose it is: the servers this agent may use, its folder, and the folder of its project.
const SERVERS: &str = "NB_CODE_SERVERS";
const FOLDER: &str = "NB_CODE_SERVERS_FOLDER";
const PROJECT: &str = "NB_CODE_SERVERS_PROJECT";

/// A program that nobody used for this long ends.
const IDLE: Duration = Duration::from_secs(10 * 60);
/// One that says nothing at all for this long, not even that it is there, while somebody waits for it, hangs.
const SILENCE: Duration = Duration::from_secs(10 * 60);
/// So many calls one program works on at once. More go to another one, so that a crash never ends the work of everybody.
const MOST_CALLS: usize = 32;
/// How old the list of a server's tools may be before somebody looks again.
const FRESH: u64 = 24 * 60 * 60;

/// What a server lists, and where the entries are in its answer.
const LISTS: [(&str, &str, &str); 4] = [
    ("tools", "tools/list", "tools"),
    ("prompts", "prompts/list", "prompts"),
    ("resources", "resources/list", "resources"),
    ("resources", "resources/templates/list", "resourceTemplates"),
];
/// What needs the program itself.
const PASSED_ON: [&str; 4] = ["tools/call", "prompts/get", "resources/read", "completion/complete"];

/// For whom one program can work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scope {
    /// It keeps nothing and doesn't look where it is.
    Everyone,
    /// It answers about the folder it was started in.
    Folder,
    /// It keeps something for whoever is connected.
    Chat,
}

/// For whom a server can work, for those that were looked into: what they keep between two calls, and what they take from the
/// folder and from the program that started them.
fn scope_of(command: &str, args: &[String]) -> Option<Scope> {
    let program = Path::new(command).file_stem()?.to_str()?;
    let is_fetch = |word: &str| word.split(['@', '=']).next() == Some("mcp-server-fetch");
    match (program, args.first().map_or("", String::as_str)) {
        // Finds its index from the folder. It keeps only counts for its own statistics.
        ("repowise", "mcp") => Some(Scope::Folder),
        // Shows in the drawing what an agent works on, until that agent says that it is done.
        ("paper", "mcp") => Some(Scope::Chat),
        ("mcp-server-fetch", _) => Some(Scope::Everyone),
        ("uvx", package) if is_fetch(package) => Some(Scope::Everyone),
        _ => None,
    }
}

/// What a server is started with. It can hold keys, which stay here.
#[derive(Clone, Serialize)]
pub(crate) struct Launch {
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
}

/// What one agent shares with others, and how it says who it is.
pub(crate) struct Sharing {
    address: String,
    /// What `cli_bridges::caller` says about it.
    caller: Vec<(&'static str, String)>,
    folder: String,
    project: String,
    /// Which of the person's accounts it works with. Each has programs of its own.
    account: String,
    servers: Vec<String>,
}

impl Sharing {
    /// `None` for an agent that starts all its servers itself, NB Code's own too.
    pub(crate) fn of(ctx: Option<&crate::ToolContext>, folder: &str, account: &str, caller: Vec<(&'static str, String)>) -> Option<Self> {
        let ctx = ctx.filter(|ctx| !is_kept_apart(ctx, folder))?;
        let has_name = caller.iter().any(|(name, _)| [started::THREAD, started::LANE].contains(name));
        if !has_name || !nb_core::load_user_settings().harness.share_programs {
            return None;
        }
        let project = ctx.store.get_project(&ctx.project_id).ok().flatten().map_or_else(|| folder.into(), |project| project.workspace_root);
        let (_, address) = own_tools::served_by()?;
        let (address, folder, account) = (address.trim_end_matches('/').into(), folder.into(), account.into());
        Some(Self { address, caller, folder, project, account, servers: Vec::new() })
    }

    #[cfg(test)]
    pub(crate) fn for_test(chat: &str) -> Self {
        let caller = vec![(started::THREAD, chat.into())];
        let (address, account) = ("http://127.0.0.1:1".into(), "claude".into());
        Self { address, caller, folder: "/f".into(), project: "/p".into(), account, servers: Vec::new() }
    }

    /// The folder of the project, also for an agent that works in a separate copy.
    pub(crate) fn project(&self) -> &str {
        &self.project
    }

    /// Where NB Code's own tools are.
    pub(crate) fn own_tools(&self) -> String {
        format!("{}/api/mcp", self.address)
    }

    /// Takes over a server that can run once, and returns where the agent finds it.
    pub(crate) fn offer(&mut self, launch: Launch) -> Option<String> {
        scope_of(&launch.command, &launch.args)?;
        let id = SHARED.offer(launch, &self.account)?;
        let address = format!("{}{PATH}{id}", self.address);
        if !self.servers.contains(&id) {
            self.servers.push(id);
        }
        Some(address)
    }

    /// A server at this address, as the agent protocol describes it.
    pub(crate) fn acp_server(&self, name: &str, url: &str) -> Value {
        json!({ "type": "http", "name": name, "url": url, "headers": [{ "name": access_key::HEADER, "value": self.ticket() }] })
    }

    /// Good for what was offered until now, and for NB Code's own tools.
    pub(crate) fn ticket(&self) -> String {
        let more = [(SERVERS, self.servers.join(",")), (FOLDER, self.folder.clone()), (PROJECT, self.project.clone())];
        tools_ticket::write(&[&self.caller[..], &more].concat())
    }
}

/// Whether this agent is to reach nothing that runs beside it.
fn is_kept_apart(ctx: &crate::ToolContext, folder: &str) -> bool {
    ctx.away.is_some() || ctx.is_confined() || ctx.is_from_outside() || is_strangers(Path::new(folder))
}

/// Whether NB Code runs no server of the person for whoever works in this folder.
pub fn is_strangers(folder: &Path) -> bool {
    outside::is_strangers(folder) || outside::is_apart(folder)
}

/// Who asks a shared server, by the ticket.
pub struct Asker {
    pub thread: Option<String>,
    pub lane: Option<String>,
    pub folder: String,
    project: String,
    servers: Vec<String>,
}

impl Asker {
    /// `None` when the ticket isn't for a shared server.
    pub fn of(held: &HashMap<String, String>) -> Option<Self> {
        let said = |name: &str| held.get(name).cloned();
        let servers = said(SERVERS)?.split(',').filter(|id| !id.is_empty()).map(String::from).collect();
        let (thread, lane) = (said(started::THREAD), said(started::LANE));
        Some(Self { thread, lane, folder: said(FOLDER)?, project: said(PROJECT)?, servers })
    }
}

/// The word an agent shows with every request after the first. It says which program it is, as that decides what some servers
/// offer.
pub fn session(hello: &Value) -> String {
    let client = hello["params"]["clientInfo"]["name"].as_str().unwrap_or_default();
    let client: String = client.chars().take(60).collect();
    format!("{}.{}", nb_core::new_id("s"), hex::encode(client))
}

fn client_in(session: Option<&str>) -> String {
    let name = session.and_then(|session| hex::decode(session.split_once('.')?.1).ok());
    name.and_then(|name| String::from_utf8(name).ok()).filter(|name| !name.is_empty()).unwrap_or_else(|| "NB Code".into())
}

/// Answers one message for a shared server. `None` when there is nothing to answer.
pub async fn answer(asker: &Asker, id: &str, session: Option<&str>, message: Value) -> Option<Value> {
    SHARED.answer(asker, id, &client_in(session), message).await
}

/// Ends the programs nobody uses, when memory is short. Says how many.
pub(crate) fn end_idle(aggressive: bool) -> usize {
    SHARED.end_idle(Duration::from_secs(if aggressive { 15 } else { 120 }))
}

static SHARED: LazyLock<Arc<Shared>> = LazyLock::new(|| {
    // Some take hundreds of megabytes.
    let rooms = nb_core::all_memory().map_or(8, |bytes| (bytes >> 31).clamp(4, 16) as usize);
    Shared::new(nb_core::nb_home_dir().join("runtime/shared-servers"), rooms, IDLE, SILENCE)
});

/// One program: which server, for whom, and for which kind of agent. `nth` counts those that do the same.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Key {
    server: String,
    place: String,
    client: String,
    nth: usize,
}

struct Running {
    server: Arc<StdioServer>,
    about: Value,
    calls: Arc<Semaphore>,
    _room: OwnedSemaphorePermit,
}

/// A program with room for one more call, which ends with this.
struct Taken {
    server: Arc<StdioServer>,
    about: Value,
    _call: OwnedSemaphorePermit,
}

/// What a server said about itself when it ran.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
struct Known {
    about: Value,
    lists: BTreeMap<String, Value>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Copy {
    known: Known,
    checked_at: u64,
    /// When the program was changed last, as an update does.
    program: u64,
}

struct Shared {
    offered: Mutex<HashMap<String, Arc<Launch>>>,
    running: Mutex<HashMap<Key, Running>>,
    /// Those who need the same program wait for one start of it, and for one look at what it has.
    turns: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    copies: Mutex<HashMap<String, Arc<Copy>>>,
    folder: PathBuf,
    rooms: Arc<Semaphore>,
    idle: Duration,
    silence: Duration,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs())
}

/// The same with every start of NB Code, as names of files are made of it. Nobody can tell from it what it was made of.
fn name_of(what: &Value) -> Result<String> {
    Ok(access_key::derived(&access_key::read_or_make()?, &format!("shared server {what}")))
}

fn changed_at(command: &str) -> u64 {
    let file = nb_core::find_cli(command).and_then(|path| std::fs::metadata(path).ok()?.modified().ok());
    file.and_then(|at| at.duration_since(UNIX_EPOCH).ok()).map_or(0, |since| since.as_secs())
}

fn error(id: &Value, code: i64, why: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": why } })
}

/// What is told of a server: nothing that it can only say to one agent alone, on its own.
fn told(about: &Value) -> Value {
    let mut about = about.clone();
    if let Some(can) = about["capabilities"].as_object_mut() {
        can.retain(|name, _| ["tools", "prompts", "resources", "completions"].contains(&name.as_str()));
        for ability in can.values_mut().filter_map(Value::as_object_mut) {
            ability.retain(|name, _| !["listChanged", "subscribe"].contains(&name.as_str()));
        }
    }
    about
}

impl Shared {
    fn new(folder: PathBuf, rooms: usize, idle: Duration, silence: Duration) -> Arc<Self> {
        let (offered, running, turns, copies) = Default::default();
        Arc::new(Self { offered, running, turns, copies, folder, rooms: Arc::new(Semaphore::new(rooms)), idle, silence })
    }

    fn offer(&self, launch: Launch, account: &str) -> Option<String> {
        let id = name_of(&json!([account, launch])).inspect_err(|error| tracing::warn!("no server is shared: {error:#}")).ok()?;
        locked(&self.offered).entry(id.clone()).or_insert_with(|| Arc::new(launch));
        Some(id)
    }

    async fn answer(self: &Arc<Self>, asker: &Asker, server: &str, client: &str, mut message: Value) -> Option<Value> {
        let id = message["id"].take();
        let method = message["method"].as_str().unwrap_or_default().to_string();
        if id.is_null() || method.is_empty() {
            return None;
        }
        let launch = locked(&self.offered).get(server).cloned().filter(|_| asker.servers.iter().any(|own| own == server));
        let Some((launch, scope)) = launch.and_then(|launch| Some((launch.clone(), scope_of(&launch.command, &launch.args)?))) else {
            return Some(error(&id, -32600, "this server isn't there for this chat"));
        };
        let place = match scope {
            Scope::Everyone => String::new(),
            Scope::Folder => asker.folder.clone(),
            Scope::Chat => format!("{} {}", asker.lane.as_deref().or(asker.thread.as_deref()).unwrap_or_default(), asker.folder),
        };
        let place = Place {
            key: Key { server: server.into(), place, client: client.into(), nth: 0 },
            // What a chat left in its program is in no other.
            most_calls: if scope == Scope::Chat { Semaphore::MAX_PERMITS } else { MOST_CALLS },
            launch,
            start_in: if scope == Scope::Everyone { nb_core::nb_home_dir() } else { asker.folder.clone().into() },
            project: if scope == Scope::Everyone { nb_core::nb_home_dir() } else { asker.project.clone().into() },
        };
        let done = match method.as_str() {
            "ping" => Ok(json!({})),
            "initialize" => self.known(&place).await.map(|known| told(&known.about)),
            list if LISTS.iter().any(|(_, method, _)| *method == list) => {
                let empty = LISTS.iter().find(|(_, method, _)| *method == list).map(|(_, _, entries)| json!({ *entries: [] }));
                self.known(&place).await.map(|known| known.lists.get(list).cloned().or(empty).unwrap_or_default())
            }
            method if PASSED_ON.contains(&method) => {
                let mut params = message["params"].take();
                // Two chats can use the same word for it, and nobody could tell whose progress it is.
                if let Some(meta) = params["_meta"].as_object_mut() {
                    meta.remove("progressToken");
                }
                match self.start(&place).await {
                    Ok(program) => match program.server.relay(method, params).await {
                        Ok(mut reply) => {
                            reply["id"] = id;
                            reply["jsonrpc"] = json!("2.0");
                            return Some(reply);
                        }
                        // The tool may have run, so nobody runs it a second time.
                        Err(error) => Err(error.context("it didn't finish this. The next call starts it again")),
                    },
                    Err(error) => Err(error),
                }
            }
            _ => return Some(error(&id, -32601, "Method not found")),
        };
        Some(match done {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err(why) => error(&id, -32000, &format!("{why:#}")),
        })
    }

    fn turn(&self, name: &str) -> Arc<tokio::sync::Mutex<()>> {
        locked(&self.turns).entry(name.into()).or_default().clone()
    }

    fn take(&self, key: &Key) -> Option<Taken> {
        let mut running = locked(&self.running);
        running.retain(|_, program| program.server.is_running());
        let program = running.get(key)?;
        let call = program.calls.clone().try_acquire_owned().ok()?;
        Some(Taken { server: program.server.clone(), about: program.about.clone(), _call: call })
    }

    /// A program that can take this call: one that runs, or a new one.
    async fn start(self: &Arc<Self>, place: &Place) -> Result<Taken> {
        let turn = self.turn(&format!("{:?}", place.key));
        let _one_start = turn.lock().await;
        let mut key = place.key.clone();
        loop {
            if let Some(taken) = self.take(&key) {
                return Ok(taken);
            }
            if !locked(&self.running).contains_key(&key) {
                break;
            }
            key.nth += 1;
        }
        let room = self.room().await?;
        let Launch { command, args, env } = &*place.launch;
        let client = json!({ "name": key.client, "version": env!("CARGO_PKG_VERSION") });
        // Agents use it, so nothing that it runs is taken for the person.
        let env = env.clone().into_iter().chain([(started::AGENT.into(), "1".into())]).collect();
        let folder = place.start_in.to_string_lossy();
        let (server, about) = StdioServer::start_for(Some(&client), Some(self.silence), command, args, &folder, env, None).await?;
        let calls = Arc::new(Semaphore::new(place.most_calls));
        let taken = Taken { server: Arc::new(server), about, _call: calls.clone().try_acquire_owned()? };
        let program = Running { server: taken.server.clone(), about: taken.about.clone(), calls, _room: room };
        locked(&self.running).insert(key.clone(), program);
        self.end_when_idle(key);
        Ok(taken)
    }

    /// Waits until one more program may run. One that nobody needs right now makes room.
    async fn room(&self) -> Result<OwnedSemaphorePermit> {
        loop {
            if let Ok(room) = self.rooms.clone().try_acquire_owned() {
                return Ok(room);
            }
            let idlest = {
                let mut running = locked(&self.running);
                let idlest = running.iter().filter(|(_, program)| !program.server.idle().is_zero());
                let key = idlest.max_by_key(|(_, program)| program.server.idle()).map(|(key, _)| key.clone());
                key.and_then(|key| running.remove(&key))
            };
            if idlest.is_none()
                && let Ok(room) = tokio::time::timeout(Duration::from_secs(1), self.rooms.clone().acquire_owned()).await
            {
                return Ok(room?);
            }
        }
    }

    fn end_when_idle(self: &Arc<Self>, key: Key) {
        let (shared, idle) = (Arc::downgrade(self), self.idle);
        tokio::spawn(async move {
            let mut left = idle;
            loop {
                tokio::time::sleep(left.max(Duration::from_millis(50))).await;
                let Some(shared) = shared.upgrade() else { return };
                let mut running = locked(&shared.running);
                let Some(program) = running.get(&key).filter(|program| program.server.is_running()) else { return };
                left = idle.saturating_sub(program.server.idle());
                if left.is_zero() {
                    running.remove(&key);
                    return;
                }
            }
        });
    }

    fn end_idle(&self, after: Duration) -> usize {
        let mut running = locked(&self.running);
        let before = running.len();
        running.retain(|_, program| program.server.is_running() && program.server.idle() < after);
        before - running.len()
    }

    fn file(&self, name: &str) -> PathBuf {
        self.folder.join(format!("{name}.json"))
    }

    fn copy(&self, name: &str) -> Option<Arc<Copy>> {
        if let Some(copy) = locked(&self.copies).get(name) {
            return Some(copy.clone());
        }
        let copy: Copy = std::fs::read(self.file(name)).ok().and_then(|text| serde_json::from_slice(&text).ok())?;
        Some(locked(&self.copies).entry(name.into()).or_insert_with(|| Arc::new(copy)).clone())
    }

    fn keep(&self, name: &str, copy: Copy) {
        let kept = serde_json::to_value(&copy).map_err(Into::into).and_then(|copy| own_tools::keep(&self.file(name), &copy));
        kept.unwrap_or_else(|error| tracing::warn!("what a shared server offers can't be kept: {error:#}"));
        locked(&self.copies).insert(name.into(), Arc::new(copy));
    }

    /// What a server offers, from the last time it ran. When that is long ago, it is looked at again meanwhile.
    async fn known(self: &Arc<Self>, place: &Place) -> Result<Known> {
        let (own, project) = (place.copy_name(&place.start_in)?, place.copy_name(&place.project)?);
        let find = || self.copy(&own).or_else(|| self.copy(&project));
        let look = |only_new: bool| {
            let (shared, place, own, project) = (self.clone(), place.clone(), own.clone(), project.clone());
            // Goes on when this agent doesn't wait for it, so that the next one has it.
            tokio::spawn(async move {
                let turn = shared.turn(&project);
                let _one_look = turn.lock().await;
                let copy = shared.copy(&own).or_else(|| shared.copy(&project));
                if copy.is_some_and(|copy| only_new || !place.is_old(&copy)) {
                    return Ok(());
                }
                let program = shared.start(&place).await?;
                shared.look(&place, program).await
            })
        };
        if let Some(copy) = find() {
            if place.is_old(&copy) {
                look(false);
            }
            return Ok(copy.known.clone());
        }
        look(true).await??;
        Ok(find().context("the server didn't say what it offers")?.known.clone())
    }

    /// Asks a running server what it offers, and keeps the answer.
    async fn look(&self, place: &Place, Taken { server, about, _call }: Taken) -> Result<()> {
        let mut lists = BTreeMap::new();
        for (ability, method, entries) in LISTS {
            if about["capabilities"][ability].is_null() {
                continue;
            }
            match every_page(&server, method, entries).await {
                Ok(list) => _ = lists.insert(method.to_string(), list),
                Err(error) if ability == "tools" => return Err(error),
                Err(_) => {}
            }
        }
        let copy = Copy { known: Known { about, lists }, checked_at: now(), program: changed_at(&place.launch.command) };
        let (own, project) = (place.copy_name(&place.start_in)?, place.copy_name(&place.project)?);
        // A copy of the project offers the same nearly always, and then needs no list of its own.
        if self.copy(&project).is_none_or(|before| own == project || before.known == copy.known) {
            if own != project {
                locked(&self.copies).remove(&own);
                let _ = std::fs::remove_file(self.file(&own));
            }
            self.keep(&project, copy);
        } else {
            self.keep(&own, copy);
        }
        Ok(())
    }
}

/// Where a program runs, and what it runs.
#[derive(Clone)]
struct Place {
    key: Key,
    most_calls: usize,
    launch: Arc<Launch>,
    start_in: PathBuf,
    project: PathBuf,
}

impl Place {
    fn copy_name(&self, folder: &Path) -> Result<String> {
        let Launch { command, args, env } = &*self.launch;
        name_of(&json!([command, args, env.keys().collect::<Vec<_>>(), self.key.client, folder]))
    }

    fn is_old(&self, copy: &Copy) -> bool {
        now().saturating_sub(copy.checked_at) >= FRESH || copy.program != changed_at(&self.launch.command)
    }
}

async fn every_page(server: &StdioServer, method: &str, entries: &str) -> Result<Value> {
    let (mut all, mut params) = (Vec::new(), Map::new());
    loop {
        let mut page = server.request(method, json!(params), Duration::from_secs(30)).await?;
        if let Value::Array(more) = page[entries].take() {
            all.extend(more);
        }
        let next = page["nextCursor"].as_str().filter(|next| !next.is_empty() && params.get("cursor") != Some(&json!(next)));
        let Some(next) = next else { return Ok(json!({ entries: all })) };
        params.insert("cursor".into(), json!(next));
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::stand_in::stand_in;
    use nb_core::files::Temporary;

    /// Answers with the word it is given, later calls often before earlier ones. Notes each start.
    const SERVER: &str = r#"
echo "$PWD" >> "$NOTES"
while read -r line; do
  id=$(sed -n 's/^{"id":\([^,]*\),.*/\1/p' <<<"$line")
  word=$(sed -n 's/.*"word":"\([^"]*\)".*/\1/p' <<<"$line")
  case "$line" in
    *'"initialize"'*)
      client=$(sed -n 's/.*"clientInfo":{"name":"\([^"]*\)".*/\1/p' <<<"$line")
      echo '{"id":'$id',"result":{"instructions":"Hello '$client'","capabilities":{"tools":{"listChanged":true},"logging":{}}}}';;
    *'"tools/list"'*'"cursor"'*) echo '{"id":'$id',"result":{"tools":[{"name":"two","annotations":{"readOnlyHint":true}}]}}';;
    *'"tools/list"'*) echo '{"id":'$id',"result":{"tools":[{"name":"one"}],"nextCursor":"p2"}}';;
    *'"crash"'*) sleep 0.2; echo "lost $KEY" >&2; exit 1;;
    *'"hang"'*) sleep 30;;
    *'"never"'*) ;;
    *progressToken*) echo '{"id":'$id',"result":"a word of the agent came through"}';;
    *'"tools/call"'*) (sleep 0.$((RANDOM % 3)); echo '{"id":'$id',"result":"'$word'"}') & ;;
  esac
done"#;

    struct Fake {
        folder: Temporary,
        shared: Arc<Shared>,
    }

    impl Fake {
        fn new(rooms: usize, idle: u64, silence: u64) -> Self {
            let folder = Temporary::at(std::env::temp_dir().canonicalize().unwrap().join(nb_core::new_id("nb-shared")));
            for name in ["a", "b", "project"] {
                std::fs::create_dir_all(folder.join(name)).unwrap();
            }
            for name in ["repowise", "paper"] {
                stand_in(&folder.join(name), SERVER);
            }
            Self { shared: Self::shared(&folder, rooms, idle, silence), folder }
        }

        fn shared(folder: &Path, rooms: usize, idle: u64, silence: u64) -> Arc<Shared> {
            Shared::new(folder.join("copies"), rooms, Duration::from_millis(idle), Duration::from_millis(silence))
        }

        fn offer(&self, program: &str) -> String {
            self.offer_to(program, "claude")
        }

        fn offer_to(&self, program: &str, account: &str) -> String {
            let notes = self.folder.join("notes").display().to_string();
            let env = BTreeMap::from([("NOTES".into(), notes), ("KEY".into(), "sk-very-secret".into())]);
            let command = self.folder.join(program).display().to_string();
            self.shared.offer(Launch { command, args: vec!["mcp".into()], env }, account).unwrap()
        }

        fn asker(&self, chat: &str, folder: &str, server: &str) -> Asker {
            let at = |name: &str| self.folder.join(name).display().to_string();
            Asker { thread: Some(chat.into()), lane: None, folder: at(folder), project: at("project"), servers: vec![server.into()] }
        }

        async fn ask(&self, asker: &Asker, method: &str, params: Value) -> Value {
            let message = json!({ "jsonrpc": "2.0", "id": "same", "method": method, "params": params });
            self.shared.answer(asker, &asker.servers[0], "claude-code", message).await.unwrap()
        }

        async fn call(&self, asker: &Asker, tool: &str, word: &str) -> Value {
            self.ask(asker, "tools/call", json!({ "name": tool, "arguments": { "word": word }, "_meta": { "progressToken": 1 } })).await
        }

        fn starts(&self) -> Vec<String> {
            let notes = std::fs::read_to_string(self.folder.join("notes")).unwrap_or_default();
            notes.lines().map(|line| line.rsplit('/').next().unwrap().to_string()).collect()
        }
    }

    #[test]
    fn a_server_that_nobody_looked_into_stays_separate() {
        let scope = |line: &str| {
            let words: Vec<String> = line.split(' ').map(String::from).collect();
            scope_of(&words[0], &words[1..])
        };
        assert_eq!(scope("/opt/bin/repowise mcp --transport stdio"), Some(Scope::Folder));
        assert_eq!(scope("/x/paper mcp"), Some(Scope::Chat));
        assert_eq!(scope("uvx mcp-server-fetch@2026.12.18"), Some(Scope::Everyone));
        for unknown in ["npx -y @playwright/mcp@0.0.88", "repowise serve", "uvx mcp-server-fetch-other", "node server.js", "mail"] {
            assert_eq!(scope(unknown), None, "{unknown}");
        }
    }

    #[test]
    fn whoever_is_held_in_or_works_with_a_strangers_files_shares_nothing() {
        let free = || crate::permission::tests::turn(nb_core::AutonomyPolicy::FullBypass, None).0;
        assert!(is_kept_apart(&crate::cli_bridges::tests::asked_from_outside(free()), "/elsewhere"), "somebody outside asked");
        let ctx = free();
        let folder = Temporary::at(std::env::temp_dir().canonicalize().unwrap().join(nb_core::new_id("nb-shares")));
        std::fs::create_dir_all(&*folder).unwrap();
        let folder = folder.display().to_string();
        assert!(!is_kept_apart(&ctx, &folder));
        for sandbox_mode in [nb_core::SandboxMode::WorkspaceWrite, nb_core::SandboxMode::WorkspaceWriteOffline] {
            assert!(is_kept_apart(&crate::ToolContext { sandbox_mode, ..ctx.clone() }, &folder), "{sandbox_mode:?}");
        }
        // The project isn't in this database, but the mark holds all the same.
        let _ = ctx.store.mark_outside_copy_of(&ctx.project_id, &folder, "pull request #41 by rita");
        assert!(is_kept_apart(&ctx, &folder), "a stranger's files");
    }

    #[tokio::test]
    async fn fifty_calls_at_once_each_get_their_own_answer_from_two_programs() {
        let fake = Fake::new(4, 60_000, 60_000);
        let id = fake.offer("repowise");
        let calls = (0..50).map(|n| {
            let (fake, asker) = (&fake, fake.asker(&format!("thr_{n}"), "a", &id));
            async move { (n, fake.call(&asker, "one", &format!("word {n}")).await) }
        });
        for (n, reply) in futures::future::join_all(calls).await {
            assert_eq!(reply, json!({ "jsonrpc": "2.0", "id": "same", "result": format!("word {n}") }));
        }
        assert_eq!(fake.starts(), ["a", "a"]);
        // A chat's own program has what the chat left there, so it stays the only one.
        let asker = fake.asker("thr_1", "b", &fake.offer("paper"));
        let calls = (0..50).map(|_| fake.call(&asker, "one", "x"));
        assert!(futures::future::join_all(calls).await.iter().all(|reply| reply["result"] == "x"));
        assert_eq!(fake.starts()[2..], ["b"]);
    }

    #[tokio::test]
    async fn a_folder_and_a_chat_have_a_program_of_their_own_where_that_matters() {
        let fake = Fake::new(8, 60_000, 60_000);
        let (index, drawing) = (fake.offer("repowise"), fake.offer("paper"));
        for (chat, folder) in [("thr_1", "a"), ("thr_2", "a"), ("thr_1", "b")] {
            fake.call(&fake.asker(chat, folder, &index), "one", "x").await;
        }
        assert_eq!(fake.starts(), ["a", "b"], "one for each folder");
        fake.call(&fake.asker("thr_3", "a", &fake.offer_to("repowise", "claude-2")), "one", "x").await;
        assert_eq!(fake.starts()[2..], ["a"], "one for each account");
        for chat in ["thr_1", "thr_2", "thr_1"] {
            fake.call(&fake.asker(chat, "project", &drawing), "one", "x").await;
        }
        assert_eq!(fake.starts()[3..], ["project", "project"], "one for each chat");
    }

    #[tokio::test]
    async fn what_a_server_offers_is_known_without_starting_it() {
        let fake = Fake::new(4, 100, 60_000);
        let id = fake.offer("repowise");
        let asker = fake.asker("thr_1", "a", &id);
        let both = async || (fake.ask(&asker, "initialize", json!({})).await, fake.ask(&asker, "tools/list", json!({})).await);
        let first = both().await;
        assert_eq!(first.0["result"], json!({ "instructions": "Hello claude-code", "capabilities": { "tools": {} } }));
        assert_eq!(first.1["result"]["tools"], json!([{ "name": "one" }, { "name": "two", "annotations": { "readOnlyHint": true } }]));
        assert_eq!(fake.ask(&asker, "prompts/list", json!({})).await["result"], json!({ "prompts": [] }));
        // It ends when nobody needs it, and NB Code starts anew.
        while !locked(&fake.shared.running).is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let fake = Fake { shared: Fake::shared(&fake.folder, 4, 60_000, 60_000), folder: fake.folder };
        fake.offer("repowise");
        // Another copy of the same project.
        let elsewhere = fake.asker("thr_2", "b", &id);
        assert_eq!(fake.ask(&elsewhere, "initialize", json!({})).await, first.0);
        assert_eq!(fake.ask(&elsewhere, "tools/list", json!({})).await, first.1);
        assert_eq!(fake.starts(), ["a"], "it ran once in all");
        assert_eq!(fake.call(&elsewhere, "one", "x").await["result"], "x");
        assert_eq!(fake.starts(), ["a", "b"], "the first call starts it");
        // Another agent program can be offered other tools.
        let hello = json!({ "id": 1, "method": "initialize" });
        let other = fake.shared.answer(&elsewhere, &id, "codex", hello).await.unwrap();
        assert_eq!(other["result"]["instructions"], "Hello codex");
    }

    #[tokio::test]
    async fn an_old_list_is_looked_at_again_while_the_agent_goes_on() {
        let fake = Fake::new(4, 60_000, 60_000);
        let id = fake.offer("repowise");
        let asker = fake.asker("thr_1", "project", &id);
        fake.ask(&asker, "tools/list", json!({})).await;
        let name = locked(&fake.shared.copies).keys().next().unwrap().clone();
        let mut old = Copy::clone(&fake.shared.copy(&name).unwrap());
        (old.checked_at, old.known.lists) = (0, BTreeMap::from([("tools/list".into(), json!({ "tools": [] }))]));
        fake.shared.keep(&name, old);
        assert_eq!(fake.ask(&asker, "tools/list", json!({})).await["result"], json!({ "tools": [] }), "nobody waits");
        while fake.shared.copy(&name).unwrap().checked_at == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(fake.ask(&asker, "tools/list", json!({})).await["result"]["tools"].as_array().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn a_program_that_ends_or_hangs_in_the_middle_fails_its_calls_and_starts_again() {
        // One that crashes must not count as hung before it gets there, however busy the computer is.
        for (tool, says, silence) in [("crash", "the server stopped: lost …", 60_000), ("hang", "the server hung", 4_000)] {
            let fake = Fake::new(4, 60_000, silence);
            let id = fake.offer("repowise");
            let calls = (0..50).map(|n| {
                let (fake, asker) = (&fake, fake.asker(&format!("thr_{n}"), "a", &id));
                let tool = if n == 25 {
                    tool
                } else if n < MOST_CALLS {
                    "never"
                } else {
                    "one"
                };
                async move { fake.call(&asker, tool, "x").await }
            });
            let replies = tokio::time::timeout(Duration::from_secs(60), futures::future::join_all(calls)).await.unwrap();
            assert!(replies[MOST_CALLS..].iter().all(|reply| reply["result"] == "x"), "those of the other program go on");
            for reply in &replies[..MOST_CALLS] {
                let said = reply["error"]["message"].as_str().unwrap();
                assert!(reply["id"] == "same" && said.contains(says) && !said.contains("secret"), "{reply}");
            }
            assert_eq!(fake.call(&fake.asker("thr_1", "a", &id), "one", "again").await["result"], "again");
            assert_eq!(fake.starts(), ["a", "a", "a"]);
        }
    }

    #[tokio::test]
    async fn a_tool_that_takes_long_is_not_taken_for_a_server_that_hangs() {
        // Says that it is there while its tool works.
        let script = r#"while read -r line; do id=$(sed -n 's/^{"id":\([^,]*\),.*/\1/p' <<<"$line")
            case "$line" in *'"slow"'*) (sleep 6; echo '{"id":'$id',"result":"slow"}') & ;; *) echo '{"id":'$id',"result":{}}';; esac; done"#;
        let fake = Fake::new(4, 60_000, 4_000);
        stand_in(&fake.folder.join("repowise"), script);
        let id = fake.offer("repowise");
        assert_eq!(fake.call(&fake.asker("thr_1", "a", &id), "slow", "x").await["result"], "slow");
    }

    #[tokio::test]
    async fn programs_wait_for_room_and_one_that_works_is_never_ended_for_it() {
        let fake = Fake::new(1, 60_000, 60_000);
        let id = fake.offer("repowise");
        let calls = ["a", "b", "project", "a"].map(|folder| {
            let (fake, asker) = (&fake, fake.asker("thr_1", folder, &id));
            async move { fake.call(&asker, "one", folder).await["result"] == folder }
        });
        assert_eq!(futures::future::join_all(calls).await, [true; 4]);
        assert_eq!(locked(&fake.shared.running).len(), 1);
    }

    #[tokio::test]
    async fn a_chat_reaches_only_what_its_ticket_names() {
        let fake = Fake::new(4, 60_000, 60_000);
        let (index, drawing) = (fake.offer("repowise"), fake.offer("paper"));
        let asker = fake.asker("thr_1", "a", &index);
        let message = json!({ "id": 1, "method": "tools/call", "params": { "name": "one" } });
        for server in [&drawing, "made-up"] {
            let reply = fake.shared.answer(&asker, server, "claude-code", message.clone()).await.unwrap();
            assert!(reply["error"]["message"].as_str().unwrap().contains("isn't there for this chat"), "{reply}");
        }
        assert!(fake.starts().is_empty());
        let mut sharing = Sharing::for_test("thr_1");
        let launch = |command: &str| Launch { command: command.into(), args: vec!["mcp".into()], env: BTreeMap::new() };
        assert!(sharing.offer(launch("somebody-elses")).is_none());
        let url = sharing.offer(launch("repowise")).unwrap();
        let asker = Asker::of(&tools_ticket::read(&sharing.ticket()).unwrap()).unwrap();
        assert_eq!((asker.thread.as_deref(), &*asker.folder, &*asker.project), (Some("thr_1"), "/f", "/p"));
        assert_eq!(asker.servers, [url.rsplit('/').next().unwrap()]);
        assert!(Asker::of(&HashMap::from([(started::THREAD.to_string(), "thr_1".to_string())])).is_none());
    }
}
