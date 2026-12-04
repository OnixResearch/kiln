//! Coalesced per-`(connection_id, host)` terminal pane snapshot cache and wire projection.

/// Default TTL for cached per-host pane listings (1.5 seconds).
pub const DEFAULT_PANE_CACHE_TTL_MS: u64 = 1_500;
/// Maximum number of hosts retained per connection in [`PaneCache`].
pub const MAX_CACHED_HOSTS: usize = 64;
/// Maximum total `(connection_id, host)` entries retained in [`PaneCache`].
pub const MAX_CACHED_ENTRIES: usize = MAX_CACHED_HOSTS * 4;

const _: () = {
    assert!(DEFAULT_PANE_CACHE_TTL_MS > 0);
    assert!(MAX_CACHED_HOSTS > 0);
};

/// Cached pane snapshot for one fleet host.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CachedHostPanes {
    pub machine: String,
    pub windows: Vec<kiln_adapter_herdr::HerdrPane>,
    pub cached_at_ms: u64,
}

type CacheKey = (String, String);

/// Coalesced per-`(connection_id, host)` terminal pane listing cache.
#[derive(Debug)]
pub struct PaneCache {
    ttl_ms: u64,
    entries: std::sync::RwLock<std::collections::BTreeMap<CacheKey, CachedHostPanes>>,
    inflight: std::sync::Mutex<
        std::collections::BTreeMap<CacheKey, std::sync::Arc<std::sync::Mutex<()>>>,
    >,
    rv: std::sync::atomic::AtomicU64,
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
            entries: std::sync::RwLock::new(std::collections::BTreeMap::new()),
            inflight: std::sync::Mutex::new(std::collections::BTreeMap::new()),
            rv: std::sync::atomic::AtomicU64::new(1),
        }
    }

    /// Monotonic cache revision incremented on refreshes and invalidations.
    #[must_use]
    pub fn rv(&self) -> u64 {
        self.rv.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Evict cached windows for `host` under the shared `"all"` connection
    /// and advance the cache revision.
    pub fn invalidate(&self, host: &str) {
        self.invalidate_for(kiln_fleet_core::wire_types::HC_CONNECTION_ALL_ID, host);
    }

    /// Evict cached windows for `(connection_id, host)` and advance the cache revision.
    pub fn invalidate_for(&self, connection_id: &str, host: &str) {
        let key = (connection_id.to_owned(), host.to_owned());
        if let Ok(mut guard) = self.entries.write() {
            guard.remove(&key);
        }
        self.rv.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    }

    /// Evict all cached host entries belonging to `connection_id` and advance the cache revision.
    pub fn invalidate_connection(&self, connection_id: &str) {
        if let Ok(mut guard) = self.entries.write() {
            guard.retain(|(conn, _), _| conn != connection_id);
        }
        if let Ok(mut map) = self.inflight.lock() {
            map.retain(|(conn, _), lock| {
                conn != connection_id || std::sync::Arc::strong_count(lock) > 1
            });
        }
        self.rv.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    }

    /// Evict all cached host entries and advance the cache revision.
    pub fn invalidate_all(&self) {
        if let Ok(mut guard) = self.entries.write() {
            guard.clear();
        }
        self.rv.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    }

    fn entry_lock(&self, key: &CacheKey) -> std::sync::Arc<std::sync::Mutex<()>> {
        if let Ok(mut map) = self.inflight.lock() {
            if let Some(lock) = map.get(key) {
                return std::sync::Arc::clone(lock);
            }
            if map.len() >= MAX_CACHED_ENTRIES {
                map.retain(|_, lock| std::sync::Arc::strong_count(lock) > 1);
            }
            let lock = std::sync::Arc::new(std::sync::Mutex::new(()));
            map.insert(key.clone(), std::sync::Arc::clone(&lock));
            lock
        } else {
            std::sync::Arc::new(std::sync::Mutex::new(()))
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
    /// Propagates the [`kiln_adapter_herdr::HerdrFailure`] returned by `fetch`.
    pub fn get_or_fetch<F>(
        &self,
        host: &str,
        now_ms: u64,
        fetch: F,
    ) -> Result<CachedHostPanes, kiln_adapter_herdr::HerdrFailure>
    where
        F: FnOnce() -> Result<Vec<kiln_adapter_herdr::HerdrPane>, kiln_adapter_herdr::HerdrFailure>,
    {
        self.get_or_fetch_for(
            kiln_fleet_core::wire_types::HC_CONNECTION_ALL_ID,
            host,
            now_ms,
            fetch,
        )
    }

    /// Return cached panes for `(connection_id, host)` if fresh within TTL,
    /// otherwise coalesce concurrent misses behind a per-key single-flight lock
    /// and invoke `fetch`.
    ///
    /// # Errors
    /// Propagates the [`kiln_adapter_herdr::HerdrFailure`] returned by `fetch`.
    pub fn get_or_fetch_for<F>(
        &self,
        connection_id: &str,
        host: &str,
        now_ms: u64,
        fetch: F,
    ) -> Result<CachedHostPanes, kiln_adapter_herdr::HerdrFailure>
    where
        F: FnOnce() -> Result<Vec<kiln_adapter_herdr::HerdrPane>, kiln_adapter_herdr::HerdrFailure>,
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
        let mut is_changed = true;
        if let Ok(mut guard) = self.entries.write() {
            if let Some(previous) = guard.get(&key)
                && previous.windows == snapshot.windows
            {
                is_changed = false;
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
        if is_changed {
            self.rv.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        }
        Ok(snapshot)
    }

    /// Bulk-friendly fetch for `GET /v1/windows` under the shared `"all"` connection.
    pub fn get_or_fetch_bulk<F>(
        &self,
        host: &str,
        now_ms: u64,
        fetch: F,
    ) -> kiln_fleet_core::wire_types::BulkWindowsHostDto
    where
        F: FnOnce() -> Result<Vec<kiln_adapter_herdr::HerdrPane>, kiln_adapter_herdr::HerdrFailure>,
    {
        self.get_or_fetch_bulk_for(
            kiln_fleet_core::wire_types::HC_CONNECTION_ALL_ID,
            host,
            now_ms,
            fetch,
        )
    }

    /// Bulk-friendly fetch for `GET /v1/windows` scoped to `(connection_id, host)`.
    pub fn get_or_fetch_bulk_for<F>(
        &self,
        connection_id: &str,
        host: &str,
        now_ms: u64,
        fetch: F,
    ) -> kiln_fleet_core::wire_types::BulkWindowsHostDto
    where
        F: FnOnce() -> Result<Vec<kiln_adapter_herdr::HerdrPane>, kiln_adapter_herdr::HerdrFailure>,
    {
        let key = (connection_id.to_owned(), host.to_owned());
        match self.get_or_fetch_for(connection_id, host, now_ms, fetch) {
            Ok(cached) => kiln_fleet_core::wire_types::BulkWindowsHostDto {
                machine: cached.machine,
                windows: cached.windows.iter().map(herdr_pane_to_wire).collect(),
                cached_at_ms: cached.cached_at_ms,
                stale: false,
                error: None,
            },
            Err(failure) => {
                let previous = self.stale_cached(&key);
                kiln_fleet_core::wire_types::BulkWindowsHostDto {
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

/// Convert an adapter [`kiln_adapter_herdr::HerdrPane`] into the wire-safe [`kiln_fleet_core::wire_types::WireHerdrPane`] DTO,
/// deliberately omitting raw `terminal_title`.
#[must_use]
pub fn herdr_pane_to_wire(
    pane: &kiln_adapter_herdr::HerdrPane,
) -> kiln_fleet_core::wire_types::WireHerdrPane {
    kiln_fleet_core::wire_types::WireHerdrPane {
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
        scroll: pane
            .scroll
            .as_ref()
            .map(|scroll| kiln_fleet_core::wire_types::WirePaneScroll {
                offset_from_bottom: scroll.offset_from_bottom,
                max_offset_from_bottom: scroll.max_offset_from_bottom,
                viewport_rows: scroll.viewport_rows,
            }),
        revision: pane.revision,
        terminal_id: pane.terminal_id.clone(),
        status_kind: pane.status_kind.clone(),
        status_msg: pane.status_msg.clone(),
        status_progress: pane.status_progress,
        status_ms: pane.status_ms,
        turn: pane.turn,
        unseen_turns: pane.unseen_turns,
        foreground_cmd: pane.foreground_cmd.clone(),
        parent_pane_id: pane.parent_pane_id.clone(),
        osc7501_reported: pane.osc7501_reported,
        backend: None,
        listening_ports: None,
        resume_program: None,
        status_records_count: None,
    }
}

/// Convert an adapter [`kiln_adapter_rex::RexPane`] into the wire-safe
/// [`kiln_fleet_core::wire_types::WireHerdrPane`] DTO, tagging `backend = "rex"`
/// and carrying OSC 7501, redacted OSC 7577, OSC 7, listening ports, and foreground process telemetry.
#[must_use]
pub fn rex_pane_to_wire(
    pane: &kiln_adapter_rex::RexPane,
) -> kiln_fleet_core::wire_types::WireHerdrPane {
    kiln_fleet_core::wire_types::WireHerdrPane {
        pane_id: pane.block_id.clone(),
        workspace_id: if pane.session_label.is_empty() {
            pane.session_id.clone()
        } else {
            pane.session_label.clone()
        },
        tab_id: pane
            .window_id
            .clone()
            .unwrap_or_else(|| pane.session_id.clone()),
        agent_status: pane.status.map(|status| status.as_str().to_owned()),
        agent: pane.app.clone(),
        name: pane.label.clone(),
        pane_label: pane.label.clone(),
        cwd: pane.cwd.clone(),
        foreground_cwd: pane.foreground_cwd.clone(),
        focused: Some(pane.focused),
        seen: None,
        terminal_title_stripped: pane.title_stripped.clone(),
        scroll: None,
        revision: None,
        terminal_id: Some(pane.block_id.clone()),
        status_kind: pane.status_kind.clone(),
        status_msg: pane.status_msg.clone(),
        status_progress: pane.status_progress,
        status_ms: pane.status_ms,
        turn: None,
        unseen_turns: None,
        foreground_cmd: pane.foreground_cmd.clone(),
        parent_pane_id: None,
        osc7501_reported: Some(pane.osc7501_reported),
        backend: Some("rex".to_owned()),
        listening_ports: (!pane.listening_ports.is_empty()).then(|| pane.listening_ports.clone()),
        resume_program: pane.resume_program.clone(),
        status_records_count: pane.status_records_count,
    }
}

fn agent_status_label(status: kiln_adapter_herdr::AgentStatus) -> String {
    match status {
        kiln_adapter_herdr::AgentStatus::Idle => "idle",
        kiln_adapter_herdr::AgentStatus::Working => "working",
        kiln_adapter_herdr::AgentStatus::Blocked => "blocked",
        kiln_adapter_herdr::AgentStatus::Done => "done",
        kiln_adapter_herdr::AgentStatus::Unknown => "unknown",
    }
    .to_owned()
}
