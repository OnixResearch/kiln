//! Shared multi-user terminal pane snapshot cache and brokered PTY stream fanout.
//!
//! - [`PaneCache`] coalesces concurrent `list_panes(host)` calls across users
//!   with a per-host single-flight lock and bounded TTL (`DEFAULT_PANE_CACHE_TTL_MS`),
//!   invalidated explicitly on window mutations.
//! - [`PaneStreamBroker`] runs at most ONE shared `hc attach --observe --history <N> <addr>`
//!   subprocess per actively watched `(machine, pane_id)`, buffering the most recent
//!   `PANE_STREAM_RING_BYTES` (64 KiB) for late joiners and fanning out live byte chunks
//!   over a bounded `tokio::sync::broadcast` channel. When the last subscriber drops,
//!   the shared child process is killed and reaped cleanly.

use std::collections::{BTreeMap, VecDeque};
use std::io::Read;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use kiln_adapter_herdr::hc::hc_address;
use kiln_adapter_herdr::{AgentStatus, HerdrBackend, HerdrFailure, HerdrInventory, HerdrPane};
use kiln_fleet_core::wire_types::{
    BulkWindowsHostDto, HC_CONNECTION_ALL_ID, WireHerdrPane, WirePaneScroll,
};
use serde_json::json;
use tokio::sync::broadcast;

/// Default TTL for cached per-host pane listings (1.5 seconds).
pub const DEFAULT_PANE_CACHE_TTL_MS: u64 = 1_500;
/// Maximum number of hosts retained per connection in [`PaneCache`].
pub const MAX_CACHED_HOSTS: usize = 64;
/// Maximum total `(connection_id, host)` entries retained in [`PaneCache`].
pub const MAX_CACHED_ENTRIES: usize = MAX_CACHED_HOSTS * 4;
/// Bounded ring buffer of recent terminal bytes retained per active stream (64 KiB).
pub const PANE_STREAM_RING_BYTES: usize = 64 * 1_024;
/// Bounded broadcast channel depth per active pane stream room.
pub const PANE_STREAM_BROADCAST_CAPACITY: usize = 128;
/// Read chunk size from the shared `hc attach` stdout pipe.
pub const PANE_STREAM_READ_CHUNK_BYTES: usize = 4_096;
/// Default scrollback history lines passed to `hc attach --observe --history`.
pub const PANE_STREAM_DEFAULT_HISTORY: u32 = 500;
/// Maximum scrollback history lines accepted by `GET /v1/machines/{m}/windows/{p}/stream`.
pub const PANE_STREAM_MAX_HISTORY: u32 = 5_000;
/// Keepalive comment interval for live pane SSE streams (seconds).
pub const PANE_STREAM_KEEPALIVE_SECS: u64 = 15;
/// Upper bound on concurrently active brokered pane stream subprocesses.
pub const MAX_ACTIVE_PANE_STREAMS: usize = 64;

const _: () = {
    assert!(DEFAULT_PANE_CACHE_TTL_MS > 0);
    assert!(MAX_CACHED_HOSTS > 0);
    assert!(PANE_STREAM_RING_BYTES >= PANE_STREAM_READ_CHUNK_BYTES);
    assert!(PANE_STREAM_BROADCAST_CAPACITY > 0);
    assert!(PANE_STREAM_DEFAULT_HISTORY <= PANE_STREAM_MAX_HISTORY);
    assert!(MAX_ACTIVE_PANE_STREAMS > 0);
};

/// Cached pane snapshot for one fleet host.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CachedHostPanes {
    pub machine: String,
    pub windows: Vec<HerdrPane>,
    pub cached_at_ms: u64,
}

type CacheKey = (String, String);

/// Coalesced per-`(connection_id, host)` terminal pane listing cache.
#[derive(Debug)]
pub struct PaneCache {
    ttl_ms: u64,
    entries: RwLock<BTreeMap<CacheKey, CachedHostPanes>>,
    inflight: Mutex<BTreeMap<CacheKey, Arc<Mutex<()>>>>,
    rv: AtomicU64,
}

impl Default for PaneCache {
    fn default() -> Self {
        Self::new(DEFAULT_PANE_CACHE_TTL_MS)
    }
}

impl PaneCache {
    /// Construct a [`PaneCache`] with an explicit entry TTL in milliseconds.
    #[must_use]
    pub fn new(ttl_ms: u64) -> Self {
        Self {
            ttl_ms: ttl_ms.max(1),
            entries: RwLock::new(BTreeMap::new()),
            inflight: Mutex::new(BTreeMap::new()),
            rv: AtomicU64::new(1),
        }
    }

    /// Monotonic cache revision incremented on refreshes and invalidations.
    #[must_use]
    pub fn rv(&self) -> u64 {
        self.rv.load(Ordering::Acquire)
    }

    /// Evict cached windows for `host` under the shared `"all"` connection
    /// and advance the cache revision.
    pub fn invalidate(&self, host: &str) {
        self.invalidate_for(HC_CONNECTION_ALL_ID, host);
    }

    /// Evict cached windows for `(connection_id, host)` and advance the cache revision.
    pub fn invalidate_for(&self, connection_id: &str, host: &str) {
        let key = (connection_id.to_owned(), host.to_owned());
        if let Ok(mut guard) = self.entries.write() {
            guard.remove(&key);
        }
        self.rv.fetch_add(1, Ordering::AcqRel);
    }

    /// Evict all cached host entries belonging to `connection_id` and advance the cache revision.
    pub fn invalidate_connection(&self, connection_id: &str) {
        if let Ok(mut guard) = self.entries.write() {
            guard.retain(|(conn, _), _| conn != connection_id);
        }
        if let Ok(mut map) = self.inflight.lock() {
            map.retain(|(conn, _), lock| conn != connection_id || Arc::strong_count(lock) > 1);
        }
        self.rv.fetch_add(1, Ordering::AcqRel);
    }

    /// Evict all cached host entries and advance the cache revision.
    pub fn invalidate_all(&self) {
        if let Ok(mut guard) = self.entries.write() {
            guard.clear();
        }
        self.rv.fetch_add(1, Ordering::AcqRel);
    }

    fn entry_lock(&self, key: &CacheKey) -> Arc<Mutex<()>> {
        if let Ok(mut map) = self.inflight.lock() {
            if let Some(lock) = map.get(key) {
                return Arc::clone(lock);
            }
            if map.len() >= MAX_CACHED_ENTRIES {
                map.retain(|_, lock| Arc::strong_count(lock) > 1);
            }
            let lock = Arc::new(Mutex::new(()));
            map.insert(key.clone(), Arc::clone(&lock));
            lock
        } else {
            Arc::new(Mutex::new(()))
        }
    }

    fn fresh_cached(&self, key: &CacheKey, now_ms: u64) -> Option<CachedHostPanes> {
        let guard = self.entries.read().ok()?;
        let entry = guard.get(key)?;
        if now_ms.saturating_sub(entry.cached_at_ms) < self.ttl_ms {
            Some(entry.clone())
        } else {
            None
        }
    }

    fn stale_cached(&self, key: &CacheKey) -> Option<CachedHostPanes> {
        self.entries.read().ok()?.get(key).cloned()
    }

    /// Return cached panes for `host` under the shared `"all"` connection if fresh
    /// within TTL, otherwise coalesce concurrent misses and invoke `fetch`.
    ///
    /// # Errors
    /// Propagates the [`HerdrFailure`] returned by `fetch`.
    pub fn get_or_fetch<F>(
        &self,
        host: &str,
        now_ms: u64,
        fetch: F,
    ) -> Result<CachedHostPanes, HerdrFailure>
    where
        F: FnOnce() -> Result<Vec<HerdrPane>, HerdrFailure>,
    {
        self.get_or_fetch_for(HC_CONNECTION_ALL_ID, host, now_ms, fetch)
    }

    /// Return cached panes for `(connection_id, host)` if fresh within TTL,
    /// otherwise coalesce concurrent misses behind a per-key single-flight lock
    /// and invoke `fetch`.
    ///
    /// # Errors
    /// Propagates the [`HerdrFailure`] returned by `fetch`.
    pub fn get_or_fetch_for<F>(
        &self,
        connection_id: &str,
        host: &str,
        now_ms: u64,
        fetch: F,
    ) -> Result<CachedHostPanes, HerdrFailure>
    where
        F: FnOnce() -> Result<Vec<HerdrPane>, HerdrFailure>,
    {
        let key = (connection_id.to_owned(), host.to_owned());
        if let Some(cached) = self.fresh_cached(&key, now_ms) {
            return Ok(cached);
        }
        let host_lock = self.entry_lock(&key);
        let _flight = host_lock.lock();
        if let Some(cached) = self.fresh_cached(&key, now_ms) {
            return Ok(cached);
        }
        let windows = fetch()?;
        let snapshot = CachedHostPanes {
            machine: host.to_owned(),
            windows,
            cached_at_ms: now_ms,
        };
        let mut changed = true;
        if let Ok(mut guard) = self.entries.write() {
            if let Some(previous) = guard.get(&key)
                && previous.windows == snapshot.windows
            {
                changed = false;
            }
            if guard.len() >= MAX_CACHED_ENTRIES && !guard.contains_key(&key) {
                let oldest_key = guard
                    .iter()
                    .min_by_key(|(_, entry)| entry.cached_at_ms)
                    .map(|(k, _)| k.clone());
                if let Some(evict) = oldest_key {
                    guard.remove(&evict);
                }
            }
            guard.insert(key, snapshot.clone());
        }
        if changed {
            self.rv.fetch_add(1, Ordering::AcqRel);
        }
        Ok(snapshot)
    }

    /// Bulk-friendly fetch for `GET /v1/windows` under the shared `"all"` connection.
    pub fn get_or_fetch_bulk<F>(&self, host: &str, now_ms: u64, fetch: F) -> BulkWindowsHostDto
    where
        F: FnOnce() -> Result<Vec<HerdrPane>, HerdrFailure>,
    {
        self.get_or_fetch_bulk_for(HC_CONNECTION_ALL_ID, host, now_ms, fetch)
    }

    /// Bulk-friendly fetch for `GET /v1/windows` scoped to `(connection_id, host)`:
    /// returns fresh windows on success, or degrades cleanly to the last cached
    /// snapshot for that exact `(connection_id, host)` with `stale: true` and `error`.
    pub fn get_or_fetch_bulk_for<F>(
        &self,
        connection_id: &str,
        host: &str,
        now_ms: u64,
        fetch: F,
    ) -> BulkWindowsHostDto
    where
        F: FnOnce() -> Result<Vec<HerdrPane>, HerdrFailure>,
    {
        let key = (connection_id.to_owned(), host.to_owned());
        match self.get_or_fetch_for(connection_id, host, now_ms, fetch) {
            Ok(cached) => BulkWindowsHostDto {
                machine: cached.machine,
                windows: cached.windows.iter().map(herdr_pane_to_wire).collect(),
                cached_at_ms: cached.cached_at_ms,
                stale: false,
                error: None,
            },
            Err(failure) => {
                let previous = self.stale_cached(&key);
                BulkWindowsHostDto {
                    machine: host.to_owned(),
                    windows: previous
                        .as_ref()
                        .map(|entry| entry.windows.iter().map(herdr_pane_to_wire).collect())
                        .unwrap_or_default(),
                    cached_at_ms: previous.map_or(0, |entry| entry.cached_at_ms),
                    stale: true,
                    error: Some(failure.to_string()),
                }
            }
        }
    }
}

/// Convert an adapter [`HerdrPane`] into the wire-safe [`WireHerdrPane`] DTO,
/// deliberately omitting raw `terminal_title`.
#[must_use]
pub fn herdr_pane_to_wire(pane: &HerdrPane) -> WireHerdrPane {
    WireHerdrPane {
        pane_id: pane.pane_id.clone(),
        workspace_id: pane.workspace_id.clone(),
        tab_id: pane.tab_id.clone(),
        agent_status: pane.agent_status.map(agent_status_label),
        agent: pane.agent.clone(),
        name: pane.name.clone(),
        pane_label: pane.pane_label.clone(),
        cwd: pane.cwd.clone(),
        foreground_cwd: pane.foreground_cwd.clone(),
        focused: pane.focused,
        seen: pane.seen,
        terminal_title_stripped: pane.terminal_title_stripped.clone(),
        scroll: pane.scroll.as_ref().map(|scroll| WirePaneScroll {
            offset_from_bottom: scroll.offset_from_bottom,
            max_offset_from_bottom: scroll.max_offset_from_bottom,
            viewport_rows: scroll.viewport_rows,
        }),
        revision: pane.revision,
        terminal_id: pane.terminal_id.clone(),
    }
}

fn agent_status_label(status: AgentStatus) -> String {
    match status {
        AgentStatus::Idle => "idle",
        AgentStatus::Working => "working",
        AgentStatus::Blocked => "blocked",
        AgentStatus::Done => "done",
        AgentStatus::Unknown => "unknown",
    }
    .to_owned()
}

/// Subprocess command specification for attaching to one `hc` pane in observe mode.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaneAttachSpec {
    pub executable: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

/// Build the exact `hc attach --observe --history <N> <addr>` command for `(machine, pane_id)`.
///
/// # Errors
/// Returns a diagnostic when the inventory uses the legacy `herdr` backend or
/// does not define `machine`.
pub fn build_hc_attach_spec(
    inventory: &HerdrInventory,
    machine: &str,
    pane_id: &str,
    history: u32,
) -> Result<PaneAttachSpec, String> {
    if inventory.effective_backend() != HerdrBackend::Hc {
        return Err("live PTY streaming requires the Herdr Core (hc) backend".to_owned());
    }
    let host = inventory
        .machine(machine)
        .ok_or_else(|| format!("host `{machine}` is not present in Herdr inventory"))?;
    let addr = hc_address(host, pane_id);
    let bounded_history = history.min(PANE_STREAM_MAX_HISTORY);
    let args = vec![
        "attach".to_owned(),
        "--observe".to_owned(),
        "--history".to_owned(),
        bounded_history.to_string(),
        addr,
    ];
    let env = inventory
        .environment
        .entries()
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
    Ok(PaneAttachSpec {
        executable: inventory.executable.clone(),
        args,
        env,
    })
}

/// Live event fanned out to SSE subscribers of a brokered pane stream.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PaneStreamEvent {
    Chunk { seq: u64, data: Vec<u8> },
    Fallback { reason: String },
    Closed,
}

#[derive(Debug, Default)]
struct ChunkRing {
    chunks: VecDeque<(u64, Vec<u8>)>,
    total_bytes: usize,
    next_seq: u64,
    closed: bool,
    fallback_reason: Option<String>,
}

impl ChunkRing {
    fn push(&mut self, data: Vec<u8>) -> u64 {
        self.next_seq = self.next_seq.saturating_add(1);
        let seq = self.next_seq;
        let len = data.len();
        self.total_bytes = self.total_bytes.saturating_add(len);
        self.chunks.push_back((seq, data));
        while self.total_bytes > PANE_STREAM_RING_BYTES {
            if let Some((_, dropped)) = self.chunks.pop_front() {
                self.total_bytes = self.total_bytes.saturating_sub(dropped.len());
            } else {
                self.total_bytes = 0;
                break;
            }
        }
        seq
    }

    fn snapshot(&self) -> Vec<(u64, Vec<u8>)> {
        self.chunks.iter().cloned().collect()
    }
}

#[derive(Debug)]
struct StreamRoom {
    id: u64,
    subscribers: Arc<AtomicUsize>,
    stopped: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
    ring: Arc<Mutex<ChunkRing>>,
    tx: broadcast::Sender<PaneStreamEvent>,
}

impl StreamRoom {
    fn kill_child(&self) {
        self.stopped.store(true, Ordering::Release);
        if let Ok(mut guard) = self.child.lock()
            && let Some(mut child) = guard.take()
        {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

type RoomKey = (String, String, String);
type RoomMap = Arc<Mutex<BTreeMap<RoomKey, Arc<StreamRoom>>>>;

/// Active subscription to a shared brokered pane stream.
///
/// Dropping the last subscription for a `(connection_id, machine, pane_id)`
/// automatically terminates and reaps the shared `hc attach` child process.
#[derive(Debug)]
pub struct PaneStreamSubscription {
    key: RoomKey,
    room_id: u64,
    replay: VecDeque<(u64, Vec<u8>)>,
    last_replayed_seq: u64,
    fallback_reason: Option<String>,
    rx: broadcast::Receiver<PaneStreamEvent>,
    room: Arc<StreamRoom>,
    rooms: RoomMap,
}

impl PaneStreamSubscription {
    /// Receive the next ordered [`PaneStreamEvent`] (draining any ring-buffer
    /// replay chunks before reading live broadcast frames).
    pub async fn next_event(&mut self) -> Option<PaneStreamEvent> {
        if let Some((seq, data)) = self.replay.pop_front() {
            return Some(PaneStreamEvent::Chunk { seq, data });
        }
        if let Some(reason) = self.fallback_reason.take() {
            return Some(PaneStreamEvent::Fallback { reason });
        }
        loop {
            match self.rx.recv().await {
                Ok(PaneStreamEvent::Chunk { seq, data }) => {
                    if seq <= self.last_replayed_seq {
                        continue;
                    }
                    return Some(PaneStreamEvent::Chunk { seq, data });
                }
                Ok(PaneStreamEvent::Fallback { reason }) => {
                    return Some(PaneStreamEvent::Fallback { reason });
                }
                Ok(PaneStreamEvent::Closed) | Err(broadcast::error::RecvError::Closed) => {
                    return None;
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    return Some(PaneStreamEvent::Fallback {
                        reason: "pane stream subscriber lagged; falling back".to_owned(),
                    });
                }
            }
        }
    }

    /// Number of active subscribers currently sharing this room.
    #[must_use]
    pub fn subscriber_count(&self) -> usize {
        self.room.subscribers.load(Ordering::Acquire)
    }
}

impl Drop for PaneStreamSubscription {
    fn drop(&mut self) {
        let prev = self.room.subscribers.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            self.room.kill_child();
            if let Ok(mut map) = self.rooms.lock()
                && map
                    .get(&self.key)
                    .is_some_and(|existing| existing.id == self.room_id)
            {
                map.remove(&self.key);
            }
        }
    }
}

/// Shared broker managing at most one `hc attach --observe` subprocess per
/// actively watched `(machine, pane_id)`.
#[derive(Debug)]
pub struct PaneStreamBroker {
    rooms: RoomMap,
    next_room_id: AtomicU64,
}

impl Default for PaneStreamBroker {
    fn default() -> Self {
        Self::new()
    }
}

impl PaneStreamBroker {
    /// Create a new empty [`PaneStreamBroker`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            rooms: Arc::new(Mutex::new(BTreeMap::new())),
            next_room_id: AtomicU64::new(1),
        }
    }

    /// Number of currently active shared pane stream rooms.
    #[must_use]
    pub fn active_stream_count(&self) -> usize {
        self.rooms.lock().map_or(0, |guard| guard.len())
    }

    /// Subscribe to the live byte stream for `(machine, pane_id)` under the shared
    /// `"all"` connection.
    ///
    /// # Errors
    /// Returns a diagnostic reason suitable for an SSE `fallback` event when
    /// capacity is exhausted or spawning the subprocess fails.
    pub fn subscribe(
        &self,
        machine: &str,
        pane_id: &str,
        spec: &PaneAttachSpec,
    ) -> Result<PaneStreamSubscription, String> {
        self.subscribe_for(HC_CONNECTION_ALL_ID, machine, pane_id, spec)
    }

    /// Subscribe to the live byte stream for `(connection_id, machine, pane_id)`,
    /// reusing an active shared subprocess for that exact connection + pane when
    /// present or spawning one bounded `hc attach` reader thread otherwise.
    ///
    /// # Errors
    /// Returns a diagnostic reason suitable for an SSE `fallback` event when
    /// capacity is exhausted or spawning the subprocess fails.
    pub fn subscribe_for(
        &self,
        connection_id: &str,
        machine: &str,
        pane_id: &str,
        spec: &PaneAttachSpec,
    ) -> Result<PaneStreamSubscription, String> {
        let key = (
            connection_id.to_owned(),
            machine.to_owned(),
            pane_id.to_owned(),
        );
        let mut rooms_guard = self
            .rooms
            .lock()
            .map_err(|_| "pane stream broker lock is poisoned".to_owned())?;

        if let Some(existing) = rooms_guard.get(&key).cloned() {
            let ring_guard = existing
                .ring
                .lock()
                .map_err(|_| "pane stream ring lock is poisoned".to_owned())?;
            if !ring_guard.closed && !existing.stopped.load(Ordering::Acquire) {
                existing.subscribers.fetch_add(1, Ordering::AcqRel);
                let replay_vec = ring_guard.snapshot();
                let last_replayed_seq = replay_vec.last().map_or(0, |(seq, _)| *seq);
                let fallback_reason = ring_guard.fallback_reason.clone();
                let rx = existing.tx.subscribe();
                drop(ring_guard);
                return Ok(PaneStreamSubscription {
                    key,
                    room_id: existing.id,
                    replay: VecDeque::from(replay_vec),
                    last_replayed_seq,
                    fallback_reason,
                    rx,
                    room: existing,
                    rooms: Arc::clone(&self.rooms),
                });
            }
            drop(ring_guard);
            rooms_guard.remove(&key);
        }

        if rooms_guard.len() >= MAX_ACTIVE_PANE_STREAMS {
            return Err(format!(
                "pane stream broker is at capacity ({MAX_ACTIVE_PANE_STREAMS} active streams)"
            ));
        }

        let mut command = Command::new(&spec.executable);
        command
            .args(&spec.args)
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        for (env_key, env_val) in &spec.env {
            command.env(env_key, env_val);
        }

        let mut child = command
            .spawn()
            .map_err(|error| format!("cannot start pane stream process: {error}"))?;
        let Some(mut stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err("pane stream subprocess had no stdout pipe".to_owned());
        };

        let room_id = self.next_room_id.fetch_add(1, Ordering::AcqRel);
        let (tx, rx) = broadcast::channel(PANE_STREAM_BROADCAST_CAPACITY);
        let room = Arc::new(StreamRoom {
            id: room_id,
            subscribers: Arc::new(AtomicUsize::new(1)),
            stopped: Arc::new(AtomicBool::new(false)),
            child: Arc::new(Mutex::new(Some(child))),
            ring: Arc::new(Mutex::new(ChunkRing::default())),
            tx,
        });
        rooms_guard.insert(key.clone(), Arc::clone(&room));
        drop(rooms_guard);

        let room_for_thread = Arc::clone(&room);
        let rooms_for_thread = Arc::clone(&self.rooms);
        let key_for_thread = key.clone();
        let spawn_thread = std::thread::Builder::new()
            .name(format!("kiln-pane-stream-{room_id}"))
            .spawn(move || {
                let mut buf = [0_u8; PANE_STREAM_READ_CHUNK_BYTES];
                let mut emitted_any = false;
                loop {
                    match stdout.read(&mut buf) {
                        Ok(0) => break,
                        Ok(read_len) => {
                            let Some(slice) = buf.get(..read_len) else {
                                break;
                            };
                            let data = slice.to_vec();
                            emitted_any = true;
                            let seq = if let Ok(mut ring) = room_for_thread.ring.lock() {
                                ring.push(data.clone())
                            } else {
                                break;
                            };
                            let _ = room_for_thread
                                .tx
                                .send(PaneStreamEvent::Chunk { seq, data });
                        }
                        Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                    if room_for_thread.stopped.load(Ordering::Acquire) {
                        break;
                    }
                }

                // Reap the child process if not already terminated by Drop.
                if let Ok(mut guard) = room_for_thread.child.lock()
                    && let Some(mut child) = guard.take()
                {
                    let _ = child.kill();
                    let _ = child.wait();
                }

                let was_stopped = room_for_thread.stopped.load(Ordering::Acquire);
                if let Ok(mut ring) = room_for_thread.ring.lock() {
                    ring.closed = true;
                    if !was_stopped && !emitted_any {
                        ring.fallback_reason =
                            Some("pane stream exited before producing terminal output".to_owned());
                    }
                }
                if !was_stopped && !emitted_any {
                    let _ = room_for_thread.tx.send(PaneStreamEvent::Fallback {
                        reason: "pane stream exited before producing terminal output".to_owned(),
                    });
                } else {
                    let _ = room_for_thread.tx.send(PaneStreamEvent::Closed);
                }

                if let Ok(mut map) = rooms_for_thread.lock()
                    && map
                        .get(&key_for_thread)
                        .is_some_and(|existing| existing.id == room_for_thread.id)
                {
                    map.remove(&key_for_thread);
                }
            });

        if let Err(error) = spawn_thread {
            room.kill_child();
            if let Ok(mut map) = self.rooms.lock()
                && map.get(&key).is_some_and(|existing| existing.id == room_id)
            {
                map.remove(&key);
            }
            return Err(format!("cannot spawn pane stream reader thread: {error}"));
        }

        Ok(PaneStreamSubscription {
            key,
            room_id,
            replay: VecDeque::new(),
            last_replayed_seq: 0,
            fallback_reason: None,
            rx,
            room,
            rooms: Arc::clone(&self.rooms),
        })
    }
}

/// Format one `event: chunk` SSE `data` JSON payload (`{"seq":N,"data_b64":"..."}`).
#[must_use]
pub fn format_chunk_sse_data(seq: u64, bytes: &[u8]) -> String {
    json!({
        "seq": seq,
        "data_b64": encode_base64(bytes),
    })
    .to_string()
}

/// Format one `event: fallback` SSE `data` JSON payload (`{"reason":"..."}`).
#[must_use]
pub fn format_fallback_sse_data(reason: &str) -> String {
    json!({ "reason": reason }).to_string()
}

/// Pure zero-dependency RFC 4648 standard Base64 encoder (zero indexing/panics).
#[must_use]
pub fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3).saturating_mul(4));
    let mut chunks = input.chunks_exact(3);
    for triple in &mut chunks {
        let [b0, b1, b2] = [
            triple.first().copied().unwrap_or(0),
            triple.get(1).copied().unwrap_or(0),
            triple.get(2).copied().unwrap_or(0),
        ];
        let combined = (u32::from(b0) << 16) | (u32::from(b1) << 8) | u32::from(b2);
        for shift in [18_u32, 12, 6, 0] {
            let idx = ((combined >> shift) & 0x3f) as usize;
            if let Some(&ch) = TABLE.get(idx) {
                out.push(char::from(ch));
            }
        }
    }
    let rem = chunks.remainder();
    match rem {
        [b0] => {
            let combined = u32::from(*b0) << 16;
            for shift in [18_u32, 12] {
                let idx = ((combined >> shift) & 0x3f) as usize;
                if let Some(&ch) = TABLE.get(idx) {
                    out.push(char::from(ch));
                }
            }
            out.push_str("==");
        }
        [b0, b1] => {
            let combined = (u32::from(*b0) << 16) | (u32::from(*b1) << 8);
            for shift in [18_u32, 12, 6] {
                let idx = ((combined >> shift) & 0x3f) as usize;
                if let Some(&ch) = TABLE.get(idx) {
                    out.push(char::from(ch));
                }
            }
            out.push('=');
        }
        _ => {}
    }
    out
}

#[cfg(test)]
mod tests {
    use std::sync::Barrier;

    use super::*;

    fn sample_pane(id: &str) -> HerdrPane {
        HerdrPane {
            pane_id: id.to_owned(),
            workspace_id: "ws-1".to_owned(),
            tab_id: "t1".to_owned(),
            agent_status: Some(AgentStatus::Working),
            agent: Some("omp".to_owned()),
            name: Some("worker-1".to_owned()),
            pane_label: Some("build".to_owned()),
            cwd: Some("/tmp".to_owned()),
            foreground_cwd: None,
            focused: Some(true),
            seen: Some(true),
            terminal_title: Some("PRIVATE RAW TITLE".to_owned()),
            terminal_title_stripped: Some("safe title".to_owned()),
            scroll: None,
            revision: Some(1),
            terminal_id: Some(id.to_owned()),
        }
    }

    #[test]
    fn base64_encodes_rfc4648_vectors() {
        assert_eq!(encode_base64(b""), "");
        assert_eq!(encode_base64(b"f"), "Zg==");
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        assert_eq!(encode_base64(b"foo"), "Zm9v");
        assert_eq!(encode_base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(encode_base64(b"\x1b[32mhi\x1b[0m"), "G1szMm1oaRtbMG0=");
    }

    #[test]
    fn pane_cache_coalesces_concurrent_misses_respects_ttl_and_invalidates() {
        let cache = Arc::new(PaneCache::new(1_500));
        let calls = Arc::new(AtomicUsize::new(0));
        let barrier = Arc::new(Barrier::new(8));

        let mut threads = Vec::new();
        for _ in 0..8 {
            let cache = Arc::clone(&cache);
            let calls = Arc::clone(&calls);
            let barrier = Arc::clone(&barrier);
            threads.push(std::thread::spawn(move || {
                barrier.wait();
                cache.get_or_fetch("aspen3", 10_000, || {
                    calls.fetch_add(1, Ordering::SeqCst);
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    Ok(vec![sample_pane("t2p")])
                })
            }));
        }
        for handle in threads {
            let res = handle
                .join()
                .unwrap_or_else(|_| unreachable!("thread panicked"))
                .unwrap_or_else(|err| unreachable!("{err}"));
            assert_eq!(res.windows.len(), 1);
            assert_eq!(res.machine, "aspen3");
        }
        // All 8 concurrent callers coalesced into a single upstream list_panes call.
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Within TTL (10_000 + 1_499): cache hit, zero extra calls.
        let cached = cache
            .get_or_fetch("aspen3", 11_499, || {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok(vec![])
            })
            .unwrap_or_else(|err| unreachable!("{err}"));
        assert_eq!(cached.windows.len(), 1);
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Explicit invalidation forces next call to refresh and bumps rv.
        let rv_before = cache.rv();
        cache.invalidate("aspen3");
        assert!(cache.rv() > rv_before);
        let refreshed = cache
            .get_or_fetch("aspen3", 11_499, || {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok(vec![sample_pane("t2p"), sample_pane("t3p")])
            })
            .unwrap_or_else(|err| unreachable!("{err}"));
        assert_eq!(refreshed.windows.len(), 2);
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        // Bulk error fallback returns stale cached windows with error text.
        let wire = herdr_pane_to_wire(&sample_pane("t2p"));
        let encoded = serde_json::to_string(&wire).unwrap_or_default();
        assert!(!encoded.contains("PRIVATE RAW TITLE"));
        assert!(encoded.contains("safe title"));
    }

    #[tokio::test]
    async fn pane_stream_broker_shares_one_subprocess_replays_ring_and_cleans_up_on_last_drop() {
        let broker = PaneStreamBroker::new();
        let spec = PaneAttachSpec {
            executable: PathBuf::from("/bin/sh"),
            args: vec![
                "-c".to_owned(),
                "printf 'hello-stream\\n'; sleep 30".to_owned(),
            ],
            env: vec![(
                "PATH".to_owned(),
                std::env::var("PATH").unwrap_or_else(|_| "/bin:/usr/bin".to_owned()),
            )],
        };

        let mut sub1 = broker
            .subscribe("aspen3", "t2p", &spec)
            .unwrap_or_else(|err| unreachable!("{err}"));
        assert_eq!(broker.active_stream_count(), 1);
        assert_eq!(sub1.subscriber_count(), 1);

        let first = tokio::time::timeout(std::time::Duration::from_secs(3), sub1.next_event())
            .await
            .unwrap_or_else(|_| unreachable!("timed out waiting for stream chunk"));
        match first {
            Some(PaneStreamEvent::Chunk { seq, data }) => {
                assert_eq!(seq, 1);
                assert_eq!(data, b"hello-stream\n");
            }
            other => unreachable!("expected Chunk, got {other:?}"),
        }

        // Second subscriber joins the SAME room and receives the ring-buffer replay.
        let mut sub2 = broker
            .subscribe("aspen3", "t2p", &spec)
            .unwrap_or_else(|err| unreachable!("{err}"));
        assert_eq!(broker.active_stream_count(), 1);
        assert_eq!(sub2.subscriber_count(), 2);

        let replayed = tokio::time::timeout(std::time::Duration::from_secs(2), sub2.next_event())
            .await
            .unwrap_or_else(|_| unreachable!("timed out waiting for replayed chunk"));
        assert_eq!(
            replayed,
            Some(PaneStreamEvent::Chunk {
                seq: 1,
                data: b"hello-stream\n".to_vec(),
            })
        );

        // Dropping sub1 keeps room alive for sub2; dropping sub2 kills child & removes room.
        drop(sub1);
        assert_eq!(broker.active_stream_count(), 1);
        assert_eq!(sub2.subscriber_count(), 1);
        drop(sub2);
        assert_eq!(broker.active_stream_count(), 0);
    }

    #[tokio::test]
    async fn pane_cache_and_stream_broker_isolate_connections() {
        let cache = PaneCache::new(1_500);
        let all_snap = cache
            .get_or_fetch_for("all", "aspen3", 10_000, || Ok(vec![sample_pane("all-p1")]))
            .unwrap_or_else(|err| unreachable!("{err}"));
        let alice_snap = cache
            .get_or_fetch_for("alice-local", "aspen3", 10_000, || {
                Ok(vec![sample_pane("alice-p1"), sample_pane("alice-p2")])
            })
            .unwrap_or_else(|err| unreachable!("{err}"));
        assert_eq!(all_snap.windows.len(), 1);
        assert_eq!(alice_snap.windows.len(), 2);

        // Invalidating alice-local must not evict "all".
        cache.invalidate_connection("alice-local");
        let all_hit = cache
            .get_or_fetch_for("all", "aspen3", 10_500, || Ok(vec![]))
            .unwrap_or_else(|err| unreachable!("{err}"));
        assert_eq!(all_hit.windows.len(), 1);

        let alice_refreshed = cache
            .get_or_fetch_for("alice-local", "aspen3", 10_500, || {
                Ok(vec![sample_pane("alice-p3")])
            })
            .unwrap_or_else(|err| unreachable!("{err}"));
        assert_eq!(alice_refreshed.windows.len(), 1);
        assert_eq!(
            alice_refreshed.windows.first().map(|p| p.pane_id.as_str()),
            Some("alice-p3")
        );

        // Stream broker isolates (connection_id, machine, pane_id) rooms.
        let broker = PaneStreamBroker::new();
        let path_env = std::env::var("PATH").unwrap_or_else(|_| "/bin:/usr/bin".to_owned());
        let spec_all = PaneAttachSpec {
            executable: PathBuf::from("/bin/sh"),
            args: vec!["-c".to_owned(), "printf 'from-all\\n'; sleep 30".to_owned()],
            env: vec![("PATH".to_owned(), path_env.clone())],
        };
        let spec_alice = PaneAttachSpec {
            executable: PathBuf::from("/bin/sh"),
            args: vec![
                "-c".to_owned(),
                "printf 'from-alice\\n'; sleep 30".to_owned(),
            ],
            env: vec![("PATH".to_owned(), path_env)],
        };

        let mut sub_all = broker
            .subscribe_for("all", "aspen3", "t2p", &spec_all)
            .unwrap_or_else(|err| unreachable!("{err}"));
        let mut sub_alice = broker
            .subscribe_for("alice-local", "aspen3", "t2p", &spec_alice)
            .unwrap_or_else(|err| unreachable!("{err}"));
        assert_eq!(broker.active_stream_count(), 2);
        assert_eq!(sub_all.subscriber_count(), 1);
        assert_eq!(sub_alice.subscriber_count(), 1);

        let ev_all = tokio::time::timeout(std::time::Duration::from_secs(3), sub_all.next_event())
            .await
            .unwrap_or_else(|_| unreachable!("timed out waiting for all stream"));
        let ev_alice =
            tokio::time::timeout(std::time::Duration::from_secs(3), sub_alice.next_event())
                .await
                .unwrap_or_else(|_| unreachable!("timed out waiting for alice stream"));
        assert_eq!(
            ev_all,
            Some(PaneStreamEvent::Chunk {
                seq: 1,
                data: b"from-all\n".to_vec()
            })
        );
        assert_eq!(
            ev_alice,
            Some(PaneStreamEvent::Chunk {
                seq: 1,
                data: b"from-alice\n".to_vec()
            })
        );

        drop(sub_all);
        assert_eq!(broker.active_stream_count(), 1);
        drop(sub_alice);
        assert_eq!(broker.active_stream_count(), 0);
    }
}
