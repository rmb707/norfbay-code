//! Adaptive resource governor that prevents the host computer from overloading even when
//! 200+ concurrent chats and 2,000+ subagents are active simultaneously.
//!
//! Separates logical concurrency (all 200 chats + 2,000 subagents tracked and queued cleanly)
//! from heavy OS execution concurrency (local CLI binaries, git commands, and compiler/test builds),
//! dynamically adjusting admission limits from live memory pressure and CPU load average.

use serde::Serialize;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;
use tokio::sync::Notify;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Pressure {
    Normal = 0,
    Elevated = 1,
    High = 2,
    Critical = 3,
}

impl Pressure {
    fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::Normal,
            1 => Self::Elevated,
            2 => Self::High,
            _ => Self::Critical,
        }
    }
}

/// Real execution cost class of an agent turn.
///
/// Separates heavyweight standalone OS binaries (50–300 MB each) from lightweight multiplexed
/// sessions sharing an already-running process (`codex app-server` / ACP pool, ~0.6–2 MB/turn)
/// and NB Code's own async HTTP/SSE loop (~30–100 KB/turn), so an 8 GB machine never spawns 200
/// standalone agent binaries yet still streams 200 chats + 2,000 subagents concurrently.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnCost {
    /// Spawning a brand-new standalone OS agent program (e.g. standalone Claude Code / Codex / ACP).
    NewProcess,
    /// Running a session/turn inside an already-running shared agent program (pooled Codex / ACP), or one on another computer,
    /// of which only the way there is here.
    SharedProcess,
    /// Running a turn inside NB Code's own async HTTP/SSE loop (`OpenAiCompat` / `AnthropicApi`).
    InProcessLoop,
}

#[derive(Debug, Clone, Serialize)]
pub struct GovernorSnapshot {
    pub pressure: Pressure,
    pub mem_used_pct: u8,
    pub load_per_core_pct: u16,
    pub cpu_cores: usize,
    pub ram_gb: u64,
    /// Active standalone heavy OS processes (new-process permits).
    pub active_heavy_cli: usize,
    pub queued_heavy_cli: usize,
    pub heavy_cli_limit: usize,
    /// Programs that many turns share.
    pub active_shared_programs: usize,
    pub queued_shared_programs: usize,
    pub shared_program_limit: usize,
    /// Active lightweight turns multiplexed inside shared external processes (Codex/ACP pools).
    pub active_shared_turns: usize,
    pub queued_shared_turns: usize,
    pub shared_turn_limit: usize,
    /// Active lightweight turns running in NB Code's own async HTTP/SSE loop (also exposed as `*_api_turns`).
    pub active_in_process_turns: usize,
    pub queued_in_process_turns: usize,
    pub in_process_turn_limit: usize,
    pub active_api_turns: usize,
    pub queued_api_turns: usize,
    pub api_turn_limit: usize,
    pub active_git_ops: usize,
    pub git_op_limit: usize,
    pub active_builds: usize,
    pub build_limit: usize,
}

struct Gate {
    active: AtomicUsize,
    queued: AtomicUsize,
    queued_interactive: AtomicUsize,
    /// How many of `active` are held by background turns.
    background: AtomicUsize,
    notify: Notify,
    tracks_idle_trim: bool,
    /// Background turns get a few places here that chats can't take.
    keeps_places: bool,
}

impl Gate {
    const fn new(tracks_idle_trim: bool) -> Self {
        Self {
            active: AtomicUsize::new(0),
            queued: AtomicUsize::new(0),
            queued_interactive: AtomicUsize::new(0),
            background: AtomicUsize::new(0),
            notify: Notify::const_new(),
            tracks_idle_trim,
            keeps_places: false,
        }
    }

    const fn keeping_places(mut self) -> Self {
        self.keeps_places = true;
        self
    }

    async fn acquire_with_owner(&'static self, is_interactive: bool, limit_fn: fn(bool) -> usize, owner_key: Option<String>) -> GatePermit {
        // Fast path: try immediate admission without incrementing queue counters when headroom exists.
        if self.try_claim(is_interactive, limit_fn) {
            return GatePermit::new(self, is_interactive, owner_key);
        }
        self.queued.fetch_add(1, Ordering::AcqRel);
        if is_interactive {
            self.queued_interactive.fetch_add(1, Ordering::AcqRel);
        }
        struct QueueGuard {
            gate: &'static Gate,
            interactive: bool,
        }
        impl Drop for QueueGuard {
            fn drop(&mut self) {
                self.gate.queued.fetch_sub(1, Ordering::AcqRel);
                if self.interactive {
                    self.gate.queued_interactive.fetch_sub(1, Ordering::AcqRel);
                }
            }
        }
        let _qguard = QueueGuard { gate: self, interactive: is_interactive };
        loop {
            let notified = self.notify.notified();
            if self.try_claim(is_interactive, limit_fn) {
                return GatePermit::new(self, is_interactive, owner_key);
            }
            // Wake either when a slot frees or on periodic pressure re-evaluation.
            let _ = tokio::time::timeout(Duration::from_millis(250), notified).await;
        }
    }

    async fn acquire(&'static self, is_interactive: bool, limit_fn: fn(bool) -> usize) -> GatePermit {
        self.acquire_with_owner(is_interactive, limit_fn, None).await
    }

    fn try_claim(&self, is_interactive: bool, limit_fn: fn(bool) -> usize) -> bool {
        if !(self.try_claim_kept(is_interactive, limit_fn) || self.try_claim_free(is_interactive, limit_fn)) {
            return false;
        }
        if self.tracks_idle_trim {
            let started = BURST_TURNS.fetch_add(1, Ordering::Relaxed) + 1;
            if started >= IDLE_TRIM_MIN_BURST {
                IDLE_TRIM_ARMED.store(true, Ordering::Release);
            }
        }
        true
    }

    /// Takes one of the places for programs that chats can't take. Neither what is open in chats nor who waits there counts.
    fn try_claim_kept(&self, is_interactive: bool, limit_fn: fn(bool) -> usize) -> bool {
        if is_interactive || !self.keeps_places {
            return false;
        }
        let kept = kept_for_background(limit_fn(false));
        let mut held = self.background.load(Ordering::Acquire);
        while held < kept {
            match self.background.compare_exchange_weak(held, held + 1, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => {
                    self.active.fetch_add(1, Ordering::AcqRel);
                    return true;
                }
                Err(actual) => held = actual,
            }
        }
        false
    }

    fn try_claim_free(&self, is_interactive: bool, limit_fn: fn(bool) -> usize) -> bool {
        // Yield non-interactive subagents if an interactive user chat is waiting for a slot.
        if !is_interactive && self.queued_interactive.load(Ordering::Acquire) > 0 {
            return false;
        }
        let limit = limit_fn(is_interactive);
        if limit == 0 {
            return false;
        }
        let mut cur = self.active.load(Ordering::Acquire);
        loop {
            if cur >= limit {
                return false;
            }
            match self.active.compare_exchange_weak(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => {
                    if !is_interactive {
                        self.background.fetch_add(1, Ordering::AcqRel);
                    }
                    return true;
                }
                Err(actual) => cur = actual,
            }
        }
    }

    fn claim_unconditional(&'static self) -> GatePermit {
        self.active.fetch_add(1, Ordering::AcqRel);
        if self.tracks_idle_trim {
            let started = BURST_TURNS.fetch_add(1, Ordering::Relaxed) + 1;
            if started >= IDLE_TRIM_MIN_BURST {
                IDLE_TRIM_ARMED.store(true, Ordering::Release);
            }
        }
        GatePermit { gate: self, is_background: false, owner_lease: None }
    }

    /// Counts a place as taken or free again, without asking whether there is one.
    fn count(&self, is_background: bool, taken: bool) {
        let add = |count: &AtomicUsize| if taken { count.fetch_add(1, Ordering::AcqRel) } else { count.fetch_sub(1, Ordering::AcqRel) };
        add(&self.active);
        if is_background {
            add(&self.background);
        }
    }

    fn release(&self, is_background: bool) {
        self.count(is_background, false);
        self.notify.notify_waiters();
        self.maybe_schedule_idle_relief();
    }

    fn maybe_schedule_idle_relief(&self) {
        if self.tracks_idle_trim && total_active_turns() == 0 && IDLE_TRIM_ARMED.swap(false, Ordering::AcqRel) {
            BURST_TURNS.store(0, Ordering::Relaxed);
            schedule_idle_memory_relief();
        }
    }
}

enum OwnerLeaseKind {
    /// Direct standalone `NewProcess` permit held on `HEAVY_CLI`.
    Direct { is_background: bool },
    /// Permit held on `API_TURNS`. It is kept while waiting for helpers.
    InProcess,
    /// Turn multiplexed onto a shared per-group server bucket in `SHARED_GROUPS`.
    SharedGroup { group: String },
}

struct OwnerLease {
    lease_id: u64,
    kind: OwnerLeaseKind,
    yielded: bool,
}

static OWNER_LEASE_SEQ: AtomicU64 = AtomicU64::new(1);
/// Lock order when both maps are touched: always `ACTIVE_OWNER_LEASES` -> `SHARED_GROUPS`.
static ACTIVE_OWNER_LEASES: LazyLock<Mutex<HashMap<String, Vec<OwnerLease>>>> = LazyLock::new(Mutex::default);

/// Canonical governor owner key for a turn (lane takes precedence over parent thread).
pub fn owner_key(lane_id: Option<&str>, thread_id: Option<&str>) -> Option<String> {
    if let Some(lid) = lane_id.filter(|s| !s.is_empty()) {
        Some(format!("lane:{lid}"))
    } else {
        thread_id.filter(|s| !s.is_empty()).map(|tid| format!("thread:{tid}"))
    }
}

/// RAII guard that temporarily yields a waiting chat's or lead helper's `NewProcess` (or shared-group
/// server) permit while it waits in `wait_subagents` / `/api/lanes/wait` / `/api/threads/{id}/wait`,
/// waking children/workers immediately so L waiting leads never deadlock against a limit of L.
/// Re-claims the slot without waiting when the wait finishes (may momentarily exceed the limit).
pub struct HelperWaitYield {
    owner_key: String,
    lease_id: u64,
}

impl Drop for HelperWaitYield {
    fn drop(&mut self) {
        let mut map = ACTIVE_OWNER_LEASES.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(leases) = map.get_mut(&self.owner_key)
            && let Some(lease) = leases.iter_mut().find(|l| l.lease_id == self.lease_id && l.yielded)
        {
            lease.yielded = false;
            match &lease.kind {
                OwnerLeaseKind::Direct { is_background } => {
                    // Re-claim WHILE holding `ACTIVE_OWNER_LEASES` so a concurrent `GatePermit::drop`
                    // cannot observe `yielded == false` before `HEAVY_CLI.active` is incremented.
                    HEAVY_CLI.count(*is_background, true);
                }
                // It is never given up.
                OwnerLeaseKind::InProcess => {}
                OwnerLeaseKind::SharedGroup { group } => {
                    let mut groups = SHARED_GROUPS.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(bucket) = groups.get_mut(group) {
                        bucket.waiting_turns = bucket.waiting_turns.saturating_sub(1);
                        let needed = bucket.needed_servers();
                        while bucket.server_permits.len() < needed {
                            bucket.server_permits.push(SHARED_PROGRAMS.claim_unconditional());
                        }
                    }
                }
            }
        }
    }
}

/// Yields the `NewProcess` (or shared-group server) permit held by `owner_key` (if any) for the
/// duration of waiting on child helpers or worker threads.
pub fn yield_while_waiting_for_helpers(owner_key: &str) -> Option<HelperWaitYield> {
    let mut released_servers = Vec::new();
    let mut notify_heavy = false;
    let lease_id = {
        let mut map = ACTIVE_OWNER_LEASES.lock().unwrap_or_else(|e| e.into_inner());
        let leases = map.get_mut(owner_key)?;
        let lease = leases.iter_mut().rev().find(|l| !l.yielded && !matches!(l.kind, OwnerLeaseKind::InProcess))?;
        lease.yielded = true;
        match &lease.kind {
            OwnerLeaseKind::Direct { is_background } => {
                // Decrement WHILE holding `ACTIVE_OWNER_LEASES` so a concurrent `GatePermit::drop`
                // or `HelperWaitYield::drop` sees consistent `yielded` and `HEAVY_CLI.active`.
                HEAVY_CLI.count(*is_background, false);
                notify_heavy = true;
            }
            OwnerLeaseKind::InProcess => {}
            OwnerLeaseKind::SharedGroup { group } => {
                let mut groups = SHARED_GROUPS.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(bucket) = groups.get_mut(group) {
                    bucket.waiting_turns += 1;
                    released_servers = bucket.trim_excess_servers();
                }
            }
        }
        lease.lease_id
    };
    drop(released_servers);
    if notify_heavy {
        HEAVY_CLI.notify.notify_waiters();
    }
    Some(HelperWaitYield { owner_key: owner_key.to_string(), lease_id })
}

#[cfg(test)]
pub(crate) fn is_owner_yielded(owner_key: &str) -> bool {
    ACTIVE_OWNER_LEASES.lock().unwrap_or_else(|e| e.into_inner()).get(owner_key).is_some_and(|leases| leases.iter().any(|l| l.yielded))
}

#[cfg(test)]
pub(crate) fn force_new_process_limit_for_test(limit: usize) {
    TEST_NEW_PROCESS_LIMIT.store(limit, Ordering::Release);
    HEAVY_CLI.notify.notify_waiters();
    SHARED_PROGRAMS.notify.notify_waiters();
}

#[cfg(test)]
pub(crate) async fn lock_for_test() -> tokio::sync::MutexGuard<'static, ()> {
    tests::TEST_SERIAL.lock().await
}

/// Waits until the counts are what a test expects. Turns of tests that run beside it are counted too, and go away again: only what
/// is never given back stays.
#[cfg(test)]
pub(crate) async fn settles(what: &str, expected: impl Fn(&GovernorSnapshot) -> bool) {
    let started = std::time::Instant::now();
    while !expected(&snapshot()) {
        let holders: Vec<String> = ACTIVE_OWNER_LEASES.lock().unwrap_or_else(|e| e.into_inner()).keys().cloned().collect();
        assert!(started.elapsed() < Duration::from_secs(10), "{what}: {:?}, held by {holders:?}", snapshot());
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Installs the `nb-providers` wait hook so in-process `wait_subagents` calls yield `NewProcess` permits, and the one for helpers
/// that need a program of their own after all.
pub fn install_helper_wait_hook() {
    nb_providers::set_own_program_hook(Box::new(|lane_id| Box::pin(room_for_own_program(lane_id))));
    nb_providers::set_helper_wait_hook(Box::new(|lane_id, thread_id| {
        let key = owner_key(lane_id, thread_id)?;
        yield_while_waiting_for_helpers(&key).map(|guard| Box::new(guard) as Box<dyn Send + Sync>)
    }));
}

/// Whether this turn was counted as one of many in a program. Any other has room for its own already.
fn is_in_shared_group(owner_key: &str) -> bool {
    let leases = ACTIVE_OWNER_LEASES.lock().unwrap_or_else(|e| e.into_inner());
    leases.get(owner_key).is_some_and(|leases| leases.iter().any(|lease| matches!(lease.kind, OwnerLeaseKind::SharedGroup { .. })))
}

/// Whether this owner holds a place at the moment that a turn of this cost can run in: one for a program of its own, or one in
/// NB Code's own loop.
pub fn has_place(owner_key: &str, cost: TurnCost) -> bool {
    let fits = |kind: &OwnerLeaseKind| match cost {
        TurnCost::NewProcess => matches!(kind, OwnerLeaseKind::Direct { .. }),
        TurnCost::InProcessLoop => matches!(kind, OwnerLeaseKind::InProcess),
        TurnCost::SharedProcess => false,
    };
    let leases = ACTIVE_OWNER_LEASES.lock().unwrap_or_else(|e| e.into_inner());
    leases.get(owner_key).is_some_and(|leases| leases.iter().any(|l| !l.yielded && fits(&l.kind)))
}

/// Where a helper that was counted as one in a shared program waits before it starts a program of its own. `None` when it was
/// counted with one from the start.
async fn room_for_own_program(lane_id: String) -> Option<Box<dyn Send + Sync>> {
    let key = owner_key(Some(&lane_id), None)?;
    if !is_in_shared_group(&key) {
        return None;
    }
    Some(Box::new(acquire_new_process_for(false, Some(key)).await))
}

/// RAII execution permit; automatically releases the slot even if the owning task is aborted/cancelled.
pub struct GatePermit {
    gate: &'static Gate,
    is_background: bool,
    owner_lease: Option<(String, u64)>,
}

impl GatePermit {
    fn new(gate: &'static Gate, is_interactive: bool, owner_key: Option<String>) -> Self {
        let is_background = !is_interactive;
        let kind = if std::ptr::eq(gate, &HEAVY_CLI) {
            Some(OwnerLeaseKind::Direct { is_background })
        } else {
            std::ptr::eq(gate, &API_TURNS).then_some(OwnerLeaseKind::InProcess)
        };
        let owner_lease = if let Some(kind) = kind
            && let Some(key) = owner_key
        {
            let lease_id = OWNER_LEASE_SEQ.fetch_add(1, Ordering::Relaxed);
            ACTIVE_OWNER_LEASES.lock().unwrap_or_else(|e| e.into_inner()).entry(key.clone()).or_default().push(OwnerLease {
                lease_id,
                kind,
                yielded: false,
            });
            Some((key, lease_id))
        } else {
            None
        };
        Self { gate, is_background, owner_lease }
    }
}

impl Drop for GatePermit {
    fn drop(&mut self) {
        if let Some((key, lease_id)) = self.owner_lease.take() {
            {
                let mut map = ACTIVE_OWNER_LEASES.lock().unwrap_or_else(|e| e.into_inner());
                let mut was_yielded = false;
                if let Some(leases) = map.get_mut(&key) {
                    if let Some(pos) = leases.iter().position(|l| l.lease_id == lease_id) {
                        was_yielded = leases.remove(pos).yielded;
                    }
                    if leases.is_empty() {
                        map.remove(&key);
                    }
                }
                if !was_yielded {
                    // Decrement WHILE holding `ACTIVE_OWNER_LEASES` so a concurrent `HelperWaitYield::drop`
                    // cannot race between toggling `yielded` and updating `HEAVY_CLI.active`.
                    self.gate.count(self.is_background, false);
                }
            }
            self.gate.notify.notify_waiters();
            self.gate.maybe_schedule_idle_relief();
        } else {
            self.gate.release(self.is_background);
        }
    }
}

struct SharedGroupBucket {
    active_turns: usize,
    waiting_turns: usize,
    chats_per_server: usize,
    server_permits: Vec<GatePermit>,
}

impl SharedGroupBucket {
    fn needed_servers(&self) -> usize {
        self.active_turns.saturating_sub(self.waiting_turns).div_ceil(self.chats_per_server.max(1))
    }

    fn trim_excess_servers(&mut self) -> Vec<GatePermit> {
        let needed = self.needed_servers();
        let mut released = Vec::new();
        while self.server_permits.len() > needed {
            if let Some(p) = self.server_permits.pop() {
                released.push(p);
            }
        }
        released
    }
}

static SHARED_GROUPS: LazyLock<Mutex<HashMap<String, SharedGroupBucket>>> = LazyLock::new(Mutex::default);

fn release_shared_group_slot(group: &str, was_yielded: bool) {
    let mut released_servers = Vec::new();
    {
        let mut groups = SHARED_GROUPS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(bucket) = groups.get_mut(group) {
            bucket.active_turns = bucket.active_turns.saturating_sub(1);
            if was_yielded {
                bucket.waiting_turns = bucket.waiting_turns.saturating_sub(1);
            }
            released_servers = bucket.trim_excess_servers();
            if bucket.active_turns == 0 {
                released_servers.append(&mut bucket.server_permits);
                groups.remove(group);
            }
        }
    }
    // Drop the permits of the programs outside `SHARED_GROUPS` lock.
    drop(released_servers);
}

/// RAII permit for a turn multiplexed onto a shared per-group external server (e.g. Codex app-server pool).
/// Charges ONE permit of `SHARED_PROGRAMS` per `chats_per_server` non-waiting turns in the same group, plus ONE
/// lightweight `SharedProcess` permit for the turn itself.
pub struct SharedGroupTurnPermit {
    group: String,
    owner_lease: Option<(String, u64)>,
    _turn_permit: GatePermit,
}

impl Drop for SharedGroupTurnPermit {
    fn drop(&mut self) {
        let released_servers = {
            let mut map = ACTIVE_OWNER_LEASES.lock().unwrap_or_else(|e| e.into_inner());
            let was_yielded = if let Some((key, lease_id)) = self.owner_lease.take() {
                let mut yielded = false;
                if let Some(leases) = map.get_mut(&key) {
                    if let Some(pos) = leases.iter().position(|l| l.lease_id == lease_id) {
                        yielded = leases.remove(pos).yielded;
                    }
                    if leases.is_empty() {
                        map.remove(&key);
                    }
                }
                yielded
            } else {
                false
            };
            let mut groups = SHARED_GROUPS.lock().unwrap_or_else(|e| e.into_inner());
            let mut released = Vec::new();
            if let Some(bucket) = groups.get_mut(&self.group) {
                bucket.active_turns = bucket.active_turns.saturating_sub(1);
                if was_yielded {
                    bucket.waiting_turns = bucket.waiting_turns.saturating_sub(1);
                }
                released = bucket.trim_excess_servers();
                if bucket.active_turns == 0 {
                    released.append(&mut bucket.server_permits);
                    groups.remove(&self.group);
                }
            }
            released
        };
        drop(released_servers);
    }
}

/// Unified permit returned by turn admission: either a single gate permit or a shared-group permit.
pub enum TurnPermit {
    Single(#[allow(dead_code)] GatePermit),
    SharedGroup(#[allow(dead_code)] SharedGroupTurnPermit),
}

static HEAVY_CLI: Gate = Gate::new(true).keeping_places();
/// Programs that many turns share. They don't count as `HEAVY_CLI`: a helper that needs a program of its own after all then
/// never waits for the place that its own group holds.
static SHARED_PROGRAMS: Gate = Gate::new(true);
/// How many of them were open when the free memory was measured last.
static SHARED_PROGRAMS_AT_LOOK: AtomicUsize = AtomicUsize::new(0);
static SHARED_TURNS: Gate = Gate::new(true);
static API_TURNS: Gate = Gate::new(true);
static GIT_OPS: Gate = Gate::new(false);
static BUILD_VERIFY: Gate = Gate::new(false);

const IDLE_TRIM_MIN_BURST: usize = 16;
static BURST_TURNS: AtomicUsize = AtomicUsize::new(0);
static IDLE_TRIM_ARMED: AtomicBool = AtomicBool::new(false);

fn total_active_turns() -> usize {
    HEAVY_CLI.active.load(Ordering::Acquire) + SHARED_TURNS.active.load(Ordering::Acquire) + API_TURNS.active.load(Ordering::Acquire)
}

/// Returns unused freed heap pages back to the OS off the async worker threads, at most once per idle phase.
fn schedule_idle_memory_relief() {
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn_blocking(release_unused_heap_pages);
    }
}

fn release_unused_heap_pages() {
    #[cfg(target_env = "gnu")]
    {
        unsafe extern "C" {
            fn malloc_trim(pad: usize) -> std::ffi::c_int;
        }
        // SAFETY: GNU libc `malloc_trim(0)` is thread-safe and returns freed pages to the OS.
        unsafe {
            let _ = malloc_trim(0);
        }
    }
    #[cfg(target_os = "macos")]
    {
        unsafe extern "C" {
            fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
        }
        // SAFETY: Passing NULL relieves all default malloc zones; goal=0 purges free magazines safely.
        unsafe {
            let _ = malloc_zone_pressure_relief(std::ptr::null_mut(), 0);
        }
    }
}

static PRESSURE: AtomicU8 = AtomicU8::new(0);
static MEM_USED_PCT: AtomicU8 = AtomicU8::new(0);
static FREE_MEM_BYTES: AtomicU64 = AtomicU64::new(0);
static LOAD_PER_CORE_PCT: AtomicUsize = AtomicUsize::new(0);
#[cfg(test)]
static TEST_NEW_PROCESS_LIMIT: AtomicUsize = AtomicUsize::new(0);

static MACHINE_CORES: LazyLock<usize> = LazyLock::new(|| std::thread::available_parallelism().map(|n| n.get()).unwrap_or(8).max(2));
static MACHINE_RAM_BYTES: LazyLock<u64> = LazyLock::new(|| nb_core::all_memory().unwrap_or(16 * (1u64 << 30)).max(4 * (1u64 << 30)));
static MACHINE_RAM_GB: LazyLock<u64> = LazyLock::new(|| (*MACHINE_RAM_BYTES >> 30).max(4));

/// Per-turn memory budgets used to derive lightweight turn limits from measured free RAM.
const IN_PROCESS_TURN_BYTES: u64 = 512 * 1024;
const SHARED_TURN_BYTES: u64 = 1024 * 1024;
/// What a shared program may come to take. Claude Code with 50 helpers takes 65 MB on a Mac, and five times as much when each
/// of them has read a lot.
const SHARED_PROGRAM_BYTES: u64 = 256 * 1024 * 1024;
const MOST_SHARED_PROGRAMS: usize = 64;
const GIB: u64 = 1u64 << 30;

pub fn current_pressure() -> Pressure {
    Pressure::from_u8(PRESSURE.load(Ordering::Relaxed))
}

fn measured_free_bytes() -> u64 {
    let sampled = FREE_MEM_BYTES.load(Ordering::Relaxed);
    if sampled > 0 { sampled } else { (*MACHINE_RAM_BYTES * 60) / 100 }
}

/// Pure OS pressure classification: uses ONLY what the OS itself reports (`kern.memorystatus_vm_pressure_level`
/// on macOS, `MemAvailable`-derived pressure on Linux). Never uses compressed/uncompressed `taken()` and never
/// lets CPU load mark memory pressure elevated or critical.
pub fn pressure_from_os(vm_pressure_level: u32, free_bytes: Option<u64>, all_bytes: u64) -> Pressure {
    if vm_pressure_level >= 4 {
        return Pressure::Critical;
    }
    if vm_pressure_level >= 2 {
        return Pressure::Elevated;
    }
    if vm_pressure_level == 1 {
        return Pressure::Normal;
    }
    if let Some(free) = free_bytes
        && all_bytes > 0
    {
        if free < all_bytes / 20 {
            return Pressure::Critical;
        }
        if free < all_bytes * 15 / 100 {
            return Pressure::Elevated;
        }
    }
    Pressure::Normal
}

/// Standalone OS agent-process limit sized by host RAM & cores.
/// - Interactive chats are unlimited at `Normal` pressure (matching 0.15.6) and keep at least 4 slots
///   under `Elevated`/`High`/`Critical`.
/// - Background helpers are bounded by RAM/cores. `kept_for_background` of them get a slot also when chats have taken all, at least
///   1 even at `Critical`, so work never stalls forever.
/// - CPU load NEVER limits chats or helpers.
fn new_process_limit_for(ram_gb: u64, cores: usize, pressure: Pressure, is_interactive: bool) -> usize {
    let base = ((ram_gb as usize) / 2).clamp(4, 28).min((cores * 2).clamp(4, 28));
    if is_interactive {
        return match pressure {
            Pressure::Normal => usize::MAX,
            Pressure::Elevated => base.max(4),
            Pressure::High | Pressure::Critical => 4,
        };
    }
    match pressure {
        Pressure::Normal => base,
        Pressure::Elevated => (base / 2).max(2),
        Pressure::High => (base / 4).max(1),
        Pressure::Critical => 1,
    }
}

/// How many places for programs of their own helpers always have, however many chats are open, out of the `limit` for them.
/// Chats have no limit at `Normal` pressure, so without these the helpers behind them would not get on for as long as those run.
fn kept_for_background(limit: usize) -> usize {
    (limit / 4).max(1)
}

/// What agents may take of the free memory. The rest is for everything else on the computer.
fn headroom(free_bytes: u64, all_bytes: u64) -> u64 {
    free_bytes.saturating_sub((all_bytes / 5).clamp(GIB, 4 * GIB))
}

/// How many programs may be open that many helpers share. Each has room for dozens, so the free memory decides and not only
/// the size of the computer. `open_at_look` were there when it was measured: what has started since doesn't show in it yet.
fn shared_program_limit_for(base: usize, open_at_look: usize, free_bytes: u64, all_bytes: u64, pressure: Pressure) -> usize {
    if pressure != Pressure::Normal {
        return base;
    }
    let more = (headroom(free_bytes, all_bytes) / SHARED_PROGRAM_BYTES) as usize;
    base.max((open_at_look + more).min(MOST_SHARED_PROGRAMS))
}

/// Memory-driven limit for lightweight turns (NB Code's own async HTTP/SSE loop or turns multiplexed
/// inside a shared Codex/ACP/Claude process). Uses `active + (free_bytes - reserve) / bytes_per_turn`
/// so all 2,200 turns run concurrently on an 8 GB machine when OS free memory allows it, while always
/// keeping at least 16 background / 32 interactive turns moving even under critical pressure.
fn memory_driven_turn_limit(
    active: usize,
    free_bytes: u64,
    all_bytes: u64,
    bytes_per_turn: u64,
    pressure: Pressure,
    is_interactive: bool,
) -> usize {
    let additional = (headroom(free_bytes, all_bytes) / bytes_per_turn.max(1)) as usize;
    let sustainable = active.saturating_add(additional);
    let ceiling = match pressure {
        Pressure::Normal => 4096,
        Pressure::Elevated => 2048,
        Pressure::High => 1024 + usize::from(is_interactive) * 256,
        Pressure::Critical => {
            if is_interactive {
                128
            } else {
                16
            }
        }
    };
    let floor = if is_interactive { 32 } else { 16 };
    sustainable.min(ceiling).max(floor)
}

/// Background git concurrency scales down under memory pressure OR high CPU load.
fn git_op_limit_for(cores: usize, pressure: Pressure, load_per_core_pct: usize) -> usize {
    let base = (cores / 2).clamp(2, 8);
    let by_mem = match pressure {
        Pressure::Normal | Pressure::Elevated => base,
        Pressure::High => 2,
        Pressure::Critical => 1,
    };
    let by_load = if load_per_core_pct >= 350 {
        1
    } else if load_per_core_pct >= 200 {
        (base / 2).max(1)
    } else {
        base
    };
    by_mem.min(by_load).max(1)
}

/// Verification build concurrency scales down under memory pressure OR high CPU load.
fn build_limit_for(cores: usize, pressure: Pressure, load_per_core_pct: usize) -> usize {
    let base = (cores / 4).clamp(2, 6);
    let by_mem = match pressure {
        Pressure::Normal => base,
        Pressure::Elevated => (base / 2).max(2),
        Pressure::High | Pressure::Critical => 1,
    };
    let by_load = if load_per_core_pct >= 350 {
        1
    } else if load_per_core_pct >= 200 {
        (base / 2).max(1)
    } else {
        base
    };
    by_mem.min(by_load).max(1)
}

fn heavy_cli_limit(is_interactive: bool) -> usize {
    #[cfg(test)]
    {
        let forced = TEST_NEW_PROCESS_LIMIT.load(Ordering::Acquire);
        if forced > 0 {
            return forced;
        }
    }
    new_process_limit_for(*MACHINE_RAM_GB, *MACHINE_CORES, current_pressure(), is_interactive)
}

fn shared_program_limit(is_interactive: bool) -> usize {
    let base = heavy_cli_limit(is_interactive);
    #[cfg(test)]
    if TEST_NEW_PROCESS_LIMIT.load(Ordering::Acquire) > 0 {
        return base;
    }
    let open_at_look = SHARED_PROGRAMS_AT_LOOK.load(Ordering::Relaxed);
    shared_program_limit_for(base, open_at_look, measured_free_bytes(), *MACHINE_RAM_BYTES, current_pressure())
}

fn shared_turn_limit(is_interactive: bool) -> usize {
    memory_driven_turn_limit(
        SHARED_TURNS.active.load(Ordering::Relaxed),
        measured_free_bytes(),
        *MACHINE_RAM_BYTES,
        SHARED_TURN_BYTES,
        current_pressure(),
        is_interactive,
    )
}

fn api_turn_limit(is_interactive: bool) -> usize {
    memory_driven_turn_limit(
        API_TURNS.active.load(Ordering::Relaxed),
        measured_free_bytes(),
        *MACHINE_RAM_BYTES,
        IN_PROCESS_TURN_BYTES,
        current_pressure(),
        is_interactive,
    )
}

fn git_op_limit(_is_interactive: bool) -> usize {
    git_op_limit_for(*MACHINE_CORES, current_pressure(), LOAD_PER_CORE_PCT.load(Ordering::Relaxed))
}

fn build_limit(_is_interactive: bool) -> usize {
    build_limit_for(*MACHINE_CORES, current_pressure(), LOAD_PER_CORE_PCT.load(Ordering::Relaxed))
}

/// Classifies a turn's real execution cost.
/// External providers that start no program here (`no_program_here = true`: they multiplex onto an already-running shared
/// server, or work on another computer) take a lightweight `SharedProcess` slot instead of a scarce standalone OS-process slot.
pub fn turn_cost_for(provider: &nb_core::ProviderInstanceConfig, no_program_here: bool) -> TurnCost {
    if provider.driver.runs_in_nb_code() {
        TurnCost::InProcessLoop
    } else if no_program_here {
        TurnCost::SharedProcess
    } else {
        TurnCost::NewProcess
    }
}

/// Acquires a permit matching what the turn actually costs (`NewProcess`, `SharedProcess`, or `InProcessLoop`),
/// optionally registering `owner_key` so waiting for child helpers can yield the `NewProcess` slot without deadlock, and so that
/// later turns of a helper find the place it holds.
pub async fn acquire_turn_for(cost: TurnCost, is_interactive: bool, owner_key: Option<String>) -> GatePermit {
    match cost {
        TurnCost::NewProcess => acquire_new_process_for(is_interactive, owner_key).await,
        TurnCost::SharedProcess => acquire_shared_turn(is_interactive).await,
        TurnCost::InProcessLoop => API_TURNS.acquire_with_owner(is_interactive, api_turn_limit, owner_key).await,
    }
}

/// Acquires a permit matching what the turn actually costs (`NewProcess`, `SharedProcess`, or `InProcessLoop`).
#[allow(dead_code)]
pub async fn acquire_turn(cost: TurnCost, is_interactive: bool) -> GatePermit {
    acquire_turn_for(cost, is_interactive, None).await
}

/// Acquires permits for a turn belonging to an external shared-process pool (`group`), charging ONE
/// permit of `SHARED_PROGRAMS` per `chats_per_server` non-waiting turns in that group and ONE `SharedProcess`
/// permit for this turn. Registers `owner_key` so waiting for helpers or worker threads yields excess
/// group server permits cleanly. Never holds a per-group lock across `.await`, so an interactive chat
/// never queues behind a background helper waiting for a slot.
pub async fn acquire_shared_group_turn_for(
    group: String,
    chats_per_server: usize,
    is_interactive: bool,
    owner_key: Option<String>,
) -> SharedGroupTurnPermit {
    let chats_per_server = chats_per_server.max(1);
    // Step 1: claim an active slot in the group, acquiring a permit for one more program OUTSIDE any lock only when needed.
    let claimed_existing = {
        let mut groups = SHARED_GROUPS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(bucket) = groups.get_mut(&group)
            && bucket.active_turns.saturating_sub(bucket.waiting_turns) < bucket.server_permits.len().saturating_mul(chats_per_server)
        {
            bucket.chats_per_server = chats_per_server;
            bucket.active_turns += 1;
            true
        } else {
            false
        }
    };
    if !claimed_existing {
        let server_permit = SHARED_PROGRAMS.acquire(is_interactive, shared_program_limit).await;
        let redundant = {
            let mut groups = SHARED_GROUPS.lock().unwrap_or_else(|e| e.into_inner());
            let bucket = groups.entry(group.clone()).or_insert_with(|| SharedGroupBucket {
                active_turns: 0,
                waiting_turns: 0,
                chats_per_server,
                server_permits: Vec::new(),
            });
            bucket.chats_per_server = chats_per_server;
            if bucket.active_turns.saturating_sub(bucket.waiting_turns) < bucket.server_permits.len().saturating_mul(chats_per_server) {
                bucket.active_turns += 1;
                Some(server_permit)
            } else {
                bucket.server_permits.push(server_permit);
                bucket.active_turns += 1;
                None
            }
        };
        // Drop any redundant server permit outside `SHARED_GROUPS` lock.
        drop(redundant);
    }

    // Roll back the reserved group slot cleanly if this task is cancelled while waiting for a shared turn slot.
    struct GroupSlotRollback {
        group: Option<String>,
    }
    impl Drop for GroupSlotRollback {
        fn drop(&mut self) {
            if let Some(group) = self.group.take() {
                release_shared_group_slot(&group, false);
            }
        }
    }
    let mut rollback = GroupSlotRollback { group: Some(group.clone()) };
    let turn_permit = acquire_shared_turn(is_interactive).await;
    rollback.group = None;
    let owner_lease = owner_key.map(|key| {
        let lease_id = OWNER_LEASE_SEQ.fetch_add(1, Ordering::Relaxed);
        ACTIVE_OWNER_LEASES.lock().unwrap_or_else(|e| e.into_inner()).entry(key.clone()).or_default().push(OwnerLease {
            lease_id,
            kind: OwnerLeaseKind::SharedGroup { group: group.clone() },
            yielded: false,
        });
        (key, lease_id)
    });
    SharedGroupTurnPermit { group, owner_lease, _turn_permit: turn_permit }
}

/// Acquires permits for a turn belonging to an external shared-process pool (`group`).
#[allow(dead_code)]
pub async fn acquire_shared_group_turn(group: String, chats_per_server: usize, is_interactive: bool) -> SharedGroupTurnPermit {
    acquire_shared_group_turn_for(group, chats_per_server, is_interactive, None).await
}

/// Acquires a slot for starting a brand-new standalone OS agent program (`claude`, standalone `codex`/`acp`).
pub async fn acquire_new_process_for(is_interactive: bool, owner_key: Option<String>) -> GatePermit {
    HEAVY_CLI.acquire_with_owner(is_interactive, heavy_cli_limit, owner_key).await
}

/// Acquires a slot for starting a brand-new standalone OS agent program (`claude`, standalone `codex`/`acp`).
pub async fn acquire_new_process(is_interactive: bool) -> GatePermit {
    acquire_new_process_for(is_interactive, None).await
}

/// Alias for `acquire_new_process` kept for callers that gate standalone CLI processes.
#[allow(dead_code)]
pub async fn acquire_heavy_cli(is_interactive: bool) -> GatePermit {
    acquire_new_process(is_interactive).await
}

/// Acquires a lightweight slot for a turn multiplexed inside an existing shared agent process.
pub async fn acquire_shared_turn(is_interactive: bool) -> GatePermit {
    SHARED_TURNS.acquire(is_interactive, shared_turn_limit).await
}

/// Acquires a lightweight slot for a turn running inside NB Code's own async HTTP/SSE loop.
pub async fn acquire_in_process_turn(is_interactive: bool) -> GatePermit {
    API_TURNS.acquire(is_interactive, api_turn_limit).await
}

/// Alias for `acquire_in_process_turn`.
#[allow(dead_code)]
pub async fn acquire_api_turn(is_interactive: bool) -> GatePermit {
    acquire_in_process_turn(is_interactive).await
}

/// Acquires a bounded slot for background `git` operations so 2,200 agents never cause `.git/index.lock` storms.
pub async fn acquire_git_op() -> GatePermit {
    GIT_OPS.acquire(false, git_op_limit).await
}

/// Acquires a bounded slot for heavy verification builds (`cargo check`, `tsc`, `verify_cmd`).
pub async fn acquire_build_verify() -> GatePermit {
    BUILD_VERIFY.acquire(false, build_limit).await
}

pub fn snapshot() -> GovernorSnapshot {
    let active_api = API_TURNS.active.load(Ordering::Relaxed);
    let queued_api = API_TURNS.queued.load(Ordering::Relaxed);
    let api_lim = api_turn_limit(false);
    GovernorSnapshot {
        pressure: current_pressure(),
        mem_used_pct: MEM_USED_PCT.load(Ordering::Relaxed),
        load_per_core_pct: LOAD_PER_CORE_PCT.load(Ordering::Relaxed).min(u16::MAX as usize) as u16,
        cpu_cores: *MACHINE_CORES,
        ram_gb: *MACHINE_RAM_GB,
        active_heavy_cli: HEAVY_CLI.active.load(Ordering::Relaxed),
        queued_heavy_cli: HEAVY_CLI.queued.load(Ordering::Relaxed),
        heavy_cli_limit: heavy_cli_limit(false),
        active_shared_programs: SHARED_PROGRAMS.active.load(Ordering::Relaxed),
        queued_shared_programs: SHARED_PROGRAMS.queued.load(Ordering::Relaxed),
        shared_program_limit: shared_program_limit(false),
        active_shared_turns: SHARED_TURNS.active.load(Ordering::Relaxed),
        queued_shared_turns: SHARED_TURNS.queued.load(Ordering::Relaxed),
        shared_turn_limit: shared_turn_limit(false),
        active_in_process_turns: active_api,
        queued_in_process_turns: queued_api,
        in_process_turn_limit: api_lim,
        active_api_turns: active_api,
        queued_api_turns: queued_api,
        api_turn_limit: api_lim,
        active_git_ops: GIT_OPS.active.load(Ordering::Relaxed),
        git_op_limit: git_op_limit(false),
        active_builds: BUILD_VERIFY.active.load(Ordering::Relaxed),
        build_limit: build_limit(false),
    }
}

/// Updates live pressure metrics and OS free-memory headroom (called once per second by `memory_guard`).
/// Uses ONLY OS-reported pressure & free memory (`kern.memorystatus_level` / `MemAvailable`); never uses
/// `taken()` (which double-counts compressed pages) and never lets CPU load raise memory pressure.
pub fn record_sample(free_bytes: Option<u64>, all_bytes: u64, vm_pressure_level: u32, load1: Option<f64>) -> Pressure {
    if let Some(free) = free_bytes {
        SHARED_PROGRAMS_AT_LOOK.store(SHARED_PROGRAMS.active.load(Ordering::Relaxed), Ordering::Relaxed);
        FREE_MEM_BYTES.store(free.max(1), Ordering::Relaxed);
        let used_pct = if all_bytes > 0 {
            (((all_bytes.saturating_sub(free)) as f64 / all_bytes as f64) * 100.0).round().clamp(0.0, 100.0) as u8
        } else {
            0
        };
        MEM_USED_PCT.store(used_pct, Ordering::Relaxed);
    }
    let cores = (*MACHINE_CORES as f64).max(1.0);
    let load_ratio = load1.map(|l| l / cores).unwrap_or(0.0);
    LOAD_PER_CORE_PCT.store((load_ratio * 100.0).round().clamp(0.0, 9999.0) as usize, Ordering::Relaxed);

    let next = pressure_from_os(vm_pressure_level, free_bytes, all_bytes);
    let prev = PRESSURE.swap(next as u8, Ordering::Relaxed);
    if (next as u8) < prev {
        // Pressure eased: wake waiting tasks so they re-evaluate higher limits immediately.
        HEAVY_CLI.notify.notify_waiters();
        SHARED_PROGRAMS.notify.notify_waiters();
        SHARED_TURNS.notify.notify_waiters();
        API_TURNS.notify.notify_waiters();
        GIT_OPS.notify.notify_waiters();
        BUILD_VERIFY.notify.notify_waiters();
    }
    next
}

/// Reads 1-minute system load average using zero-cost OS APIs (no subprocesses).
pub fn system_load1() -> Option<f64> {
    #[cfg(unix)]
    {
        let mut avg = [0.0f64; 1];
        // SAFETY: POSIX `getloadavg` writes at most `nelem` (1) doubles into `avg`.
        let n = unsafe { libc::getloadavg(avg.as_mut_ptr(), 1) };
        (n >= 1 && avg[0].is_finite() && avg[0] >= 0.0).then_some(avg[0])
    }
    #[cfg(not(unix))]
    {
        None
    }
}

/// Invoked when memory pressure rises so idle kept CLI/MCP processes are reclaimed proactively.
pub fn spawn_pressure_eviction(level: Pressure, mcp: Arc<nb_providers::McpManager>) {
    if level < Pressure::Elevated {
        return;
    }
    let aggressive = level >= Pressure::High;
    tokio::spawn(async move {
        let (evicted_mcp, evicted_cli) =
            tokio::join!(mcp.evict_idle_stdio(aggressive), nb_providers::evict_idle_kept_processes(aggressive));
        if evicted_mcp > 0 || evicted_cli > 0 {
            tracing::info!("governor ({level:?}): evicted {evicted_mcp} idle stdio MCP server(s) and {evicted_cli} idle CLI process(es)");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Serializes tests that mutate process-global governor pressure/limits so parallel cargo test threads don't clash.
    fn holds_any(owners: &[&str]) -> bool {
        ACTIVE_OWNER_LEASES.lock().unwrap().keys().any(|key| owners.iter().any(|owner| key.starts_with(owner)))
    }

    pub(super) static TEST_SERIAL: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(|| tokio::sync::Mutex::new(()));

    #[tokio::test]
    async fn robs_mac_compressed_memory_and_high_load_stay_normal_pressure() {
        let _guard = TEST_SERIAL.lock().await;
        // Real measurement on Rob's 48 GB / 18-core Mac: macOS pressure level 1, 50% free (24 GB),
        // compressed-page `taken()` = 81 GB (169%, ignored by governor), load = 55 on 18 cores (306%).
        assert_eq!(pressure_from_os(1, Some(24 * GIB), 48 * GIB), Pressure::Normal);
        let p = record_sample(Some(24 * GIB), 48 * GIB, 1, Some(55.0));
        assert_eq!(p, Pressure::Normal);

        // Rule 2: high CPU load (55 on 18 cores = 306%) slows builds & Git ONLY, never chats or helpers.
        assert!(git_op_limit_for(18, Pressure::Normal, 306) < git_op_limit_for(18, Pressure::Normal, 50));
        assert!(build_limit_for(18, Pressure::Normal, 306) < build_limit_for(18, Pressure::Normal, 50));
        // Rule 6: interactive chats on standalone programs are unlimited at Normal pressure.
        assert_eq!(new_process_limit_for(48, 18, Pressure::Normal, true), usize::MAX);
        assert_eq!(new_process_limit_for(8, 8, Pressure::Normal, true), usize::MAX);
        assert_eq!(new_process_limit_for(8, 8, Pressure::Normal, false), 4);

        // Restore quiet baseline.
        record_sample(Some(8 * GIB), 16 * GIB, 1, Some(0.5));
    }

    #[tokio::test]
    async fn pressure_thresholds_never_stall_progress_even_when_critical() {
        let _guard = TEST_SERIAL.lock().await;
        let normal = record_sample(Some(6 * GIB), 8 * GIB, 1, Some(1.0));
        assert_eq!(normal, Pressure::Normal);
        let normal_cli = heavy_cli_limit(false);
        assert!(normal_cli >= 4);

        let elevated = record_sample(Some(GIB), 8 * GIB, 2, Some(1.0));
        assert_eq!(elevated, Pressure::Elevated);
        assert!(heavy_cli_limit(false) <= normal_cli);
        assert!(heavy_cli_limit(true) >= 4);

        let critical = record_sample(Some(128 * 1024 * 1024), 8 * GIB, 4, Some(1.0));
        assert_eq!(critical, Pressure::Critical);
        // Rule 3: something always moves — at least 1 background program, 16 light turns, and 4 interactive chats.
        assert_eq!(new_process_limit_for(8, 8, Pressure::Critical, false), 1);
        assert!(new_process_limit_for(8, 8, Pressure::Critical, true) >= 4);
        assert!(memory_driven_turn_limit(0, 0, 8 * GIB, IN_PROCESS_TURN_BYTES, Pressure::Critical, false) >= 16);
        assert!(memory_driven_turn_limit(0, 0, 8 * GIB, IN_PROCESS_TURN_BYTES, Pressure::Critical, true) >= 32);

        // Restore normal for subsequent tests.
        record_sample(Some(8 * GIB), 16 * GIB, 1, Some(0.5));
    }

    #[tokio::test]
    async fn gate_permit_releases_on_drop() {
        let _guard = TEST_SERIAL.lock().await;
        record_sample(Some(8 * GIB), 16 * GIB, 1, Some(0.5));
        let before = snapshot().active_git_ops;
        {
            let _p = acquire_git_op().await;
            assert_eq!(snapshot().active_git_ops, before + 1);
        }
        assert_eq!(snapshot().active_git_ops, before);
    }

    #[test]
    fn eight_gb_m1_derives_light_turns_from_measured_free_memory_with_non_zero_floor() {
        // With 5 GiB free on an 8 GiB machine (1.6 GiB OS reserve -> 3.4 GiB headroom),
        // both NB Code in-process turns and shared-process turns admit all 2,200 concurrent turns.
        let api_free = memory_driven_turn_limit(0, 5 * GIB, 8 * GIB, IN_PROCESS_TURN_BYTES, Pressure::Normal, false);
        let shared_free = memory_driven_turn_limit(0, 5 * GIB, 8 * GIB, SHARED_TURN_BYTES, Pressure::Normal, false);
        assert!(api_free >= 2200, "api_free={api_free}");
        assert!(shared_free >= 2200, "shared_free={shared_free}");

        // When free RAM drops below the 1.6 GiB OS reserve (1.2 GiB free), background turns cap at active
        // (with a minimum floor of 16 so work never stalls) while interactive chats keep >= 32.
        let tight_bg = memory_driven_turn_limit(50, 1200 * 1024 * 1024, 8 * GIB, IN_PROCESS_TURN_BYTES, Pressure::Normal, false);
        assert_eq!(tight_bg, 50);
        let zero_free_bg = memory_driven_turn_limit(0, 0, 8 * GIB, IN_PROCESS_TURN_BYTES, Pressure::Normal, false);
        assert_eq!(zero_free_bg, 16);
        let tight_interactive = memory_driven_turn_limit(0, 1200 * 1024 * 1024, 8 * GIB, IN_PROCESS_TURN_BYTES, Pressure::Normal, true);
        assert!(tight_interactive >= 32);
    }

    #[test]
    fn an_8_gb_mac_opens_programs_for_2000_helpers_as_long_as_its_memory_is_free() {
        const MIB: u64 = 1024 * 1024;
        let base = new_process_limit_for(8, 8, Pressure::Normal, false);
        assert_eq!(base, 4, "programs that nobody shares");
        // 5 GB are free, and each program with 50 helpers takes 65 MB. The memory is measured every second, so this takes six.
        let mut open = 0;
        for _ in 0..6 {
            open = shared_program_limit_for(base, open, 5 * GIB - open as u64 * 65 * MIB, 8 * GIB, Pressure::Normal);
        }
        assert!(open >= 2000 / 50, "{open} programs");
        // Those with long histories take more, and then there are fewer.
        let mut large = 0;
        for _ in 0..30 {
            large = shared_program_limit_for(base, large, (5 * GIB).saturating_sub(large as u64 * 300 * MIB), 8 * GIB, Pressure::Normal);
        }
        assert!((base..=13).contains(&large), "{large} programs");
        assert_eq!(shared_program_limit_for(base, 40, GIB, 8 * GIB, Pressure::Normal), 40, "nothing is free for one more");
        assert_eq!(shared_program_limit_for(2, 40, 5 * GIB, 8 * GIB, Pressure::Elevated), 2, "the system says that it is short");
    }

    #[tokio::test]
    async fn shared_programs_and_those_that_nobody_shares_do_not_take_each_others_place() {
        let _guard = TEST_SERIAL.lock().await;
        record_sample(Some(8 * GIB), 16 * GIB, 1, Some(0.5));
        let mut own = Vec::new();
        for _ in 0..heavy_cli_limit(false) {
            own.push(acquire_new_process(false).await);
        }
        let shared = acquire_shared_group_turn("beside".into(), 50, false);
        let shared = tokio::time::timeout(Duration::from_millis(100), shared).await.expect("a shared program has a place of its own");
        settles("each in its own count", |now| (now.active_heavy_cli, now.active_shared_programs) == (own.len(), 1)).await;
        drop((own, shared));
        settles("all given back", |now| (now.active_heavy_cli, now.active_shared_programs) == (0, 0)).await;
    }

    #[tokio::test]
    async fn shared_and_in_process_turns_are_not_blocked_by_new_process_saturation() {
        let _guard = TEST_SERIAL.lock().await;
        record_sample(Some(8 * GIB), 16 * GIB, 1, Some(0.5));
        let cap = heavy_cli_limit(false);
        let mut proc_permits = Vec::with_capacity(cap);
        for _ in 0..cap {
            proc_permits.push(acquire_new_process(false).await);
        }
        settles("all places taken", |now| now.active_heavy_cli == cap).await;

        // Shared-process and in-process turns still acquire immediately without waiting on NewProcess slots.
        let shared = tokio::time::timeout(Duration::from_millis(100), acquire_turn(TurnCost::SharedProcess, false))
            .await
            .expect("shared turn must not block on saturated NewProcess gate");
        let in_proc = tokio::time::timeout(Duration::from_millis(100), acquire_turn(TurnCost::InProcessLoop, false))
            .await
            .expect("in-process turn must not block on saturated NewProcess gate");
        assert!(snapshot().active_shared_turns >= 1);
        assert!(snapshot().active_in_process_turns >= 1);
        drop(shared);
        drop(in_proc);
        drop(proc_permits);
    }

    #[tokio::test]
    async fn shared_group_charges_one_program_per_server_bucket_and_cleans_up_empty_groups() {
        let _guard = TEST_SERIAL.lock().await;
        record_sample(Some(8 * GIB), 16 * GIB, 1, Some(0.5));
        settles("nothing runs yet", |now| (now.active_shared_programs, now.active_shared_turns) == (0, 0)).await;

        // 20 concurrent turns in group A charge only 1 program + 20 SharedProcess permits.
        let mut group_a = Vec::new();
        for _ in 0..20 {
            group_a.push(acquire_shared_group_turn("codex-group-a".into(), 20, false).await);
        }
        settles("one program for 20 turns", |now| (now.active_shared_programs, now.active_shared_turns) == (1, 20)).await;

        // 21st turn in group A opens a 2nd server bucket -> 2 programs.
        let overflow_a = acquire_shared_group_turn("codex-group-a".into(), 20, false).await;
        settles("a second program", |now| now.active_shared_programs == 2).await;

        // A turn in distinct group B charges a program of its own -> 3 total.
        let group_b = acquire_shared_group_turn("codex-group-b".into(), 20, false).await;
        settles("one of its own for the other group", |now| now.active_shared_programs == 3).await;

        drop(overflow_a);
        settles("the second program is given back", |now| now.active_shared_programs == 2).await;

        drop(group_b);
        drop(group_a);
        settles("all given back", |now| (now.active_shared_programs, now.active_shared_turns) == (0, 0)).await;
        assert!(!SHARED_GROUPS.lock().unwrap().contains_key("codex-group-a"));
        assert!(!SHARED_GROUPS.lock().unwrap().contains_key("codex-group-b"));
    }

    #[tokio::test]
    async fn only_a_helper_counted_as_one_of_many_needs_room_for_a_program_of_its_own() {
        let _guard = TEST_SERIAL.lock().await;
        let owner = |name: &str| owner_key(Some(name), None);
        let shared = acquire_shared_group_turn_for("claude-room".into(), 50, false, owner("lane_shared")).await;
        let own = acquire_new_process_for(false, owner("lane_own")).await;
        assert!(is_in_shared_group("lane:lane_shared") && !is_in_shared_group("lane:lane_own"));
        drop((shared, own));
        assert!(!is_in_shared_group("lane:lane_shared"));
    }

    #[tokio::test]
    async fn interactive_chat_in_shared_group_never_queues_behind_waiting_helper() {
        let _guard = TEST_SERIAL.lock().await;
        // Elevated pressure caps both helpers and chats; saturate the helper cap first.
        record_sample(Some(GIB), 8 * GIB, 2, Some(1.0));
        let helper_cap = shared_program_limit(false);
        let mut blockers = Vec::with_capacity(helper_cap);
        for i in 0..helper_cap {
            blockers.push(acquire_shared_group_turn(format!("grp-full-{i}"), 1, false).await);
        }

        // A helper tries to start a new server in group "grp-prio" and must wait for a place.
        let helper_task = tokio::spawn(acquire_shared_group_turn("grp-prio".into(), 20, false));
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert!(!helper_task.is_finished(), "helper should wait while as many shared programs are open as may be");

        // An interactive chat in the SAME group must NOT queue behind that waiting helper!
        let chat = tokio::time::timeout(Duration::from_millis(200), acquire_shared_group_turn("grp-prio".into(), 20, true))
            .await
            .expect("interactive chat in shared group must not block behind a waiting helper");
        // Now the chat opened the server bucket for "grp-prio" (20 slots), so releasing blockers lets helper finish cleanly.
        drop(blockers);
        let helper =
            tokio::time::timeout(Duration::from_millis(400), helper_task).await.expect("helper must finish once slots free").unwrap();
        drop(chat);
        drop(helper);
        assert!(!SHARED_GROUPS.lock().unwrap().contains_key("grp-prio"));
        record_sample(Some(8 * GIB), 16 * GIB, 1, Some(0.5));
    }

    #[tokio::test]
    async fn limit_l_waiting_chats_and_lead_helpers_never_deadlock_against_standalone_children() {
        let _guard = TEST_SERIAL.lock().await;
        record_sample(Some(8 * GIB), 16 * GIB, 1, Some(0.5));
        struct ResetLimit;
        impl Drop for ResetLimit {
            fn drop(&mut self) {
                TEST_NEW_PROCESS_LIMIT.store(0, Ordering::Release);
                HEAVY_CLI.notify.notify_waiters();
            }
        }
        let _reset = ResetLimit;
        const L: usize = 2;
        TEST_NEW_PROCESS_LIMIT.store(L, Ordering::Release);

        // Case 1: L interactive chats each hold a NewProcess permit, spawn 1 standalone helper, and wait.
        let mut chat_handles = Vec::new();
        for i in 0..L {
            chat_handles.push(tokio::spawn(async move {
                let key = format!("thread:chat-{i}");
                let _chat_permit = acquire_new_process_for(true, Some(key.clone())).await;
                let helper = tokio::spawn(async move {
                    let _hp = acquire_new_process(false).await;
                    tokio::time::sleep(Duration::from_millis(15)).await;
                });
                let _yielded = yield_while_waiting_for_helpers(&key);
                helper.await.unwrap();
                drop(_yielded);
            }));
        }
        tokio::time::timeout(Duration::from_secs(2), futures::future::join_all(chat_handles))
            .await
            .expect("L chats waiting for standalone helpers deadlocked");

        // Case 2: L lead helpers each hold a NewProcess permit, spawn 1 child helper, and wait.
        let mut lead_handles = Vec::new();
        for i in 0..L {
            lead_handles.push(tokio::spawn(async move {
                let key = format!("lane:lead-{i}");
                let _lead_permit = acquire_new_process_for(false, Some(key.clone())).await;
                let child = tokio::spawn(async move {
                    let _cp = acquire_new_process(false).await;
                    tokio::time::sleep(Duration::from_millis(15)).await;
                });
                let _yielded = yield_while_waiting_for_helpers(&key);
                child.await.unwrap();
                drop(_yielded);
            }));
        }
        tokio::time::timeout(Duration::from_secs(2), futures::future::join_all(lead_handles))
            .await
            .expect("L lead helpers waiting for child helpers deadlocked");

        settles("all given back", |now| now.active_heavy_cli == 0).await;
        assert!(!holds_any(&["thread:chat-", "lane:lead-"]));
    }

    #[tokio::test]
    async fn shared_group_leads_waiting_for_standalone_children_never_deadlock_and_cancel_cleans_all_counts() {
        let _guard = TEST_SERIAL.lock().await;
        record_sample(Some(8 * GIB), 16 * GIB, 1, Some(0.5));
        struct ResetLimit;
        impl Drop for ResetLimit {
            fn drop(&mut self) {
                TEST_NEW_PROCESS_LIMIT.store(0, Ordering::Release);
                HEAVY_CLI.notify.notify_waiters();
            }
        }
        let _reset = ResetLimit;
        const L: usize = 2;
        TEST_NEW_PROCESS_LIMIT.store(L, Ordering::Release);

        // Case 1: L distinct shared-group lead CHATS each spawn 1 standalone child and wait -> no deadlock.
        let mut chat_handles = Vec::new();
        for i in 0..L {
            chat_handles.push(tokio::spawn(async move {
                let key = format!("thread:sg-chat-{i}");
                let _lead = acquire_shared_group_turn_for(format!("sg-chat-grp-{i}"), 20, true, Some(key.clone())).await;
                let child = tokio::spawn(async move {
                    let _cp = acquire_new_process(false).await;
                    tokio::time::sleep(Duration::from_millis(15)).await;
                });
                let _yielded = yield_while_waiting_for_helpers(&key).expect("shared-group chat must yield its server permit");
                child.await.unwrap();
                drop(_yielded);
            }));
        }
        tokio::time::timeout(Duration::from_secs(2), futures::future::join_all(chat_handles))
            .await
            .expect("L shared-group chats waiting for standalone children deadlocked");

        // Case 2: L distinct shared-group lead HELPERS each spawn 1 standalone child and wait -> no deadlock.
        let mut helper_handles = Vec::new();
        for i in 0..L {
            helper_handles.push(tokio::spawn(async move {
                let key = format!("lane:sg-lead-{i}");
                let _lead = acquire_shared_group_turn_for(format!("sg-lead-grp-{i}"), 20, false, Some(key.clone())).await;
                let child = tokio::spawn(async move {
                    let _cp = acquire_new_process(false).await;
                    tokio::time::sleep(Duration::from_millis(15)).await;
                });
                let _yielded = yield_while_waiting_for_helpers(&key).expect("shared-group helper must yield its server permit");
                child.await.unwrap();
                drop(_yielded);
            }));
        }
        tokio::time::timeout(Duration::from_secs(2), futures::future::join_all(helper_handles))
            .await
            .expect("L shared-group lead helpers waiting for standalone children deadlocked");

        // Case 3: Cancel while waiting leaves all counts (shared_programs, shared_turns, SHARED_GROUPS, ACTIVE_OWNER_LEASES) at 0.
        let key = "lane:sg-cancel".to_string();
        let lead = acquire_shared_group_turn_for("sg-cancel-grp".into(), 20, false, Some(key.clone())).await;
        settles("one program", |now| now.active_shared_programs == 1).await;
        let yielded = yield_while_waiting_for_helpers(&key).expect("shared-group cancel case must yield");
        settles("server permit must return while sole group turn waits", |now| now.active_shared_programs == 0).await;
        // Drop turn permit BEFORE wait guard (task cancelled while wait guard is still alive on another task).
        drop(lead);
        drop(yielded);
        settles("all given back", |now| (now.active_shared_programs, now.active_shared_turns) == (0, 0)).await;
        assert!(!SHARED_GROUPS.lock().unwrap().keys().any(|group| group.starts_with("sg-")));
        assert!(!holds_any(&["thread:sg-", "lane:sg-"]));
    }

    #[tokio::test]
    async fn concurrent_yield_drop_and_permit_drop_never_underflows_active_count() {
        let _guard = TEST_SERIAL.lock().await;
        record_sample(Some(8 * GIB), 16 * GIB, 1, Some(0.5));
        for iter in 0..200 {
            let key = format!("thread:race-{iter}");
            let permit = acquire_new_process_for(true, Some(key.clone())).await;
            let yielded = yield_while_waiting_for_helpers(&key).expect("must yield");
            let barrier = Arc::new(std::sync::Barrier::new(2));
            let b1 = barrier.clone();
            let b2 = barrier.clone();
            let t1 = std::thread::spawn(move || {
                b1.wait();
                drop(yielded);
            });
            let t2 = std::thread::spawn(move || {
                b2.wait();
                drop(permit);
            });
            t1.join().unwrap();
            t2.join().unwrap();
            settles(&format!("iteration {iter}"), |now| now.active_heavy_cli == 0).await;
        }
        assert!(!holds_any(&["thread:race-"]));
    }

    #[tokio::test]
    async fn helpers_that_can_not_share_after_all_wait_for_room_and_shared_groups_never_block_each_other() {
        let _guard = TEST_SERIAL.lock().await;
        record_sample(Some(8 * GIB), 16 * GIB, 1, Some(0.5));
        struct ResetLimit;
        impl Drop for ResetLimit {
            fn drop(&mut self) {
                TEST_NEW_PROCESS_LIMIT.store(0, Ordering::Release);
                HEAVY_CLI.notify.notify_waiters();
            }
        }
        let _reset = ResetLimit;
        TEST_NEW_PROCESS_LIMIT.store(2, Ordering::Release);
        static AT_ONCE: AtomicUsize = AtomicUsize::new(0);
        static MOST_AT_ONCE: AtomicUsize = AtomicUsize::new(0);

        // Two groups have both places, and none of their helpers can share.
        let helpers = (0..12).map(|i| {
            tokio::spawn(async move {
                let lane = format!("lane-{i}");
                let _share = acquire_shared_group_turn_for(format!("group-{}", i % 2), 50, false, owner_key(Some(&lane), None)).await;
                let _room = room_for_own_program(lane).await.expect("it was not counted with a program");
                MOST_AT_ONCE.fetch_max(AT_ONCE.fetch_add(1, Ordering::AcqRel) + 1, Ordering::AcqRel);
                tokio::time::sleep(Duration::from_millis(10)).await;
                AT_ONCE.fetch_sub(1, Ordering::AcqRel);
            })
        });
        let done = tokio::time::timeout(Duration::from_secs(5), futures::future::join_all(helpers)).await;
        done.expect("the groups wait for each other").into_iter().for_each(|helper| helper.unwrap());
        assert!(MOST_AT_ONCE.load(Ordering::Acquire) <= 2, "{} programs", MOST_AT_ONCE.load(Ordering::Acquire));

        let _own = acquire_new_process_for(false, Some("lane:lane-x".into())).await;
        assert!(room_for_own_program("lane-x".into()).await.is_none(), "it has its place already");
    }

    /// Back to a computer with room, however a test ends.
    struct Roomy;
    impl Drop for Roomy {
        fn drop(&mut self) {
            record_sample(Some(8 * GIB), 16 * GIB, 1, Some(0.5));
        }
    }

    async fn gets_in(place: impl std::future::Future<Output = GatePermit>) -> GatePermit {
        tokio::time::timeout(Duration::from_secs(20), place).await.expect("it has to get in")
    }

    /// Takes places until one has to wait, with what tests beside this one may hold.
    async fn all_places(is_interactive: bool) -> Vec<GatePermit> {
        let mut places = Vec::new();
        while let Ok(place) = tokio::time::timeout(Duration::from_millis(300), acquire_new_process(is_interactive)).await {
            places.push(place);
            assert!(places.len() <= 64, "there is no end to them");
        }
        places
    }

    async fn stays_out(place: impl std::future::Future<Output = GatePermit>) {
        assert!(tokio::time::timeout(Duration::from_millis(300), place).await.is_err(), "it has to wait");
    }

    #[tokio::test]
    async fn helpers_have_places_of_their_own_however_many_chats_run() {
        let _guard = TEST_SERIAL.lock().await;
        let _roomy = Roomy;
        record_sample(Some(8 * GIB), 16 * GIB, 1, Some(0.5));
        let limit = heavy_cli_limit(false);
        let mut chats = Vec::new();
        for _ in 0..limit + 3 {
            chats.push(gets_in(acquire_new_process(true)).await);
        }

        let owner = owner_key(Some("lane_kept"), None).unwrap();
        let first = gets_in(acquire_new_process_for(false, Some(owner.clone()))).await;
        let helpers = all_places(false).await;
        assert!(helpers.len() < kept_for_background(limit), "{} more than the first", helpers.len());

        // A helper that waits for its own helpers gives its place to one of them, and has it back afterwards.
        let waits = yield_while_waiting_for_helpers(&owner).expect("it holds a place");
        assert!(!has_place(&owner, TurnCost::NewProcess));
        let child = gets_in(acquire_new_process(false)).await;
        drop(waits);
        assert!(has_place(&owner, TurnCost::NewProcess));
        stays_out(acquire_new_process(false)).await;

        drop((chats, first, helpers, child));
        settles("nothing is held or queued", |now| {
            (now.active_heavy_cli, now.queued_heavy_cli, HEAVY_CLI.background.load(Ordering::Acquire)) == (0, 0, 0)
        })
        .await;
    }

    #[tokio::test]
    async fn at_critical_pressure_one_helper_gets_on_and_no_more() {
        // A gate of its own, so that nothing that runs beside this test takes or frees a place in it.
        static GATE: Gate = Gate::new(false).keeping_places();
        fn critical(is_interactive: bool) -> usize {
            new_process_limit_for(8, 8, Pressure::Critical, is_interactive)
        }
        let chat = || GATE.acquire(true, critical);
        let helper = || GATE.acquire(false, critical);

        let mut chats = Vec::new();
        for _ in 0..critical(true) {
            chats.push(gets_in(chat()).await);
        }
        let next_chat = tokio::spawn(chat());
        for _ in 0..1000 {
            if GATE.queued.load(Ordering::Acquire) == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(GATE.queued.load(Ordering::Acquire), 1, "a chat waits");

        let first = gets_in(helper()).await;
        stays_out(helper()).await;
        drop(first);
        let again = gets_in(helper()).await;

        // Who stops waiting leaves nothing behind.
        next_chat.abort();
        assert!(next_chat.await.is_err_and(|e| e.is_cancelled()));
        drop((chats, again));
        let left = [&GATE.active, &GATE.queued, &GATE.queued_interactive, &GATE.background].map(|count| count.load(Ordering::Acquire));
        assert_eq!(left, [0; 4]);
    }
}
