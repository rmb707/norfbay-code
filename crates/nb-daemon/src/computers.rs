//! The person's other computers that agents may open chats on by themselves, and how busy each one is.
//!
//! The person names them in `NB_AGENT_COMPUTERS`, with how many agents may work there at once: `studio=6 laptop=2`.
//! Everywhere else over SSH only a person puts a chat.

use crate::environments::{Environment, ssh::Way};
use crate::orchestrator::AppState;
use anyhow::{Result, bail};
use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use futures::FutureExt;
use futures::future::{BoxFuture, Shared};
use nb_core::{AgentCli, ProviderDriverKind, Thread};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};
use tokio::process::Command;

/// The agents that are a program of their own, which another computer has or not.
const AGENTS: [ProviderDriverKind; 6] = [
    ProviderDriverKind::ClaudeCli,
    ProviderDriverKind::CodexCli,
    ProviderDriverKind::AntigravityAcp,
    ProviderDriverKind::CursorCli,
    ProviderDriverKind::GrokAcp,
    ProviderDriverKind::MuseCli,
];
static PROBE: LazyLock<String> = LazyLock::new(|| {
    let commands: Vec<_> = AGENTS.iter().filter_map(ProviderDriverKind::cli).map(|it| it.command).collect();
    format!("AGENTS = {}\n{}", json!(commands), include_str!("computers.py"))
});
/// Many agents ask at the same time, and each look takes a second of work on every computer.
const FRESH: Duration = Duration::from_secs(20);
/// Instead of a name: the one with the most room.
pub const ANY: &str = "auto";
/// A new agent soon keeps about this many cores busy, which nothing shows yet.
const CORES_OF_AN_AGENT: f64 = 1.5;
/// Nothing is known yet right after NB Code started.
const FIRST_LOOK: Duration = Duration::from_secs(3);
/// A chat that is being placed waits this long for a newer answer.
const BEFORE_A_CHAT: Duration = Duration::from_secs(6);
const FULL_PERCENT: f64 = 85.0;
const LEAST_MEMORY_GB: f64 = 4.0;

#[derive(Debug, Clone, PartialEq)]
struct Computer {
    name: String,
    most: usize,
}

static NAMED: LazyLock<Vec<Computer>> = LazyLock::new(|| {
    if cfg!(test) {
        return read("studio=2 silent=2");
    }
    read(&std::env::var("NB_AGENT_COMPUTERS").unwrap_or_default())
});

fn read(named: &str) -> Vec<Computer> {
    let one = |word: &str| {
        let (name, most) = word.split_once('=')?;
        let way = Way { host: name.into(), ..Way::default() };
        let computer = Computer { name: name.into(), most: most.parse().ok()? };
        way.check().is_ok().then_some(computer)
    };
    let words = named.split_whitespace();
    words
        .filter_map(|word| {
            one(word).or_else(|| {
                tracing::warn!("NB_AGENT_COMPUTERS: `{word}` is not `name=number`");
                None
            })
        })
        .collect()
}

/// Whether the person lets agents work there. With another port or folder it is a different place.
pub fn is_for_agents(way: &Way) -> bool {
    named(&NAMED, way)
}

fn named(all: &[Computer], way: &Way) -> bool {
    way.port.is_none() && way.folder.is_none() && (way.host == ANY && !all.is_empty() || all.iter().any(|it| it.name == way.host))
}

#[derive(Debug, Clone, Serialize)]
pub struct Room {
    /// What `ssh_host` takes, or nothing for NB Code's own computer.
    ssh_host: Option<String>,
    /// How many agents of chats are at work there, and how many may be.
    agents: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    agents_at_most: Option<usize>,
    has_room: bool,
    /// What the computer says of itself, or why it says nothing.
    #[serde(flatten)]
    load: Value,
}

impl Room {
    fn new(computer: Option<&Computer>, agents: usize, load: Value) -> Self {
        let has = |name: &str| load[name].as_f64();
        let is_calm =
            has("cpu_percent").is_some_and(|it| it < FULL_PERCENT) && has("memory_free_gb").is_some_and(|it| it >= LEAST_MEMORY_GB);
        let most = computer.map(|it| it.most);
        Self {
            ssh_host: computer.map(|it| it.name.clone()),
            agents,
            agents_at_most: most,
            has_room: is_calm && most.is_none_or(|most| agents < most),
            load,
        }
    }

    /// Whether it says that it doesn't have this agent. One that says nothing about that may have it.
    fn lacks(&self, agent: Option<&AgentCli>) -> bool {
        let there = self.load["coding_agents"].as_array();
        agent.zip(there).is_some_and(|(agent, there)| there.iter().all(|it| it != agent.command))
    }

    /// The cores nobody uses. Agents that only just started count as if they were busy already.
    fn free_cores(&self) -> f64 {
        let (cores, busy) = (self.load["cores"].as_f64().unwrap_or_default(), self.load["cpu_percent"].as_f64().unwrap_or(100.0));
        let used = (cores * busy / 100.0).max(self.agents as f64 * CORES_OF_AN_AGENT);
        cores - used
    }
}

type Asking = Shared<BoxFuture<'static, Value>>;

/// What a computer said last, and the question that is on its way to it.
#[derive(Default)]
struct Known {
    last: Option<(Instant, Value)>,
    asking: Option<Asking>,
}

static KNOWN: LazyLock<Mutex<HashMap<Option<&'static str>, Known>>> = LazyLock::new(Mutex::default);

/// How busy a computer is. One that is switched off holds nobody up: an old answer is there after `patience`, and the next
/// one comes in the background.
async fn known_load(name: Option<&'static str>, patience: Duration) -> Value {
    let (last, asking) = {
        let mut all = KNOWN.lock().expect("known computers");
        let known = all.entry(name).or_default();
        if let Some((_, load)) = known.last.as_ref().filter(|(at, _)| at.elapsed() < FRESH) {
            return load.clone();
        }
        let ask = || {
            let answer = async move {
                let load = load_of(name).await;
                let done = Known { last: Some((Instant::now(), load.clone())), asking: None };
                KNOWN.lock().expect("known computers").insert(name, done);
                load
            };
            let asking = answer.boxed().shared();
            tokio::spawn(asking.clone());
            asking
        };
        (known.last.clone(), known.asking.get_or_insert_with(ask).clone())
    };
    let patience = if last.is_none() { patience.max(FIRST_LOOK) } else { patience };
    match (tokio::time::timeout(patience, asking).await, last) {
        (Ok(load), _) | (Err(_), Some((_, load))) => load,
        (Err(_), None) => {
            let silence = json!({ "error": "it hasn't answered yet" });
            let mut all = KNOWN.lock().expect("known computers");
            // Only the first one waits for a computer that says nothing. Its answer takes the place of this once it comes.
            all.entry(name).or_default().last.get_or_insert_with(|| (Instant::now(), silence)).1.clone()
        }
    }
}

/// How busy they all are: NB Code's own computer first, then the others with the most room first.
async fn look(state: &AppState, patience: Duration) -> Vec<Room> {
    let there = NAMED.iter().map(|it| Some(it.name.as_str()));
    let loads = futures::future::join_all(std::iter::once(None).chain(there).map(|name| known_load(name, patience))).await;
    let working = at_work(state);
    let agents = |name: Option<&str>| working.iter().filter(|it| it.as_deref() == name).count();
    let mut loads = loads.into_iter();
    let here = Room::new(None, agents(None), loads.next().unwrap_or_default());
    let mut rooms: Vec<_> = NAMED.iter().zip(loads).map(|(it, load)| Room::new(Some(it), agents(Some(&it.name)), load)).collect();
    sort(&mut rooms);
    rooms.insert(0, here);
    rooms
}

fn sort(rooms: &mut [Room]) {
    rooms.sort_by(|a, b| b.has_room.cmp(&a.has_room).then(b.free_cores().total_cmp(&a.free_cores())));
}

/// Where each chat that is at work has its agent: a name for `ssh`, or nothing for this computer.
fn at_work(state: &AppState) -> Vec<Option<String>> {
    let place = |thread: Thread| match Environment::of(&thread) {
        Environment::Ssh(way) => Some(Some(way.host)),
        Environment::Boat => None,
        _ => Some(None),
    };
    state.active_run_thread_ids().iter().filter_map(|id| state.store.get_thread(id).ok().flatten()).filter_map(place).collect()
}

async fn load_of(name: Option<&str>) -> Value {
    let mut command = match name {
        None => {
            let mut python = Command::new("python3");
            python.args(["-I", "-c", &PROBE, "here"]);
            python
        }
        Some(name) => match (Way { host: name.into(), ..Way::default() }).asking(&PROBE) {
            Ok(command) => command,
            Err(e) => return json!({ "error": format!("{e:#}") }),
        },
    };
    match nb_core::running::output(&mut command, Duration::from_secs(20)).await {
        Ok(done) if done.status.success() => {
            serde_json::from_slice(&done.stdout).unwrap_or_else(|_| json!({ "error": "it gave no answer NB Code understands" }))
        }
        Ok(done) => json!({ "error": nb_providers::away::last_line(&done.stderr) }),
        Err(e) => json!({ "error": format!("it doesn't answer: {e}") }),
    }
}

/// Puts a name where an agent left the choice to NB Code, and refuses a computer that has enough to do or can't run the
/// chat's provider.
pub async fn settle(state: &AppState, place: &mut Environment, by_agent: bool, provider: Option<&str>) -> Result<()> {
    let Environment::Ssh(way) = place else { return Ok(()) };
    if !is_for_agents(way) || !by_agent && way.host != ANY {
        return Ok(());
    }
    let agent = provider.and_then(|id| state.find_provider(id)).and_then(|it| it.driver.cli());
    way.host = choose(&look(state, BEFORE_A_CHAT).await[1..], &way.host, agent.as_ref())?;
    Ok(())
}

fn choose(rooms: &[Room], wanted: &str, agent: Option<&AgentCli>) -> Result<String> {
    let mut fits = rooms.iter().filter(|it| wanted == ANY || it.ssh_host.as_deref() == Some(wanted));
    if let Some(name) = fits.clone().find(|it| it.has_room && !it.lacks(agent)).and_then(|it| it.ssh_host.clone()) {
        return Ok(name);
    }
    if let Some(agent) = agent.filter(|_| fits.clone().next().is_some() && fits.clone().all(|it| it.lacks(agent))) {
        let place = if wanted == ANY { "any of the computers for agents" } else { wanted };
        bail!(
            "{} isn't installed on {place}. `coding_agents` in `nb_status` shows what each one has. Pick another model or place.",
            agent.name
        );
    }
    if wanted == ANY {
        bail!("None of the computers for agents has room now. `nb_status` shows how busy they are. Wait for one, or work here.");
    }
    let why = match fits.next() {
        Some(Room { load, .. }) if load["error"].is_string() => load["error"].as_str().unwrap_or_default().to_string(),
        Some(Room { agents, agents_at_most: Some(most), .. }) if agents >= most => format!("{agents} of {most} agents are at work there"),
        Some(Room { load, .. }) => format!("CPU {}%, {} GB of memory free", load["cpu_percent"], load["memory_free_gb"]),
        None => "it isn't one of them".into(),
    };
    bail!("{wanted} has no room now: {why}. Leave out `ssh_host`, and NB Code takes the one with the most room.")
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/computers/load", get(|State(state): State<Arc<AppState>>| async move { Json(look(&state, Duration::ZERO).await) }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn room(name: &str, agents: usize, load: Value) -> Room {
        Room::new(Some(&Computer { name: name.into(), most: 4 }), agents, load)
    }

    fn load(cores: u32, busy: u32, free: f64) -> Value {
        json!({ "cores": cores, "cpu_percent": busy, "memory_gb": 32, "memory_free_gb": free })
    }

    #[test]
    fn only_what_the_person_named_is_for_agents() {
        let all = read("studio=6 laptop=two -oProxyCommand=1 noseats me@192.0.2.1=1");
        assert_eq!(all.iter().map(|it| (it.name.as_str(), it.most)).collect::<Vec<_>>(), [("studio", 6), ("me@192.0.2.1", 1)]);
        let way = |host: &str| Way { host: host.into(), ..Way::default() };
        assert!(named(&all, &way("studio")) && named(&all, &way(ANY)));
        assert!(!named(&all, &way("other")) && !named(&[], &way(ANY)));
        assert!(!named(&all, &Way { port: Some(2222), ..way("studio") }));
        assert!(!named(&all, &Way { folder: Some("/etc".into()), ..way("studio") }));
    }

    #[test]
    fn new_work_goes_where_the_most_room_is() {
        let mut rooms = vec![
            room("busy", 0, load(32, 90, 20.0)),
            room("small", 0, load(4, 0, 20.0)),
            room("large", 0, load(16, 10, 20.0)),
            room("no memory", 0, load(64, 0, 1.0)),
            room("silent", 0, json!({ "error": "refused" })),
        ];
        sort(&mut rooms);
        assert_eq!(choose(&rooms, ANY, None).unwrap(), "large");
        assert_eq!(choose(&rooms, "small", None).unwrap(), "small");
        assert!(choose(&rooms, "busy", None).unwrap_err().to_string().contains("CPU 90%"));
        assert!(choose(&rooms, "silent", None).unwrap_err().to_string().contains("refused"));
    }

    #[test]
    fn work_goes_only_where_its_agent_is() {
        let has = |cores: u32, agents: &[&str]| {
            let mut load = load(cores, 0, 20.0);
            load["coding_agents"] = json!(agents);
            load
        };
        let mut rooms = vec![room("large", 0, has(32, &["claude"])), room("small", 0, has(4, &["claude", "agy"]))];
        sort(&mut rooms);
        let [claude, antigravity, grok] =
            [ProviderDriverKind::ClaudeCli, ProviderDriverKind::AntigravityAcp, ProviderDriverKind::GrokAcp].map(|it| it.cli());
        assert_eq!(choose(&rooms, ANY, claude.as_ref()).unwrap(), "large");
        assert_eq!(choose(&rooms, ANY, antigravity.as_ref()).unwrap(), "small");
        let why = |wanted: &str, agent: &Option<AgentCli>| choose(&rooms, wanted, agent.as_ref()).unwrap_err().to_string();
        assert!(why("large", &antigravity).starts_with("Antigravity isn't installed on large."));
        assert!(why(ANY, &grok).starts_with("Grok isn't installed on any of the computers"));
        // One that doesn't say what it has isn't refused for that, and a busy one that has it is busy.
        assert_eq!(choose(&[room("older", 0, load(4, 0, 20.0))], ANY, grok.as_ref()).unwrap(), "older");
        assert!(choose(&[room("full", 4, has(4, &["agy"]))], "full", antigravity.as_ref()).unwrap_err().to_string().contains("4 of 4"));
    }

    #[test]
    fn agents_that_just_started_take_room_already() {
        // Three of them on eight cores look idle in their first seconds.
        let mut rooms = vec![room("just given work", 3, load(8, 0, 20.0)), room("free", 0, load(8, 30, 20.0))];
        sort(&mut rooms);
        assert_eq!(choose(&rooms, ANY, None).unwrap(), "free");
        let full = [room("full", 4, load(64, 0, 60.0))];
        assert!(choose(&full, "full", None).unwrap_err().to_string().contains("4 of 4"));
        assert!(choose(&full, ANY, None).is_err());
    }
}
