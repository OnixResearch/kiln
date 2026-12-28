//! Typed `/v1/watch` SSE push delta state machine with HTTP `410 Gone`
//! (`resync_required`) `/v1/snapshot` recovery.
//!
//! Tracks monotonic `rv` progress across `Added`, `Modified`, `Deleted`, and
//! `Bookmark` frames and fails closed on stale/regressed `rv` or resync loops.
// r[impl kiln.eco.fleet.herdr_watch_push]

use serde::{Deserialize, Serialize};

/// Maximum permitted consecutive `410 Gone` resync cycles without intervening
/// delta progress before failing closed.
pub const MAX_CONSECUTIVE_WATCH_RESYNCS: u32 = 3;
/// Maximum byte length accepted for a single SSE watch delta frame.
pub const MAX_WATCH_FRAME_BYTES: usize = 64 * 1_024;

/// Typed SSE watch delta event kind emitted by `/v1/watch?since=<rv>`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchDeltaKind {
    Added,
    Modified,
    Deleted,
    Bookmark,
}

/// One typed watch delta frame received from `/v1/watch`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WatchDeltaFrame {
    pub rv: u64,
    pub kind: WatchDeltaKind,
    #[serde(default)]
    pub resource: String,
    #[serde(default)]
    pub payload: serde_json::Value,
}

/// Bounded `/v1/snapshot` re-seed response applied after HTTP `410 Gone`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WatchSnapshotSeed {
    pub rv: u64,
    pub claims_count: usize,
    pub machines_count: usize,
    pub work_count: usize,
}

/// Action required by the watch subscriber shell after processing a response or SSE frame.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WatchSyncAction {
    /// Applied delta incrementally; continue reading SSE stream at `next_since_rv`.
    Continue { next_since_rv: u64 },
    /// Server returned HTTP `410 Gone` (`resync_required`); fetch ONE `/v1/snapshot`
    /// and pass it to [`WatchSyncState::apply_snapshot`].
    FetchSnapshot { stale_since_rv: u64 },
}

/// Fail-closed error returned by [`WatchSyncState`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WatchSyncError {
    FrameTooLarge { bytes: usize, limit: usize },
    MalformedFrame(String),
    RegressedResourceVersion { observed: u64, current: u64 },
    SnapshotRequiredBeforeDeltas,
    UnexpectedHttpStatus { status: u16, code: Option<String> },
    ResyncLoopExceeded { attempts: u32, limit: u32 },
}

/// Stateful watch subscriber cursor enforcing monotonic `rv` and `410 Gone` snapshot recovery.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WatchSyncState {
    current_rv: u64,
    awaiting_snapshot: bool,
    consecutive_resyncs: u32,
    applied_deltas: u64,
    completed_resyncs: u64,
}

impl WatchSyncState {
    /// Initialize a watch subscriber starting from `initial_rv`.
    #[must_use]
    pub const fn new(initial_rv: u64) -> Self {
        Self {
            current_rv: initial_rv,
            awaiting_snapshot: false,
            consecutive_resyncs: 0,
            applied_deltas: 0,
            completed_resyncs: 0,
        }
    }

    /// Current highest observed `rv` used for `/v1/watch?since=<rv>`.
    #[must_use]
    pub const fn current_rv(&self) -> u64 {
        self.current_rv
    }

    /// Whether the subscriber is currently blocked pending a `/v1/snapshot` re-seed.
    #[must_use]
    pub const fn awaiting_snapshot(&self) -> bool {
        self.awaiting_snapshot
    }

    /// Total incremental delta frames applied.
    #[must_use]
    pub const fn applied_deltas(&self) -> u64 {
        self.applied_deltas
    }

    /// Total `410 Gone` -> `/v1/snapshot` recoveries completed.
    #[must_use]
    pub const fn completed_resyncs(&self) -> u64 {
        self.completed_resyncs
    }

    /// Parse and validate one bounded JSON SSE `data:` payload into a [`WatchDeltaFrame`].
    ///
    /// # Errors
    /// Returns [`WatchSyncError::FrameTooLarge`] or [`WatchSyncError::MalformedFrame`].
    pub fn parse_sse_data_frame(raw: &str) -> Result<WatchDeltaFrame, WatchSyncError> {
        if raw.len() > MAX_WATCH_FRAME_BYTES {
            return Err(WatchSyncError::FrameTooLarge {
                bytes: raw.len(),
                limit: MAX_WATCH_FRAME_BYTES,
            });
        }
        serde_json::from_str(raw).map_err(|err| WatchSyncError::MalformedFrame(err.to_string()))
    }

    /// Classify an HTTP status returned when opening `/v1/watch?since=<rv>`.
    ///
    /// HTTP `410 Gone` with `"resync_required"` transitions into bounded snapshot recovery.
    ///
    /// # Errors
    /// Returns [`WatchSyncError::ResyncLoopExceeded`] if consecutive `410` responses exceed
    /// [`MAX_CONSECUTIVE_WATCH_RESYNCS`], or [`WatchSyncError::UnexpectedHttpStatus`] for
    /// non-`200`/non-`410` responses.
    pub fn handle_watch_http_status(
        &mut self,
        status: u16,
        error_code: Option<&str>,
    ) -> Result<WatchSyncAction, WatchSyncError> {
        if status == 200 {
            return Ok(WatchSyncAction::Continue {
                next_since_rv: self.current_rv,
            });
        }
        if status == 410 && error_code == Some("resync_required") {
            let next_attempts = self.consecutive_resyncs.saturating_add(1);
            if next_attempts > MAX_CONSECUTIVE_WATCH_RESYNCS {
                return Err(WatchSyncError::ResyncLoopExceeded {
                    attempts: next_attempts,
                    limit: MAX_CONSECUTIVE_WATCH_RESYNCS,
                });
            }
            self.consecutive_resyncs = next_attempts;
            self.awaiting_snapshot = true;
            return Ok(WatchSyncAction::FetchSnapshot {
                stale_since_rv: self.current_rv,
            });
        }
        Err(WatchSyncError::UnexpectedHttpStatus {
            status,
            code: error_code.map(str::to_owned),
        })
    }

    /// Apply one `/v1/snapshot` re-seed response after a `410 Gone`, resetting the watch
    /// cursor to `snapshot.rv` (rejecting regressions below `current_rv`).
    ///
    /// # Errors
    /// Returns [`WatchSyncError::RegressedResourceVersion`] if `snapshot.rv < current_rv`.
    pub fn apply_snapshot(
        &mut self,
        snapshot: &WatchSnapshotSeed,
    ) -> Result<WatchSyncAction, WatchSyncError> {
        if snapshot.rv < self.current_rv {
            return Err(WatchSyncError::RegressedResourceVersion {
                observed: snapshot.rv,
                current: self.current_rv,
            });
        }
        self.current_rv = snapshot.rv;
        self.awaiting_snapshot = false;
        self.completed_resyncs = self.completed_resyncs.saturating_add(1);
        Ok(WatchSyncAction::Continue {
            next_since_rv: self.current_rv,
        })
    }

    /// Apply one incremental SSE watch delta frame, enforcing monotonic `rv` and
    /// blocking deltas while awaiting a mandatory `/v1/snapshot` re-seed.
    ///
    /// # Errors
    /// Returns [`WatchSyncError`] on pending snapshot or regressed/stale `rv`.
    pub fn apply_delta(
        &mut self,
        frame: &WatchDeltaFrame,
    ) -> Result<WatchSyncAction, WatchSyncError> {
        if self.awaiting_snapshot {
            return Err(WatchSyncError::SnapshotRequiredBeforeDeltas);
        }
        let valid_rv = match frame.kind {
            WatchDeltaKind::Bookmark => frame.rv >= self.current_rv,
            WatchDeltaKind::Added | WatchDeltaKind::Modified | WatchDeltaKind::Deleted => {
                frame.rv > self.current_rv
            }
        };
        if !valid_rv {
            return Err(WatchSyncError::RegressedResourceVersion {
                observed: frame.rv,
                current: self.current_rv,
            });
        }
        self.current_rv = frame.rv;
        self.consecutive_resyncs = 0;
        self.applied_deltas = self.applied_deltas.saturating_add(1);
        Ok(WatchSyncAction::Continue {
            next_since_rv: self.current_rv,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // r[verify kiln.eco.fleet.herdr_watch_push]
    #[test]
    fn watch_sync_applies_incremental_deltas_and_recovers_from_410_gone_snapshot() {
        let mut state = WatchSyncState::new(10);
        assert_eq!(
            state.handle_watch_http_status(200, None),
            Ok(WatchSyncAction::Continue { next_since_rv: 10 })
        );

        let added = WatchSyncState::parse_sse_data_frame(
            r#"{"rv":11,"kind":"added","resource":"claim/c1","payload":{"holder":"aspen1"}}"#,
        )
        .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(
            state.apply_delta(&added),
            Ok(WatchSyncAction::Continue { next_since_rv: 11 })
        );

        let bookmark = WatchSyncState::parse_sse_data_frame(
            r#"{"rv":11,"kind":"bookmark","resource":"","payload":null}"#,
        )
        .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(
            state.apply_delta(&bookmark),
            Ok(WatchSyncAction::Continue { next_since_rv: 11 })
        );

        // Stale or regressed rv on Added/Modified/Deleted fails closed.
        let stale = WatchDeltaFrame {
            rv: 11,
            kind: WatchDeltaKind::Modified,
            resource: "claim/c1".to_owned(),
            payload: serde_json::Value::Null,
        };
        assert_eq!(
            state.apply_delta(&stale),
            Err(WatchSyncError::RegressedResourceVersion {
                observed: 11,
                current: 11,
            })
        );

        // HTTP 410 Gone (resync_required) forces one bounded /v1/snapshot re-seed.
        assert_eq!(
            state.handle_watch_http_status(410, Some("resync_required")),
            Ok(WatchSyncAction::FetchSnapshot { stale_since_rv: 11 })
        );
        assert!(state.awaiting_snapshot());

        // Deltas cannot bypass mandatory snapshot recovery.
        let skipped = WatchDeltaFrame {
            rv: 50,
            kind: WatchDeltaKind::Added,
            resource: "claim/c2".to_owned(),
            payload: serde_json::Value::Null,
        };
        assert_eq!(
            state.apply_delta(&skipped),
            Err(WatchSyncError::SnapshotRequiredBeforeDeltas)
        );

        // Regressed snapshot fails closed.
        assert_eq!(
            state.apply_snapshot(&WatchSnapshotSeed {
                rv: 10,
                claims_count: 1,
                machines_count: 2,
                work_count: 0,
            }),
            Err(WatchSyncError::RegressedResourceVersion {
                observed: 10,
                current: 11,
            })
        );

        // Valid snapshot advances cursor and unblocks incremental deltas.
        assert_eq!(
            state.apply_snapshot(&WatchSnapshotSeed {
                rv: 4200,
                claims_count: 3,
                machines_count: 4,
                work_count: 2,
            }),
            Ok(WatchSyncAction::Continue {
                next_since_rv: 4200
            })
        );
        assert!(!state.awaiting_snapshot());
        assert_eq!(state.completed_resyncs(), 1);

        let after_resync = WatchDeltaFrame {
            rv: 4201,
            kind: WatchDeltaKind::Deleted,
            resource: "claim/c1".to_owned(),
            payload: serde_json::Value::Null,
        };
        assert_eq!(
            state.apply_delta(&after_resync),
            Ok(WatchSyncAction::Continue {
                next_since_rv: 4201
            })
        );
    }

    // r[verify kiln.eco.fleet.herdr_watch_push]
    #[test]
    fn watch_sync_fails_closed_on_resync_loop_oversize_frame_and_unexpected_status() {
        let mut state = WatchSyncState::new(1);
        for _ in 0..MAX_CONSECUTIVE_WATCH_RESYNCS {
            assert!(matches!(
                state.handle_watch_http_status(410, Some("resync_required")),
                Ok(WatchSyncAction::FetchSnapshot { .. })
            ));
            assert!(
                state
                    .apply_snapshot(&WatchSnapshotSeed {
                        rv: state.current_rv().saturating_add(1),
                        claims_count: 0,
                        machines_count: 0,
                        work_count: 0,
                    })
                    .is_ok()
            );
        }
        // Fourth consecutive 410 without any delta progress fails closed.
        assert_eq!(
            state.handle_watch_http_status(410, Some("resync_required")),
            Err(WatchSyncError::ResyncLoopExceeded {
                attempts: MAX_CONSECUTIVE_WATCH_RESYNCS + 1,
                limit: MAX_CONSECUTIVE_WATCH_RESYNCS,
            })
        );

        // 410 without resync_required code fails closed as unexpected status.
        assert_eq!(
            WatchSyncState::new(1).handle_watch_http_status(410, Some("other")),
            Err(WatchSyncError::UnexpectedHttpStatus {
                status: 410,
                code: Some("other".to_owned()),
            })
        );

        // Oversized SSE frame fails closed.
        let huge = "x".repeat(MAX_WATCH_FRAME_BYTES + 1);
        assert_eq!(
            WatchSyncState::parse_sse_data_frame(&huge),
            Err(WatchSyncError::FrameTooLarge {
                bytes: MAX_WATCH_FRAME_BYTES + 1,
                limit: MAX_WATCH_FRAME_BYTES,
            })
        );
    }
}
