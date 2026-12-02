//! Bounded deterministic replay log, runtime state container, and determinism verifier.

/// Bounded deterministic replay trace of `(seq, action_digest, resulting_effects)`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ReplayLog {
    pub(super) entries: alloc::vec::Vec<super::UiReplayEntry>,
    capacity: usize,
    dropped_count: u64,
}

const DEFAULT_REPLAY_CAPACITY_U32: u32 = 512;
const MAX_REPLAY_CAPACITY_U32: u32 = 4_096;

impl Default for ReplayLog {
    fn default() -> Self {
        Self::new(DEFAULT_REPLAY_CAPACITY_U32)
    }
}

impl ReplayLog {
    /// Create a bounded replay log retaining up to `capacity.min(MAX_REPLAY_CAPACITY_CAP)` entries.
    #[must_use]
    pub fn new(capacity: u32) -> Self {
        let requested = usize::try_from(capacity).unwrap_or(super::MAX_REPLAY_CAPACITY_CAP);
        Self {
            entries: alloc::vec::Vec::new(),
            capacity: requested.min(super::MAX_REPLAY_CAPACITY_CAP),
            dropped_count: 0,
        }
    }

    /// Append one replay entry, evicting the oldest entry if at capacity.
    pub fn record(&mut self, entry: super::UiReplayEntry) {
        if self.capacity == 0 {
            self.dropped_count = self.dropped_count.saturating_add(1);
            return;
        }
        if self.entries.len() >= self.capacity {
            self.entries.remove(0);
            self.dropped_count = self.dropped_count.saturating_add(1);
        }
        self.entries.push(entry);
    }

    /// Borrow retained replay entries in chronological sequence order.
    #[must_use]
    pub fn entries(&self) -> &[super::UiReplayEntry] {
        &self.entries
    }

    /// Number of currently retained entries.
    #[must_use]
    pub fn len(&self) -> u32 {
        u32::try_from(self.entries.len()).unwrap_or(MAX_REPLAY_CAPACITY_U32)
    }

    /// Returns `true` when no entries are currently retained.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Configured maximum retained entry bound.
    #[must_use]
    pub fn capacity(&self) -> u32 {
        u32::try_from(self.capacity).unwrap_or(MAX_REPLAY_CAPACITY_U32)
    }

    /// Number of oldest entries evicted due to the capacity bound.
    #[must_use]
    pub const fn dropped_count(&self) -> u64 {
        self.dropped_count
    }

    /// Compute a deterministic 128-bit hex digest over the entire retained trace.
    #[must_use]
    pub fn trace_digest(&self) -> alloc::string::String {
        let mut h = super::fnv::ReplayHasher::new(b"trace");
        h.update_u64(self.capacity as u64);
        h.update_u64(self.dropped_count);
        h.update_u64(self.entries.len() as u64);
        for entry in &self.entries {
            h.update_u64(entry.seq);
            h.update_u64(entry.now_ms);
            h.update_str(&entry.action_digest);
            h.update_str(&entry.state_digest);
            h.update_u64(entry.resulting_effects.len() as u64);
            for effect in &entry.resulting_effects {
                super::fnv::hash_effect(&mut h, effect);
            }
        }
        h.finalize_hex()
    }
}

/// Complete Elm runtime state wrapping [`crate::desk::WorkspaceState`], control-plane projections,
/// watch cursor, dock focus, and bounded [`ReplayLog`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RuntimeState {
    pub workspace: crate::desk::WorkspaceState,
    pub control_plane: crate::admin::ControlPlaneProjection,
    pub focused_panel: crate::geom::DockPanelId,
    pub last_rv: u64,
    pub watch_active: bool,
    pub resync_pending: bool,
    pub replay_log: ReplayLog,
    pub next_seq: u64,
}

impl Default for RuntimeState {
    fn default() -> Self {
        Self::new(1280)
    }
}

impl RuntimeState {
    /// Initialize a clean deterministic runtime sized for `width_px`.
    #[must_use]
    pub fn new(width_px: u16) -> Self {
        Self {
            workspace: crate::desk::WorkspaceState::new(width_px),
            control_plane: crate::admin::ControlPlaneProjection::default(),
            focused_panel: crate::geom::DockPanelId::Fleet,
            last_rv: 0,
            watch_active: false,
            resync_pending: false,
            replay_log: ReplayLog::default(),
            next_seq: 1,
        }
    }

    /// Initialize a clean runtime with an explicit [`ReplayLog`] capacity bound.
    #[must_use]
    pub fn with_replay_capacity(width_px: u16, capacity: u32) -> Self {
        let mut state = Self::new(width_px);
        state.replay_log = ReplayLog::new(capacity);
        state
    }

    /// Compute a deterministic 128-bit hex digest of the semantic runtime state
    /// (excluding the replay log itself so each recorded step commits to post-step state).
    #[must_use]
    pub fn state_digest(&self) -> alloc::string::String {
        super::fnv::digest_state(self)
    }
}

/// Error returned when two replay runs diverge in state or emitted effects.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum ReplayDeterminismError {
    EntryCountMismatch {
        left: usize,
        right: usize,
    },
    EntryDivergence {
        index: usize,
        seq: u64,
    },
    FinalStateDivergence {
        left_digest: alloc::string::String,
        right_digest: alloc::string::String,
    },
}

/// Compare two [`ReplayLog`]s entry-by-entry for exact replay determinism.
pub fn verify_replay_logs_equal(
    left: &ReplayLog,
    right: &ReplayLog,
) -> Result<(), ReplayDeterminismError> {
    if left.entries.len() != right.entries.len() {
        return Err(ReplayDeterminismError::EntryCountMismatch {
            left: left.entries.len(),
            right: right.entries.len(),
        });
    }
    for (index, (l, r)) in left
        .entries()
        .iter()
        .zip(right.entries().iter())
        .enumerate()
    {
        if l != r {
            return Err(ReplayDeterminismError::EntryDivergence { index, seq: l.seq });
        }
    }
    if left.trace_digest() != right.trace_digest() {
        return Err(ReplayDeterminismError::FinalStateDivergence {
            left_digest: left.trace_digest(),
            right_digest: right.trace_digest(),
        });
    }
    Ok(())
}

/// Replay `actions` twice from identical clones of `initial` and prove both runs yield
/// byte-identical final state digests and identical [`ReplayLog`] traces.
pub fn verify_replay_determinism(
    initial: &RuntimeState,
    actions: &[(super::RuntimeAction, u64)],
) -> Result<ReplayLog, ReplayDeterminismError> {
    let mut left = initial.clone();
    let mut right = initial.clone();
    for (action, now_ms) in actions {
        let _ = super::reduce_with_effects(&mut left, action.clone(), *now_ms);
        let _ = super::reduce_with_effects(&mut right, action.clone(), *now_ms);
    }
    verify_replay_logs_equal(&left.replay_log, &right.replay_log)?;
    let left_digest = left.state_digest();
    let right_digest = right.state_digest();
    if left_digest != right_digest {
        return Err(ReplayDeterminismError::FinalStateDivergence {
            left_digest,
            right_digest,
        });
    }
    Ok(left.replay_log)
}
