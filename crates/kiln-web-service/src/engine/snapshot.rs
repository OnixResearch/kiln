//! Immutable, version-keyed read snapshots and event-driven commit signalling.
//!
//! The durable CI state carries a monotonic `version` that advances on every
//! committed mutation. Reads that are pure functions of `(state, profile)` are
//! therefore memoised against that version as immutable [`Arc`] values: a hit
//! is a shared-lock lookup plus a refcount bump, with no re-serialisation of
//! the run set and no walk over `state.runs`. A version mismatch is the only
//! invalidation signal, so a cached value can never outlive the state it was
//! derived from.
//!
//! Commits are announced on a `tokio::sync::watch` channel so that observers
//! (the SSE coordinator watcher) wake on change instead of polling the engine
//! mutex on a timer.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, PoisonError, RwLock};

use tokio::sync::watch;

use crate::engine::{ApiResponse, Role};

/// Upper bound on memoised list responses per state generation.
const MAX_CACHED_RESPONSES: usize = 64;

/// Immutable serialised `/api/live` and `/api/events` (`ci` frame) payload for one state version.
#[derive(Debug)]
pub(crate) struct LiveSnapshot {
    pub(crate) version: u64,
    pub(crate) json: Arc<Vec<u8>>,
}

#[derive(Default)]
struct ResponseGeneration {
    version: u64,
    entries: BTreeMap<String, Arc<ApiResponse>>,
}

/// Version-keyed read cache shared by every read path of one [`crate::engine::Engine`].
pub(crate) struct ReadCache {
    live: RwLock<Option<Arc<LiveSnapshot>>>,
    responses: RwLock<ResponseGeneration>,
    hits: AtomicU64,
    misses: AtomicU64,
    commits: watch::Sender<u64>,
}

/// Cumulative read-cache hit and miss counters for one engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadCacheStats {
    pub hits: u64,
    pub misses: u64,
}

impl ReadCache {
    pub(crate) fn new(initial_version: u64) -> Self {
        let (commits, _initial_receiver) = watch::channel(initial_version);
        Self {
            live: RwLock::new(None),
            responses: RwLock::new(ResponseGeneration::default()),
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            commits,
        }
    }

    /// Announce a committed state version to every subscriber without blocking.
    pub(crate) fn announce(&self, version: u64) {
        self.commits.send_replace(version);
    }

    pub(crate) fn subscribe(&self) -> watch::Receiver<u64> {
        self.commits.subscribe()
    }

    pub(crate) fn live(
        &self,
        version: u64,
        build: impl FnOnce() -> Result<Vec<u8>, String>,
    ) -> Result<Arc<LiveSnapshot>, String> {
        if let Some(hit) = self
            .live
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .filter(|snapshot| snapshot.version == version)
        {
            self.hits.fetch_add(1, Ordering::Relaxed);
            return Ok(Arc::clone(hit));
        }
        self.misses.fetch_add(1, Ordering::Relaxed);
        let snapshot = Arc::new(LiveSnapshot {
            version,
            json: Arc::new(build()?),
        });
        *self.live.write().unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&snapshot));
        Ok(snapshot)
    }

    pub(crate) fn response(
        &self,
        version: u64,
        role: Role,
        params: &BTreeMap<&str, &str>,
        build: impl FnOnce() -> Result<ApiResponse, String>,
    ) -> Result<ApiResponse, String> {
        let key = response_key(role, params);
        let hit = self
            .responses
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .lookup(version, &key);
        if let Some(hit) = hit {
            self.hits.fetch_add(1, Ordering::Relaxed);
            return Ok(ApiResponse::clone(&hit));
        }
        self.misses.fetch_add(1, Ordering::Relaxed);
        let response = build()?;
        // Only successful bodies are memoised: error responses are cheap and must not pin state.
        if response.status == 200 {
            self.responses
                .write()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(version, key, Arc::new(response.clone()));
        }
        Ok(response)
    }

    pub(crate) fn stats(&self) -> ReadCacheStats {
        ReadCacheStats {
            hits: self.hits.load(Ordering::Relaxed),
            misses: self.misses.load(Ordering::Relaxed),
        }
    }
}

impl ResponseGeneration {
    fn lookup(&self, version: u64, key: &str) -> Option<Arc<ApiResponse>> {
        if self.version != version {
            return None;
        }
        self.entries.get(key).map(Arc::clone)
    }

    fn insert(&mut self, version: u64, key: String, response: Arc<ApiResponse>) {
        if self.version != version {
            self.entries.clear();
            self.version = version;
        }
        if self.entries.len() >= MAX_CACHED_RESPONSES {
            self.entries.clear();
        }
        self.entries.insert(key, response);
    }
}

fn response_key(role: Role, params: &BTreeMap<&str, &str>) -> String {
    let mut key = String::from(match role {
        Role::Viewer => "viewer",
        Role::Operator => "operator",
        Role::Worker => "worker",
    });
    for (name, value) in params {
        key.push('\u{1f}');
        key.push_str(name);
        key.push('=');
        key.push_str(value);
    }
    key
}

impl crate::engine::Engine {
    /// Advance the durable state version and announce it to subscribers.
    pub(crate) fn bump_version(&mut self) -> Result<u64, String> {
        let next = self
            .state
            .version
            .checked_add(1)
            .ok_or("live version exhausted")?;
        // The lease must be durable before `next` is visible to any client.
        if let Err(error) = self.store.reserve_version(next) {
            self.storage_failed = true;
            return Err(error);
        }
        self.state.version = next;
        self.read_cache.announce(next);
        Ok(next)
    }

    /// Subscribe to committed state versions (wake-on-change instead of polling).
    pub(crate) fn subscribe_versions(&self) -> watch::Receiver<u64> {
        self.read_cache.subscribe()
    }

    /// Cumulative read-cache hit and miss counters.
    #[must_use]
    pub fn read_cache_stats(&self) -> ReadCacheStats {
        self.read_cache.stats()
    }

    /// Shared handle to the immutable live snapshot for the current state version.
    pub(crate) fn live_snapshot(&self) -> Result<Arc<LiveSnapshot>, String> {
        let version = self.state.version;
        self.read_cache.live(version, || {
            let runs: Vec<crate::engine::model::RunView> = self
                .state
                .runs
                .values()
                .map(crate::engine::model::RunRecord::view)
                .collect();
            serde_json::to_vec(&serde_json::json!({
                "version": version,
                "runs": runs,
            }))
            .map_err(|_| "snapshot encoding failed".to_owned())
        })
    }

    pub(crate) fn cached_run_list(
        &self,
        params: &BTreeMap<&str, &str>,
        role: Role,
    ) -> Result<ApiResponse, String> {
        self.read_cache
            .response(self.state.version, role, params, || {
                self.run_list(params, role)
            })
    }
}
