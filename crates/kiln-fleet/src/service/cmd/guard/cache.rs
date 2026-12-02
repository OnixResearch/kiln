//! Local per-session guard cache and `touched` debounce persistence.

use std::io::Read as _;

/// Local guard cache entry TTL (10 minutes).
pub(crate) const GUARD_CACHE_TTL_MS: u64 = 10 * 60 * 1_000;
const MAX_CACHE_FILE_BYTES: u64 = 256 * 1_024;
const MAX_CACHE_FILE_LIMIT: usize = 256 * 1_024;
const MAX_SESSION_SLUG_LEN: usize = 48;
const MAX_CACHED_ENTRIES: usize = 128;

/// One cached unit claim held by a session.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct CachedUnit {
    pub(crate) repo: String,
    pub(crate) unit: String,
    pub(crate) claim_id: String,
    pub(crate) fence: u64,
    pub(crate) cached_at_ms: u64,
    pub(crate) expires_ms: u64,
}

/// On-disk per-session guard cache (`guard-cache/<session>.json`).
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct SessionState {
    #[serde(default = "crate::runtime::default_empty_string")]
    pub(crate) session: String,
    #[serde(default = "crate::runtime::default_empty_vec")]
    pub(crate) entries: Vec<CachedUnit>,
    #[serde(default = "crate::runtime::default_none")]
    pub(crate) last_touched_ms: Option<u64>,
}

impl SessionState {
    /// Construct an empty cache for `session`.
    #[must_use]
    pub(crate) fn for_session(session: &str) -> Self {
        Self {
            session: session.to_owned(),
            entries: Vec::new(),
            last_touched_ms: None,
        }
    }

    /// Return true if `(repo, unit)` is covered by a fresh, unexpired cached entry.
    #[must_use]
    pub(crate) fn has_live_unit(&self, repo: &str, unit: &str, now_ms: u64) -> bool {
        self.entries.iter().any(|entry| {
            entry.repo.eq_ignore_ascii_case(repo)
                && (entry.unit == unit || entry.unit == ".")
                && is_entry_live(entry, now_ms)
        })
    }

    /// Upsert one cached unit and propagate its latest fence/expiry to sibling entries
    /// sharing the same `claim_id`.
    pub(crate) fn record_unit(&mut self, incoming: CachedUnit) {
        let mut is_updated = false;
        for entry in &mut self.entries {
            if entry.claim_id == incoming.claim_id {
                entry.fence = incoming.fence;
                entry.expires_ms = incoming.expires_ms;
            }
            if entry.repo.eq_ignore_ascii_case(&incoming.repo) && entry.unit == incoming.unit {
                *entry = incoming.clone();
                is_updated = true;
            }
        }
        if !is_updated {
            if self.entries.len() >= MAX_CACHED_ENTRIES {
                self.entries.remove(0);
            }
            self.entries.push(incoming);
        }
    }

    /// Drop expired or TTL-stale cached entries.
    pub(crate) fn prune_stale(&mut self, now_ms: u64) {
        self.entries.retain(|entry| is_entry_live(entry, now_ms));
    }

    /// Find the most recently cached live `(claim_id, fence)` optionally filtered by `repo`.
    #[must_use]
    pub(crate) fn active_claim_for(
        &self,
        repo: Option<&str>,
        now_ms: u64,
    ) -> Option<(String, u64)> {
        self.entries
            .iter()
            .filter(|entry| is_entry_live(entry, now_ms))
            .filter(|entry| repo.is_none_or(|wanted| entry.repo.eq_ignore_ascii_case(wanted)))
            .max_by_key(|entry| entry.cached_at_ms)
            .map(|entry| (entry.claim_id.clone(), entry.fence))
    }

    /// Return true if a `touched` post occurred within `debounce_secs`.
    #[must_use]
    pub(crate) fn is_touch_debounced(&self, now_ms: u64, debounce_secs: u64) -> bool {
        if debounce_secs == 0 {
            return false;
        }
        let Some(last) = self.last_touched_ms else {
            return false;
        };
        let window_ms = debounce_secs.saturating_mul(1_000);
        now_ms < last.saturating_add(window_ms)
    }

    /// Record a successful `touched` report timestamp and optional updated fence.
    pub(crate) fn record_touched(&mut self, now_ms: u64, claim_id: &str, new_fence: Option<u64>) {
        self.last_touched_ms = Some(now_ms);
        if let Some(fence) = new_fence {
            for entry in &mut self.entries {
                if entry.claim_id == claim_id {
                    entry.fence = fence;
                }
            }
        }
    }
}

fn is_entry_live(entry: &CachedUnit, now_ms: u64) -> bool {
    let ttl_deadline = entry.cached_at_ms.saturating_add(GUARD_CACHE_TTL_MS);
    now_ms < ttl_deadline && (entry.expires_ms == 0 || now_ms < entry.expires_ms)
}

/// Resolve `$XDG_STATE_HOME/kiln/guard-cache` or `$HOME/.local/state/kiln/guard-cache`.
#[must_use]
pub(crate) fn default_dir() -> Option<std::path::PathBuf> {
    if let Some(xdg) = crate::runtime::env_var("XDG_STATE_HOME") {
        let trimmed = xdg.trim();
        if !trimmed.is_empty() {
            return Some(
                std::path::Path::new(trimmed)
                    .join("kiln")
                    .join("guard-cache"),
            );
        }
    }
    let home = crate::runtime::env_var("HOME")?;
    let trimmed = home.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(
        std::path::Path::new(trimmed)
            .join(".local")
            .join("state")
            .join("kiln")
            .join("guard-cache"),
    )
}

/// Build the safe `<dir>/<session>.json` path without allowing path traversal.
#[must_use]
pub(crate) fn path_in(dir: &std::path::Path, session: &str) -> std::path::PathBuf {
    dir.join(format!("{}.json", sanitize_session_key(session)))
}

fn sanitize_session_key(session: &str) -> String {
    let trimmed = session.trim();
    let is_safe = !trimmed.is_empty()
        && trimmed.len() <= MAX_SESSION_SLUG_LEN
        && trimmed != "."
        && trimmed != ".."
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    if is_safe {
        return trimmed.to_owned();
    }
    let prefix: String = trimmed
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' {
                ch
            } else {
                '_'
            }
        })
        .take(24)
        .collect();
    let hash = blake3::hash(trimmed.as_bytes()).to_hex();
    let short_hash = hash.as_str().get(..12).unwrap_or("000000000000");
    if prefix.is_empty() {
        format!("sess-{short_hash}")
    } else {
        format!("{prefix}-{short_hash}")
    }
}

/// Load the cache file at `path`, returning an empty session state on missing or corrupt data.
#[must_use]
pub(crate) fn load_from(path: &std::path::Path, session: &str) -> SessionState {
    let Ok(file) = std::fs::File::open(path) else {
        return SessionState::for_session(session);
    };
    let mut bytes = Vec::new();
    if file
        .take(MAX_CACHE_FILE_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)
        .is_err()
        || bytes.len() > MAX_CACHE_FILE_LIMIT
    {
        return SessionState::for_session(session);
    }
    let mut cache = serde_json::from_slice::<SessionState>(&bytes)
        .unwrap_or_else(|_| SessionState::for_session(session));
    if cache.session.is_empty() {
        cache.session = session.to_owned();
    }
    cache
}

/// Persist `cache` to `path`, creating parent directories as needed.
pub(crate) fn save_to(path: &std::path::Path, cache: &SessionState) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|err| format!("failed to create guard cache dir: {err}"))?;
    }
    let payload = serde_json::to_vec_pretty(cache)
        .map_err(|err| format!("failed to encode guard cache: {err}"))?;
    std::fs::write(path, payload).map_err(|err| format!("failed to write guard cache: {err}"))
}

/// Delete the guard cache file for a session if present.
pub(crate) fn remove_at(path: &std::path::Path) {
    if let Err(err) = std::fs::remove_file(path)
        && err.kind() != std::io::ErrorKind::NotFound
    {
        // Ignore non-fatal cache cleanup failure.
    }
}
