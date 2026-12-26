//! Keeps what agents start from taking all memory. A test browser that leaks can fill hundreds of gigabytes within a
//! minute, and then the whole computer stops, with everything else that was open.
//!
//! Only the command that takes the most is ended, with everything it started. The agent stays, and hears why. Programs
//! that this NB Code did not start are never touched, also not those of another NB Code on the same computer.

use crate::orchestrator::AppState;
use chrono::Utc;
use nb_core::started::Started;
use nb_core::{TimelineItem, new_id};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

/// The `kind` of the line in the conversation.
const KIND: &str = "memory_guard";
const LOOK_EVERY: Duration = Duration::from_secs(1);
/// While there is room, every program is read only at each of this many looks. See [`Looks`].
const READ_ALL_EVERY: u32 = 30;
/// The system needs a moment to take the memory back.
const AFTER_ENDING: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Copy)]
struct Program {
    pid: i32,
    parent: i32,
    /// With what is compressed, swapped out, or held for it by the graphics chip.
    memory: u64,
}

/// A command and everything it started.
#[derive(Debug, PartialEq)]
struct Task {
    /// The command first.
    pids: Vec<i32>,
    memory: u64,
    largest: i32,
    /// Started by the person, in a terminal of the app.
    by_person: bool,
}

pub(crate) struct Ended {
    pub thread: Option<String>,
    /// The helper that started it.
    pub lane: Option<String>,
    pub what: String,
    pub memory: u64,
    /// The command, and who started it, up to the daemon.
    pub below: Vec<i32>,
}

struct Tree {
    programs: HashMap<i32, Program>,
    under: HashMap<i32, Vec<i32>>,
}

impl Tree {
    fn new(all: Vec<Program>) -> Self {
        let mut under: HashMap<i32, Vec<i32>> = HashMap::new();
        for program in all.iter().filter(|program| program.pid != program.parent) {
            under.entry(program.parent).or_default().push(program.pid);
        }
        Self { programs: all.into_iter().map(|program| (program.pid, program)).collect(), under }
    }

    fn started_by(&self, pid: i32) -> &[i32] {
        self.under.get(&pid).map(Vec::as_slice).unwrap_or_default()
    }

    /// Who started this, who started that, and so on up to `me`.
    fn above(&self, pid: i32, me: i32) -> impl Iterator<Item = i32> {
        let parent = move |pid: &i32| self.programs.get(pid).map(|program| program.parent).filter(|&parent| parent != me && parent > 1);
        std::iter::successors(parent(&pid), parent)
    }

    fn task(&self, root: i32) -> Task {
        let mut pids = vec![root];
        let mut next = 0;
        while let Some(&pid) = pids.get(next) {
            pids.extend(self.started_by(pid));
            next += 1;
        }
        let memory = |pid: &i32| self.programs.get(pid).map_or(0, |program| program.memory);
        let largest = pids.iter().copied().max_by_key(memory).unwrap_or(root);
        Task { memory: pids.iter().map(memory).sum(), largest, by_person: false, pids }
    }

    /// What runs under `me`: each agent by itself, and each command of it. The same for what left its agent to run on
    /// alone, such as a server. `terminals` are the shells the person types in.
    fn tasks(&self, me: i32, terminals: &[i32], is_ours: impl Fn(&Task) -> bool, large: u64) -> Vec<Task> {
        let agents = self.started_by(me).iter().map(|&agent| self.task(agent));
        let alone = self.started_by(1).iter().filter(|&&pid| pid != me && me != 1).map(|&pid| self.task(pid));
        let alone = alone.filter(|task| task.memory >= large && !task.pids.contains(&me) && is_ours(task));
        let split = |whole: Task| {
            let root = whole.pids[0];
            let by_person = terminals.contains(&root);
            let commands = self.started_by(root).iter().map(move |&command| Task { by_person, ..self.task(command) });
            commands.chain([Task { memory: self.programs[&root].memory, largest: root, by_person, ..whole }])
        };
        agents.chain(alone).flat_map(split).collect()
    }
}

fn limit(all_memory: u64, is_short: bool) -> u64 {
    if is_short { all_memory / 4 } else { all_memory / 4 * 3 }
}

/// What has to end so that the computer goes on: a command that takes three quarters of all memory by itself, or a
/// quarter while there is none left. What the person started may take what it wants while there is some.
fn too_large(tasks: Vec<Task>, all_memory: u64, is_short: bool) -> Option<Task> {
    let limit = limit(all_memory, is_short);
    let ends = |task: &Task| task.memory >= limit && (is_short || !task.by_person);
    tasks.into_iter().filter(ends).max_by_key(|task| task.memory)
}

/// Reading every program takes the processor a thousand times longer than asking the system what all of them hold
/// together. While that is less than the limit, no command can be over it.
///
/// Except on paper: memory that programs share after a fork counts for each of them. The computer has room then, so it
/// is enough to find those now and then.
#[derive(Default)]
struct Looks {
    /// How often memory was short lately. It comes and goes by the second when a program grows quickly.
    short: u8,
    since_all: u32,
}

impl Looks {
    fn is_short(&self) -> bool {
        self.short >= 2
    }

    /// Whether this look has to read every program. `taken` is what all of them hold, if the system says it.
    fn reads_all(&mut self, is_short: bool, taken: Option<u64>, all_memory: u64) -> bool {
        self.short = if is_short { (self.short + 1).min(4) } else { self.short.saturating_sub(1) };
        let has_room = !self.is_short() && taken.is_some_and(|taken| taken < limit(all_memory, false));
        self.since_all = if has_room { (self.since_all + 1) % READ_ALL_EVERY } else { 0 };
        self.since_all == 0
    }
}

/// Whether the daemon with this address started a task. The system hides what its own shells were started with, so the
/// first program that shows it decides.
fn is_from(address: &str, task: &Task) -> bool {
    let shown = task.pids.iter().filter_map(|&pid| system::words_of(pid)).find(|words| words.has_environment);
    shown.is_some_and(|words| words.daemon.as_deref() == Some(address))
}

/// `address` is the one this daemon gives to everything it starts.
fn look(me: i32, address: &str, all_memory: u64, is_short: bool) -> Option<Ended> {
    let tree = Tree::new(system::programs());
    let tasks = tree.tasks(me, &crate::pty::typed_in(), |task| is_from(address, task), all_memory / 4);
    let task = too_large(tasks, all_memory, is_short)?;
    // Read before it is gone.
    let words: Vec<_> = task.pids.iter().filter_map(|&pid| system::words_of(pid)).collect();
    // The system keeps to itself what its own programs were started with, so the agent above is asked too.
    let above: Vec<_> = tree.above(task.pids[0], me).collect();
    let all_words: Vec<_> = above.iter().filter_map(|&pid| system::words_of(pid)).collect();
    let find = |what: fn(&Words) -> Option<String>| words.iter().chain(&all_words).find_map(what);
    let (thread, lane) = (find(|words| words.started.thread.clone()), find(|words| words.started.lane.clone()));
    let largest = system::words_of(task.largest).map(|words| words.name());
    let what = words.iter().map(Words::name).find(|name| !is_shell(name)).or(largest).unwrap_or_else(|| "a program".into());
    for &pid in &task.pids {
        system::force_kill(pid);
    }
    let below = std::iter::once(task.pids[0]).chain(above).collect();
    Some(Ended { thread, lane, what, memory: task.memory, below })
}

fn is_shell(name: &str) -> bool {
    matches!(name.split(' ').next(), Some("sh" | "bash" | "zsh" | "dash" | "fish" | "env" | "timeout" | "nohup" | "nice"))
}

/// What a program was started with, as far as this needs it.
#[derive(Debug, Default)]
struct Words {
    command: Vec<String>,
    has_environment: bool,
    started: Started,
    daemon: Option<String>,
}

impl Words {
    #[cfg_attr(not(any(target_os = "macos", target_os = "linux")), allow(dead_code))]
    fn new(command: Vec<String>, environment: impl Iterator<Item = String>) -> Self {
        let mut words = Self { command, ..Self::default() };
        for entry in environment {
            words.has_environment |= !entry.is_empty();
            match entry.split_once('=') {
                Some(("NB_CODE_INTERNAL_URL", address)) => words.daemon = Some(address.into()),
                Some((name, value)) => words.started.read(name, value),
                None => {}
            }
        }
        words
    }

    /// The program and the file it runs, such as `node film.mjs`. The rest could hold a password.
    fn name(&self) -> String {
        let file = |path: &String| path.rsplit('/').next().unwrap_or_default().to_string();
        let program = self.command.first().map(file).unwrap_or_default();
        let is_a_file = |word: &&String| word.len() < 200 && !word.starts_with('-') && !word.contains([' ', '=', '@', ':', '\n']);
        match self.command.get(1).filter(is_a_file).map(file) {
            Some(script) if script.contains('.') => format!("{program} {script}"),
            _ => program,
        }
    }
}

/// Everyone that a program works for: what each program above it was started with and what is remembered about it, and last its
/// own. It can write what it likes into its own environment, but not into that of the ones above.
pub(crate) fn works_for(pid: i32) -> Vec<Started> {
    let me = std::process::id() as i32;
    if pid == me {
        return Vec::new();
    }
    let own = std::env::var("NB_CODE_INTERNAL_URL").ok();
    // Chats of another NB Code that runs this one, such as one under development, mean nothing here.
    let is_ours = |words: &Words| words.daemon.is_none() || own.is_none() || words.daemon == own;
    let tree = Tree::new(system::programs());
    let line: Vec<i32> = std::iter::once(pid).chain(tree.above(pid, me)).collect();
    let told = |&pid: &i32| {
        let words = system::words_of(pid).filter(is_ours).map(|words| words.started);
        nb_core::started::known(pid).into_iter().chain(words)
    };
    let mut all: Vec<Started> = line.iter().rev().flat_map(told).filter(|started| !started.is_unknown()).collect();
    all.dedup();
    all
}

/// What this program takes, with everything it started.
pub(crate) fn memory_of(pid: i32) -> u64 {
    Tree::new(system::programs()).task(pid).memory
}

/// Looks for as long as the app runs, on a thread of its own: when memory is short, everything else waits.
pub fn spawn(state: Arc<AppState>) {
    let Some(all_memory) = nb_core::all_memory() else { return };
    let (tell, mut ended) = tokio::sync::mpsc::unbounded_channel();
    let me = std::process::id() as i32;
    let address = std::env::var("NB_CODE_INTERNAL_URL").unwrap_or_default();
    let watch = move || {
        let mut looks = Looks::default();
        loop {
            std::thread::sleep(LOOK_EVERY);
            if !looks.reads_all(system::is_short(), system::taken(), all_memory) {
                continue;
            }
            if let Some(one) = look(me, &address, all_memory, looks.is_short()) {
                tracing::warn!("ended {} of {:?}: it took {}", one.what, one.thread, size(one.memory));
                let _ = tell.send(one);
                looks.short = 0;
                std::thread::sleep(AFTER_ENDING);
            }
        }
    };
    if let Err(error) = std::thread::Builder::new().name("memory-guard".into()).spawn(watch) {
        tracing::warn!("nothing watches how much memory agents take: {error}");
    }
    tokio::spawn(async move {
        while let Some(one) = ended.recv().await {
            say(&state, &one);
        }
    });
}

fn size(bytes: u64) -> String {
    format!("{} GB", (bytes as f64 / (1u64 << 30) as f64).round().max(1.0))
}

/// Tells the agent, so that it doesn't start the same again, and the person.
pub(crate) fn say(state: &Arc<AppState>, one: &Ended) {
    let helper = one.lane.as_ref().and_then(|id| state.store.get_lane(id).ok().flatten());
    let of_helper = helper.map(|lane| format!(", which the helper “{}” had started", lane.title)).unwrap_or_default();
    let line = format!("NB Code ended {}{of_helper}. It took {} of memory.", one.what, size(one.memory));
    crate::pty::note(&one.below, &line);
    let Some(thread) = one.thread.as_ref().and_then(|id| state.store.get_thread(id).ok().flatten()) else { return };
    let details = json!({ "kind": KIND });
    let explained = format!(
        "[System: {line} The computer was about to run out, which stops everything on it. Don't start it the same way again: \
         find out what takes the memory first, and try the fix on something small.]"
    );
    // One that can't read while it works would otherwise be stopped for it, or start another reply.
    let hears = state.get_run_steering(&thread.id).is_some_and(|run| run.supports_live_inject)
        && !crate::api::runs_on_an_old_codex(state, &thread.id);
    let told = hears
        && state.store.get_active_epoch(&thread.project_id).is_ok_and(|epoch| {
            let message = TimelineItem {
                id: new_id("msg"),
                project_id: thread.project_id.clone(),
                epoch_id: epoch.id,
                thread_id: Some(thread.id.clone()),
                lane_id: None,
                role: "user".into(),
                content: line.clone(),
                metadata_json: details.to_string(),
                tokens_in: 0,
                tokens_out: 0,
                cached_tokens: 0,
                provider_id: None,
                model: None,
                node: None,
                latency_ms: None,
                created_at: Utc::now(),
            };
            let told = state.push_note(&thread.id, &message, explained.clone());
            if told {
                state.emit_ws_event(&thread.id, &thread.project_id, json!({ "type": "steer_queued", "message": message }));
            }
            told
        });
    if !told {
        state.say(&thread.id, &line, details);
        state.tell_later(&thread.id, explained);
    }
    let news = json!({ "type": "watched", "title": "A program was using up the memory", "text": line });
    state.emit_ws_event(&thread.id, &thread.project_id, news);
}

#[cfg(target_os = "macos")]
mod system {
    use super::{Program, Words};
    use std::ffi::CStr;
    use std::ptr::null_mut;

    /// `PROC_PIDT_SHORTBSDINFO`, whose second number is the parent.
    const SHORT_INFO: i32 = 13;
    const ALL: u32 = 1;

    pub fn force_kill(pid: i32) {
        // SAFETY: sends a signal and touches no memory. No other program is started for it, because there is no room for one.
        unsafe { libc::kill(pid, libc::SIGKILL) };
    }

    pub fn programs() -> Vec<Program> {
        // SAFETY: asks for the size only.
        let room = unsafe { libc::proc_listpids(ALL, 0, null_mut(), 0) }.max(0) as usize / size_of::<i32>() + 64;
        let mut pids = vec![0i32; room];
        // SAFETY: the size is that of the buffer.
        let filled = unsafe { libc::proc_listpids(ALL, 0, pids.as_mut_ptr().cast(), (room * size_of::<i32>()) as i32) };
        pids.truncate(filled.max(0) as usize / size_of::<i32>());
        pids.into_iter().filter(|&pid| pid > 0).filter_map(|pid| Some(Program { pid, parent: parent(pid)?, memory: memory(pid) })).collect()
    }

    fn parent(pid: i32) -> Option<i32> {
        let mut info = [0u32; 16];
        let size = size_of::<[u32; 16]>() as i32;
        // SAFETY: `size` is the length of `info`.
        let read = unsafe { libc::proc_pidinfo(pid, SHORT_INFO, 0, info.as_mut_ptr().cast(), size) };
        (read == size).then_some(info[1] as i32)
    }

    /// What the Activity Monitor shows. Nothing for the programs of other users.
    fn memory(pid: i32) -> u64 {
        // SAFETY: only numbers, for which zero is a value, and the version asked for is the one of the buffer.
        unsafe {
            let mut usage: libc::rusage_info_v2 = std::mem::zeroed();
            let read = libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V2, (&raw mut usage).cast());
            if read == 0 { usage.ri_phys_footprint } else { 0 }
        }
    }

    fn number<T: Default>(name: &CStr) -> Option<T> {
        let (mut value, mut size) = (T::default(), size_of::<T>());
        // SAFETY: `size` is the length of `value`.
        let read = unsafe { libc::sysctlbyname(name.as_ptr(), (&raw mut value).cast(), &mut size, null_mut(), 0) };
        (read == 0 && size == size_of::<T>()).then_some(value)
    }

    /// 1 is normal, 2 a warning, 4 critical: the system starts to end programs itself, and not the right ones.
    pub fn is_short() -> bool {
        number::<u32>(c"kern.memorystatus_vm_pressure_level").is_some_and(|level| level >= 4)
    }

    /// All that is neither free nor a file, and what is compressed or swapped out at its full size, because `memory`
    /// counts it so. `host_statistics64` has these numbers too, but they can be a second old there. Nothing before
    /// macOS 15.
    pub fn taken() -> Option<u64> {
        let pages = |name| number::<u32>(name).map(u64::from);
        let page = pages(c"vm.pagesize")?;
        let left = pages(c"vm.page_free_count")? + pages(c"vm.page_pageable_external_count")?;
        // Last: what is compressed in between then counts twice, and not never.
        let compressed = pages(c"vm.compressor_segment_pages_compressed")?;
        Some(nb_core::all_memory()?.saturating_sub(left * page) + compressed * page)
    }

    /// Nothing for programs that are gone, belong to someone else or are protected.
    pub fn words_of(pid: i32) -> Option<Words> {
        let mut size = number::<i32>(c"kern.argmax")? as usize;
        let mut buffer = vec![0u8; size];
        let mut name = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
        // SAFETY: `size` is the length of the buffer.
        let read = unsafe { libc::sysctl(name.as_mut_ptr(), 3, buffer.as_mut_ptr().cast(), &mut size, null_mut(), 0) };
        if read != 0 {
            return None;
        }
        parse(buffer.get(..size)?)
    }

    /// How many words, the program's path with zeros up to the next one, the words, then its environment.
    pub fn parse(bytes: &[u8]) -> Option<Words> {
        let (count, rest) = bytes.split_first_chunk::<4>()?;
        let count = i32::from_ne_bytes(*count).max(0) as usize;
        let path = rest.iter().position(|&byte| byte == 0)?;
        let start = path + rest[path..].iter().position(|&byte| byte != 0)?;
        let mut words = rest[start..].split(|&byte| byte == 0).map(|word| String::from_utf8_lossy(word).into_owned());
        let command = words.by_ref().take(count).collect();
        Some(Words::new(command, words))
    }
}

#[cfg(target_os = "linux")]
mod system {
    use super::{Program, Words};
    use std::collections::HashSet;
    use std::fs::{read, read_dir, read_to_string};

    pub fn force_kill(pid: i32) {
        // SAFETY: sends a signal and touches no memory. No other program is started for it, because there is no room for one.
        unsafe { libc::kill(pid, libc::SIGKILL) };
    }

    pub fn programs() -> Vec<Program> {
        let entries = read_dir("/proc").into_iter().flatten().flatten();
        let pids = entries.filter_map(|entry| entry.file_name().to_str()?.parse().ok());
        // What is left alone goes to the first program, or to the systemd that serves this user.
        let mut takes_over = HashSet::new();
        let mut all: Vec<Program> = pids
            .filter_map(|pid: i32| {
                let status = read_to_string(format!("/proc/{pid}/status")).ok()?;
                if field(&status, "Name") == Some("systemd") {
                    takes_over.insert(pid);
                }
                // Without the files it has open, which the system can drop at any time.
                let own = kilobytes(&status, "RssAnon").or(kilobytes(&status, "VmRSS")).unwrap_or(0);
                let memory = own + kilobytes(&status, "VmSwap").unwrap_or(0);
                Some(Program { pid, parent: field(&status, "PPid")?.parse().ok()?, memory })
            })
            .collect();
        for program in all.iter_mut().filter(|program| takes_over.contains(&program.parent)) {
            program.parent = 1;
        }
        all
    }

    fn field<'a>(text: &'a str, name: &str) -> Option<&'a str> {
        text.lines().find_map(|line| Some(line.strip_prefix(name)?.strip_prefix(':')?.trim()))
    }

    fn kilobytes(text: &str, name: &str) -> Option<u64> {
        Some(field(text, name)?.split(' ').next()?.parse::<u64>().ok()? * 1024)
    }

    pub fn is_short() -> bool {
        let Ok(info) = read_to_string("/proc/meminfo") else { return false };
        let (all, free) = (kilobytes(&info, "MemTotal"), kilobytes(&info, "MemAvailable"));
        all.zip(free).is_some_and(|(all, free)| free < all / 20)
    }

    /// `AnonPages` are the pages of `RssAnon`, each counted once. Not `MemAvailable`: it takes pages for free that a
    /// program gave back with `MADV_FREE` and that `RssAnon` still has.
    pub fn taken() -> Option<u64> {
        let info = read_to_string("/proc/meminfo").ok()?;
        let swapped = kilobytes(&info, "SwapTotal")?.saturating_sub(kilobytes(&info, "SwapFree")?);
        Some(kilobytes(&info, "AnonPages")? + swapped)
    }

    pub fn words_of(pid: i32) -> Option<Words> {
        let list = |name: &str| {
            let bytes = read(format!("/proc/{pid}/{name}")).ok()?;
            Some(bytes.split(|&byte| byte == 0).map(|word| String::from_utf8_lossy(word).into_owned()).collect::<Vec<_>>())
        };
        Some(Words::new(list("cmdline")?, list("environ")?.into_iter()))
    }
}

/// Nothing is ended here, because no program is ever listed.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
mod system {
    use super::{Program, Words};

    pub fn force_kill(_: i32) {}

    pub fn programs() -> Vec<Program> {
        Vec::new()
    }

    pub fn is_short() -> bool {
        false
    }

    pub fn taken() -> Option<u64> {
        None
    }

    pub fn words_of(_: i32) -> Option<Words> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::io::Read;
    #[cfg(unix)]
    use std::process::{Command, Stdio};

    const GB: u64 = 1 << 30;

    /// The daemon is 10. Agent 20 has a shell that runs a film script with a browser, and agent 30 a compiler.
    fn tree(browser: u64, compiler: u64, detached: u64) -> Tree {
        let program = |pid, parent, memory| Program { pid, parent, memory };
        Tree::new(vec![
            program(1, 0, 0),
            program(10, 1, GB),
            program(20, 10, GB),
            program(21, 20, 0),
            program(22, 21, 0),
            program(23, 22, GB),
            program(24, 23, browser),
            program(30, 10, GB),
            program(31, 30, compiler),
            program(40, 1, 0),
            program(41, 40, GB),
            program(42, 40, detached),
            program(50, 1, 60 * GB),
        ])
    }

    fn ended(tree: &Tree, is_short: bool) -> Option<Vec<i32>> {
        too_large(tree.tasks(10, &[], |task| task.pids[0] == 40, 12 * GB), 48 * GB, is_short).map(|task| task.pids)
    }

    #[test]
    fn the_command_that_takes_the_most_ends_whole() {
        assert_eq!(ended(&tree(208 * GB, 20 * GB, 0), false), Some(vec![21, 22, 23, 24]), "with the browser, or it starts the leak again");
        assert_eq!(ended(&tree(20 * GB, 14 * GB, 0), true), Some(vec![21, 22, 23, 24]));
        assert_eq!(ended(&tree(2 * GB, 14 * GB, 0), true), Some(vec![31]));
    }

    #[test]
    fn large_work_goes_on_while_there_is_room() {
        assert_eq!(ended(&tree(20 * GB, 14 * GB, 0), false), None);
        assert_eq!(ended(&tree(2 * GB, 4 * GB, 0), true), None, "someone else's program 50 takes it, which is not ours to end");
    }

    #[test]
    fn what_left_its_agent_counts_too() {
        assert_eq!(ended(&tree(2 * GB, 4 * GB, 40 * GB), false), Some(vec![42]), "the server above it and its other work go on");
    }

    #[test]
    fn what_the_person_runs_ends_only_when_no_memory_is_left() {
        let tree = tree(2 * GB, 40 * GB, 0);
        let ended = |is_short| too_large(tree.tasks(10, &[30], |_| false, 12 * GB), 48 * GB, is_short).map(|task| task.pids);
        assert_eq!((ended(false), ended(true)), (None, Some(vec![31])));
    }

    #[test]
    fn as_the_first_program_of_a_container_nothing_counts_twice() {
        let program = |pid, parent, memory| Program { pid, parent, memory };
        let tree = Tree::new(vec![program(1, 0, GB), program(20, 1, GB), program(21, 20, 40 * GB)]);
        assert_eq!(tree.tasks(1, &[], |_| true, 0).iter().map(|task| task.pids[0]).collect::<Vec<_>>(), [21, 20]);
    }

    #[test]
    fn every_program_is_read_only_when_one_could_be_too_large() {
        let mut looks = Looks::default();
        let mut reads = |is_short, taken| (0..60).filter(|_| looks.reads_all(is_short, taken, 48 * GB)).count();
        assert_eq!(reads(false, Some(36 * GB - 1)), 2, "nothing can be over the limit, but forks that share can look like it");
        assert_eq!(reads(false, Some(36 * GB)), 60, "from the first look on, because one command could hold it all");
        assert_eq!(reads(false, None), 60, "this system does not say");
        assert_eq!(reads(true, Some(20 * GB)), 59, "memory counts as short from the second time on");
    }

    #[test]
    fn what_another_nb_code_started_is_left_alone() {
        let tree = tree(2 * GB, 4 * GB, 40 * GB);
        assert_eq!(too_large(tree.tasks(10, &[], |_| false, 12 * GB), 48 * GB, true), None);
        let started = |entries: [&str; 3]| Words::new(vec!["node".into()], entries.map(String::from).into_iter());
        let words = started(["PATH=/bin", "NB_CODE_INTERNAL_URL=http://127.0.0.1:9600", "NB_CODE_THREAD_ID=thr_1"]);
        assert_eq!((words.daemon.as_deref(), words.started.thread.as_deref()), (Some("http://127.0.0.1:9600"), Some("thr_1")));
    }

    #[test]
    fn a_name_says_which_command_it_was_and_no_secret() {
        let name = |words: &[&str]| Words::new(words.iter().map(|word| word.to_string()).collect(), std::iter::empty()).name();
        assert_eq!(name(&["node", "qa/clip/film.mjs", "130"]), "node film.mjs");
        assert_eq!(name(&["/usr/bin/curl", "https://me:secret@example.com/a.zip"]), "curl");
        assert_eq!(name(&["/Applications/Google Chrome.app/Contents/MacOS/Google Chrome", "--headless=new"]), "Google Chrome");
        assert_eq!(name(&["psql", "secret"]), "psql");
    }

    /// Not a test: the program that the next one starts.
    #[test]
    #[ignore = "takes much memory on purpose"]
    fn grows() {
        let much = vec![7u8; 700 << 20];
        std::thread::sleep(Duration::from_secs(60));
        drop(std::hint::black_box(much));
    }

    /// The real thing with small numbers: this test is the daemon, a shell the agent, and `grows` its command.
    #[cfg(unix)]
    #[test]
    fn a_real_program_that_grows_is_ended_and_its_agent_goes_on() {
        let grows = "\"$0\" memory_guard::tests::grows --exact --ignored > /dev/null; echo \"ended with $?\"";
        let mut agent = Command::new("/bin/sh")
            .args(["-c", grows])
            .arg(std::env::current_exe().unwrap())
            .env("NB_CODE_THREAD_ID", "thr_test")
            .env("NB_CODE_INTERNAL_URL", "http://this.test")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let me = std::process::id() as i32;
        let whole = || Tree::new(system::programs()).task(agent.id() as i32);
        assert!((0..100).any(|_| {
            std::thread::sleep(Duration::from_millis(20));
            is_from("http://this.test", &whole())
        }));
        assert!(!is_from("http://other.test", &whole()));
        assert!((0..300).any(|_| {
            std::thread::sleep(Duration::from_millis(50));
            whole().memory >= 600 << 20
        }));
        let taken = system::taken();
        assert!(taken.is_some() || cfg!(target_os = "macos"), "macOS says it since version 15");
        assert!(taken.is_none_or(|taken| taken >= whole().memory), "or a look would miss it: {taken:?}");
        let found = (0..300).find_map(|_| {
            std::thread::sleep(Duration::from_millis(50));
            look(me, "no other program has this address", 800 << 20, false)
        });
        let ended = found.expect("it was too large");
        assert_eq!(ended.thread.as_deref(), Some("thr_test"));
        assert!(ended.what.starts_with("nbd"), "{}", ended.what);
        assert!(ended.memory >= 600 << 20, "{}", ended.memory);
        assert_eq!(ended.below.last(), Some(&(agent.id() as i32)));
        let mut said = String::new();
        agent.stdout.take().unwrap().read_to_string(&mut said).unwrap();
        assert_eq!(said, "ended with 137\n");
        agent.wait().unwrap();
    }

    #[test]
    fn the_agent_above_a_command_is_found() {
        assert_eq!(tree(0, 0, 0).above(24, 10).collect::<Vec<_>>(), [23, 22, 21, 20]);
    }
}
