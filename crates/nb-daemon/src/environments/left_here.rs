//! What runs on this computer for a chat that goes into a container. From then on the container can change the chat's files at
//! any time, and a web server that loads them again would run them here, outside of it and with the project's keys. So all of
//! that ends first, and NB Code looks again instead of believing that it has.
//!
//! Only what surely belongs to the chat is ended: what its open terminals and its project actions started, and what its agents
//! started and works in its folder. About anything else that works with that folder the person is asked. Closing an app with a
//! window can lose what the person hasn't saved, so NB Code never does that: when one would close with the chat's terminals,
//! actions or agents, nothing ends and the chat stays where it is.

use crate::memory_guard::words_of;
use crate::orchestrator::AppState;
use crate::processes::{self, Process, Shown, below};
use crate::{project_actions, pty};
use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use nb_core::Thread;
use nb_core::started::{self, Started, session_of, works_in};
use nb_providers::still_running::is_of;
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::time::Instant;

/// How long all of it gets to end by itself, and then how long to end by force.
const PATIENCE: Duration = Duration::from_secs(5);
const BETWEEN_LOOKS: Duration = Duration::from_millis(100);
/// What is done by then, such as a Git of an editor, isn't worth a question.
const A_MOMENT: Duration = Duration::from_millis(500);
/// Nobody starts programs through more programs than that.
const DEEPEST: usize = 100;

/// A chat, with those who work for it.
#[derive(Clone)]
pub struct LeftHere {
    chat: String,
    helpers: Vec<String>,
    /// Its own copy of the project. The container can change everything from `top` on, which is more when the project is a
    /// folder of its repository.
    copy: PathBuf,
    top: PathBuf,
}

/// What was found out before. When a program is gone, nobody can say any more what it had started.
#[derive(Default, Clone)]
struct Known {
    shells: Vec<Process>,
    all: Vec<Process>,
    windowless: Vec<Process>,
}

#[derive(Default)]
struct Found {
    /// The shells of its terminals and actions. They are in `ours` too.
    shells: Vec<Process>,
    /// Belongs to the chat.
    ours: Vec<Process>,
    /// Works with its folder, and only the person knows whether it may end.
    others: Vec<Process>,
    /// The same, started by something that NB Code runs itself. It is done in a moment.
    passing: Vec<Process>,
    /// The apps in `ours`, without what they started themselves.
    apps: Vec<Process>,
    /// Looks like an app, and belongs to a browser that was told to do without a window. It can be there a moment longer.
    windowless: Vec<Process>,
}

/// What came of it.
#[derive(Default)]
pub struct Ended {
    /// What it was, for the person.
    pub names: Vec<String>,
    /// What goes on with the chat's folder because the person agreed.
    pub goes_on: Option<String>,
}

/// Why a chat doesn't move.
#[derive(Debug)]
pub struct Refused {
    status: StatusCode,
    pub why: String,
    /// What the person is asked about. Their yes brings exactly this back, so it counts for nothing they haven't seen.
    pub shown: Vec<Shown>,
}

impl Refused {
    fn about(others: &[Process]) -> Self {
        let why = format!(
            "This still works with the chat's folder, and NB Code doesn't end it by itself: {}. If it loads files again when they \
             change, it would run on this computer what the container writes. End it yourself, or move the chat anyway.",
            names_of(others)
        );
        Self { status: StatusCode::LOCKED, why, shown: others.iter().map(Shown::from).collect() }
    }

    /// Only the person can save what is open there, so no yes helps.
    fn would_close(apps: &[Process]) -> Self {
        let why = format!(
            "This was opened from this chat and would close with it: {}. Save your work there and close it, then try again.",
            names_of(apps)
        );
        (StatusCode::CONFLICT, why).into()
    }
}

impl From<(StatusCode, String)> for Refused {
    fn from((status, why): (StatusCode, String)) -> Self {
        Self { status, why, shown: Vec::new() }
    }
}

impl IntoResponse for Refused {
    fn into_response(self) -> Response {
        let mut said = json!({ "error": self.why });
        if !self.shown.is_empty() {
            said["goes_on"] = json!(self.shown);
        }
        (self.status, Json(said)).into_response()
    }
}

impl LeftHere {
    pub fn of(state: &AppState, thread: &Thread) -> anyhow::Result<Option<Self>> {
        let Some(copy) = thread.worktree_path.as_deref() else { return Ok(None) };
        let helpers = state.store.lanes_of_thread(&thread.id)?.into_iter().map(|lane| lane.id).collect();
        let top = crate::away::top_of(copy).map_or_else(|_| copy.into(), Path::to_path_buf);
        Ok(Some(Self { chat: thread.id.clone(), helpers, copy: copy.into(), top }))
    }

    /// Whether a helper of the chat is at work. Once the chat is said to work in a container, none starts any more.
    pub fn has_helper_at_work(&self, state: &AppState) -> anyhow::Result<bool> {
        let lanes = state.store.lanes_of_thread(&self.chat)?;
        let running = state.running_lanes.read().expect("running_lanes lock");
        Ok(lanes.iter().any(|lane| running.contains_key(&lane.id)))
    }

    /// Looks before anything ends, and refuses when an app would close. One that is gone in a moment is none, such as the
    /// command that opens a file in an editor.
    async fn before_it_ends(&self, state: &AppState) -> Result<Found, Refused> {
        let mut found = self.look(state, &Known::default()).await?;
        if !found.apps.is_empty() {
            tokio::time::sleep(A_MOMENT).await;
            found = self.look(state, &Known::default()).await?;
        }
        if found.apps.is_empty() { Ok(found) } else { Err(Refused::would_close(&found.apps)) }
    }

    /// Asks about what NB Code doesn't end, before anything ends. What runs in a container that the chat leaves can look like
    /// one of those, and is gone when that is.
    pub async fn ask(&self, state: &AppState, agreed: &[Shown], leaves_container: bool) -> Result<(), Refused> {
        let others = async || {
            let mut others = self.before_it_ends(state).await?.others;
            others.retain(|one| !(leaves_container && processes::is_in_container(one.pid)));
            Ok::<_, Refused>(others)
        };
        let first = others().await?;
        if are_all_in(agreed, &first) {
            return Ok(());
        }
        tokio::time::sleep(A_MOMENT).await;
        let mut still = others().await?;
        still.retain(|one| is_in(&first, one));
        if are_all_in(agreed, &still) { Ok(()) } else { Err(Refused::about(&still)) }
    }

    /// Ends what belongs to the chat. The error says why the chat can't move: something still works with its folder that isn't in
    /// `agreed`, or an app was opened from it.
    pub async fn end(&self, state: &AppState, agreed: &[Shown]) -> (Ended, Result<(), Refused>) {
        // This comes before anything is told to end.
        let first = match self.before_it_ends(state).await {
            Ok(found) => found,
            Err(why) => return (Ended::default(), Err(why)),
        };
        let known = Known { shells: first.shells, all: first.ours, windowless: first.windowless };
        let mut names = self.names_of_all(state, &known);
        match self.end_all(state, agreed, known.clone()).await {
            Ok(goes_on) => (Ended { names, goes_on }, Ok(())),
            Err(refused) => {
                // What was told to end gets a moment for it. Only what is really gone is said to have ended.
                tokio::time::sleep(A_MOMENT).await;
                let still = self.names_of_all(state, &known);
                names.retain(|name| !still.contains(name));
                (Ended { names, goes_on: None }, Err(refused))
            }
        }
    }

    /// What of this is there at the moment, as the person knows it.
    fn names_of_all(&self, state: &AppState, known: &Known) -> Vec<String> {
        let mut names = project_actions::at_work_in(state, &self.copy);
        names.extend(self.whose().flat_map(|id| nb_providers::left_running(id)).map(|task| task.what));
        names.extend(pty::has_open_in(&self.top).then(|| "a terminal".into()));
        names.extend(without_a_name(known));
        names
    }

    fn whose(&self) -> impl Iterator<Item = &String> {
        std::iter::once(&self.chat).chain(&self.helpers)
    }

    /// Returns what goes on because the person agreed.
    async fn end_all(&self, state: &AppState, agreed: &[Shown], mut known: Known) -> Result<Option<String>, Refused> {
        state.lsp.end_in(&self.top);
        let ends = async {
            tokio::join!(
                project_actions::end_in(&self.copy),
                futures::future::join_all(self.whose().map(|id| nb_providers::end_background_work(id))),
                pty::close_shells_in(&self.top),
            )
        };
        // What doesn't end is ended by force after a while, and by then it can have opened an app.
        tokio::select! {
            _ = ends => {}
            refused = self.until_an_app_opens(state, &known) => return Err(refused),
        }
        let began = Instant::now();
        let mut asked: Vec<Process> = Vec::new();
        let mut since: Vec<(Process, Instant)> = Vec::new();
        loop {
            let now = self.look(state, &known).await?;
            if !now.apps.is_empty() {
                return Err(Refused::would_close(&now.apps));
            }
            since.retain(|(one, _)| is_in(&now.others, one));
            for one in &now.others {
                if since.iter().all(|(it, _)| !it.is_same(one)) {
                    since.push((one.clone(), Instant::now()));
                }
            }
            if now.ours.is_empty() && now.passing.is_empty() {
                if are_all_in(agreed, &now.others) {
                    return Ok((!now.others.is_empty()).then(|| names_of(&now.others)));
                }
                let stays = since.iter().any(|(one, at)| at.elapsed() >= A_MOMENT && !are_all_in(agreed, std::slice::from_ref(one)));
                if stays || began.elapsed() >= 2 * PATIENCE {
                    return Err(Refused::about(&now.others));
                }
            } else if began.elapsed() >= 2 * PATIENCE {
                let left = names_of(&[now.ours, now.passing].concat());
                let why = format!("This doesn't end, so the chat can't move into the container: {left}. End it yourself, then try again.");
                return Err((StatusCode::CONFLICT, why).into());
            }
            if began.elapsed() >= PATIENCE {
                processes::end_now(&now.ours).await;
            } else {
                let new: Vec<Process> = now.ours.iter().filter(|one| !is_in(&asked, one)).cloned().collect();
                processes::ask_to_end(&new).await;
                asked.extend(new);
            }
            add(&mut known.shells, now.shells);
            add(&mut known.all, now.ours);
            add(&mut known.windowless, now.windowless);
            tokio::time::sleep(BETWEEN_LOOKS).await;
        }
    }

    async fn until_an_app_opens(&self, state: &AppState, known: &Known) -> Refused {
        loop {
            tokio::time::sleep(BETWEEN_LOOKS).await;
            match self.look(state, known).await {
                Ok(found) if found.apps.is_empty() => {}
                Ok(found) => return Refused::would_close(&found.apps),
                Err(why) => return why,
            }
        }
    }

    async fn look(&self, state: &AppState, known: &Known) -> Result<Found, Refused> {
        // A language server that is there by now was started after the others had ended. It ends when the container starts.
        let servers = state.lsp.groups_in(&self.top);
        let (all, whose, known) = (processes::all().await, self.clone(), known.clone());
        let found = tokio::task::spawn_blocking(move || whose.sort(all, &known, &servers)).await.ok().flatten();
        let why = "Your computer didn't say what runs on it, so the chat can't move into the container. Try again.";
        found.ok_or_else(|| (StatusCode::CONFLICT, why.to_string()).into())
    }

    /// Nothing for a list that can't be right. One that is empty would say that everything has ended.
    fn sort(&self, all: Vec<Process>, known: &Known, servers: &[u32]) -> Option<Found> {
        let me = std::process::id();
        all.iter().find(|one| one.pid == me)?;
        let real_top = self.top.canonicalize().unwrap_or_else(|_| self.top.clone());
        let open = pty::sessions_in(&self.top);
        let mut shells: Vec<Process> = all.iter().filter(|one| open.contains(&one.pid)).cloned().collect();
        add(&mut shells, known.shells.clone());
        // The number of one that is gone can belong to another program by now, with a session of its own.
        shells.retain(|shell| all.iter().all(|one| one.pid != shell.pid || one.is_same(shell)));
        let sessions: HashSet<i32> = shells.iter().map(|shell| shell.pid as i32).collect();

        let is_here = |one: &Process| works_in(one.pid as i32).is_some_and(|folder| folder.starts_with(&real_top));
        let named = [self.top.to_string_lossy(), real_top.to_string_lossy()];
        let is_named = |one: &Process| words_of(one.pid as i32).is_some_and(|it| named.iter().any(|top| it.mention(top)));
        let by_number: HashMap<u32, &Process> = all.iter().map(|one| (one.pid, one)).collect();
        let numbers = |of: Vec<Process>| of.into_iter().map(|one| one.pid).collect::<HashSet<u32>>();
        let by_nb_code = numbers(below(&all, |one| one.parent == me));
        let by_servers = numbers(below(&all, |one| servers.contains(&one.pid)));
        // What its terminals and actions started, wherever that works.
        let by_shells = numbers(below(&all, |one| {
            is_in(&shells, one) || session_of(one.pid as i32).is_some_and(|session| sessions.contains(&session))
        }));
        // From the program itself up to the first that NB Code or the system started.
        let up_from = |one: &Process| {
            let all = std::iter::successors(Some(by_number[&one.pid]), |it| by_number.get(&it.parent).copied());
            all.take(DEEPEST).take_while(|it| it.pid != me).collect::<Vec<_>>()
        };
        let is_windowless = |one: &Process| is_in(&known.windowless, one) || up_from(one).into_iter().any(is_told_so);
        let is_app = |one: &Process| processes::has_window(one.pid) && !is_windowless(one);
        // An app that an agent opened stands on its own, with everything that it has started.
        let is_of_app = |one: &Process| !by_nb_code.contains(&one.pid) && up_from(one).into_iter().any(is_app);
        let is_left = |one: &Process| is_here(one) && !by_servers.contains(&one.pid) && self.is_for_it(one, &by_number) && !is_of_app(one);
        let is_known = |one: &Process| by_shells.contains(&one.pid) || is_in(&known.all, one);
        let mut ours = below(&all, |one| is_known(one) || is_left(one));
        ours.retain(|one| is_known(one) || !is_of_app(one));
        let own_ones = numbers(ours.clone());
        let is_own_app = |one: &Process| own_ones.contains(&one.pid) && is_app(one);
        let apps = ours.iter().filter(|one| is_own_app(one) && !up_from(one).into_iter().skip(1).any(is_own_app)).cloned().collect();
        let has_begun_something: HashSet<u32> = all.iter().map(|one| one.parent).collect();
        // A shell that waits for the person runs no files. What it started is in the list itself.
        let waits = |one: &Process| !has_begun_something.contains(&one.pid) && words_of(one.pid as i32).is_some_and(|it| it.is_a_prompt());
        let is_sorted = |one: &Process| one.pid == me || own_ones.contains(&one.pid) || by_servers.contains(&one.pid);
        // What NB Code runs for another chat can name this folder without working there.
        let is_about = |one: &Process| is_here(one) || is_named(one) && (!by_nb_code.contains(&one.pid) || self.is_for_it(one, &by_number));
        let rest: Vec<Process> = all.iter().filter(|one| !is_sorted(one) && is_about(one) && !waits(one)).cloned().collect();
        // What NB Code runs itself there, such as a Git, is done in a moment.
        let (passing, others) = rest.into_iter().partition(|one| by_nb_code.contains(&one.pid) && is_here(one));
        let windowless = ours.iter().filter(|one| processes::has_window(one.pid) && is_windowless(one)).cloned().collect();
        Some(Found { shells, ours, others, passing, apps, windowless })
    }

    /// Whether NB Code or an agent started it for this chat, by what NB Code remembers, by what the program was given, and by
    /// its sandbox. That alone is no reason to end it: a browser that an agent opened for the person was given the same, and a
    /// helper can have a copy of its own.
    fn is_for_it(&self, one: &Process, all: &HashMap<u32, &Process>) -> bool {
        let is_told = |said: &Started| match (&said.lane, &said.thread) {
            (Some(lane), _) => self.helpers.contains(lane),
            (None, Some(chat)) => *chat == self.chat,
            (None, None) => false,
        };
        // Such as a server with tools for agents, which is started for a folder and not for a chat.
        let is_for_folder = |said: &Started| {
            let is_there =
                |folder: &PathBuf| folder.starts_with(&self.top) || self.top.canonicalize().is_ok_and(|top| folder.starts_with(top));
            said.lane.is_none() && said.thread.is_none() && said.folder.as_ref().is_some_and(is_there)
        };
        // The one that led its group can be gone. A number that belongs to another program by now says nothing.
        let is_remembered = |id: u32| {
            let since = started::known_since(id).filter(|(_, at)| all.get(&id).is_none_or(|one| one.was_there((*at).into())));
            since.is_some_and(|(said, _)| is_told(&said) || is_for_folder(&said))
        };
        let id = one.pid as i32;
        is_remembered(one.pid)
            || is_remembered(one.group)
            || words_of(id).is_some_and(|words| is_told(&words.started))
            || is_of(id, std::slice::from_ref(&self.chat))
            || is_of(id, &self.helpers)
    }
}

fn is_in(all: &[Process], one: &Process) -> bool {
    all.iter().any(|it| it.is_same(one))
}

fn are_all_in(agreed: &[Shown], all: &[Process]) -> bool {
    all.iter().all(|one| agreed.iter().any(|it| it.is(one)))
}

/// Whether it is a browser that was told to do without a window.
fn is_told_so(one: &Process) -> bool {
    processes::has_window(one.pid) && words_of(one.pid as i32).is_some_and(|words| words.is_headless())
}

fn add(to: &mut Vec<Process>, more: Vec<Process>) {
    for one in more {
        if !is_in(to, &one) {
            to.push(one);
        }
    }
}

/// What agents left behind that NB Code has no name for.
fn without_a_name(known: &Known) -> Vec<String> {
    let is_first = |one: &&Process| one.parent != std::process::id() && known.all.iter().all(|it| it.pid != one.parent);
    let of_shell = |one: &Process| {
        let session = session_of(one.pid as i32);
        known.shells.iter().any(|shell| shell.is_same(one) || session == Some(shell.pid as i32))
    };
    known.all.iter().filter(is_first).filter(|one| !of_shell(one)).map(name).collect()
}

/// Such as `node server.js (812)`.
fn name(one: &Process) -> String {
    let words = || words_of(one.pid as i32).map(|words| words.name()).filter(|name| !name.is_empty());
    let name = processes::app_name(one.pid).or_else(words);
    format!("{} ({})", name.as_deref().unwrap_or("a program"), one.pid)
}

/// All of them: a yes counts for each.
fn names_of(all: &[Process]) -> String {
    all.iter().map(name).collect::<Vec<_>>().join(", ")
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn chat() -> LeftHere {
        let folder = std::env::temp_dir().join(nb_core::new_id("nb-left-here"));
        LeftHere { chat: "thr_1".into(), helpers: Vec::new(), copy: folder.clone(), top: folder }
    }

    #[test]
    fn a_number_that_belongs_to_another_program_by_now_says_nothing() {
        let sleep = || std::process::Command::new("sleep").arg("60").spawn().unwrap();
        let mut programs = [sleep(), sleep()];
        let [number, below] = programs.each_ref().map(|program| program.id());
        started::remember(number, Started { thread: Some("thr_1".into()), ..Started::default() });
        let began =
            |after: i64| Process { pid: number, parent: 1, group: number, started: chrono::Utc::now() + chrono::Duration::seconds(after) };
        let is_ours = |one: &Process, all: &[&Process]| chat().is_for_it(one, &all.iter().map(|one| (one.pid, *one)).collect());
        let (own, other) = (began(0), began(60));
        assert!(is_ours(&own, &[&own]));
        assert!(!is_ours(&other, &[&other]));
        // The same goes for what is in its group, which can also have lost the one that led it.
        let below = Process { pid: below, ..began(120) };
        assert!(is_ours(&below, &[&below, &own]) && is_ours(&below, &[&below]));
        assert!(!is_ours(&below, &[&below, &other]));
        for program in &mut programs {
            program.kill().unwrap();
            program.wait().unwrap();
        }
    }

    #[tokio::test]
    async fn what_the_system_does_not_say_is_not_taken_for_nothing() {
        let chat = chat();
        let known = Known::default();
        assert!(chat.sort(Vec::new(), &known, &[]).is_none());
        let found = chat.sort(processes::all().await, &known, &[]).unwrap();
        assert!(found.ours.is_empty() && found.others.is_empty() && found.passing.is_empty());
    }
}
