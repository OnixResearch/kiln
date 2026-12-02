//! Pure monotonic `resourceVersion` watch ring and delta stream (`no_std + alloc`).
//!
//! Tracks committed fleet mutations in a bounded ring buffer so watch clients
//! can resume losslessly from their last seen `rv` (or periodic `Bookmark`
//! cursor) and receive an explicit `TooOld` resync signal if they fall behind.

#[cfg(test)]
mod tests;

use alloc::string::ToString;

/// Default bounded number of committed watch events retained for lossless resume.
pub const MAX_WATCH_RING_EVENTS: usize = 4_096;
/// Maximum UTF-8 bytes allowed in a watch resource key.
pub const MAX_WATCH_RESOURCE_KEY_BYTES: usize = 256;
/// Maximum UTF-8 bytes allowed in an attached serialized event payload.
pub const MAX_WATCH_PAYLOAD_BYTES: usize = 32 * 1_024;
/// Default interval between periodic `Bookmark` keepalive frames, in milliseconds.
pub const DEFAULT_WATCH_BOOKMARK_INTERVAL_MS: u64 = 15_000;

/// Event verb emitted on the fleet watch stream.
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum WatchEventKind {
    Added,
    Modified,
    Deleted,
    Bookmark,
}

/// Resource family named by a fleet [`WatchEvent`].
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum WatchResourceKind {
    Claim,
    Machine,
    MachineDrift,
    MachineScheduling,
    DisruptionBudget,
    Finalizer,
    Work,
    Attempt,
    Decision,
    Swarm,
    Bookmark,
}

/// One committed, ordered delta event on the fleet watch stream.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WatchEvent {
    pub rv: u64,
    pub kind: WatchEventKind,
    pub resource: WatchResourceKind,
    pub key: alloc::string::String,
    pub observed_ms: u64,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub payload_json: Option<alloc::string::String>,
}

/// Pure validation or cursor error returned by [`WatchRing`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "error", rename_all = "snake_case")]
pub enum WatchError {
    TooOld {
        cursor_rv: u64,
        oldest_rv: u64,
        current_head_rv: u64,
    },
    CursorAhead {
        cursor_rv: u64,
        current_head_rv: u64,
    },
    InvalidEvent {
        field: alloc::string::String,
        message: alloc::string::String,
    },
}

impl core::fmt::Display for WatchError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::TooOld {
                cursor_rv,
                oldest_rv,
                current_head_rv,
            } => write!(
                f,
                "watch cursor rv {cursor_rv} was evicted (oldest retained rv {oldest_rv}, head rv {current_head_rv}); full resync required"
            ),
            Self::CursorAhead {
                cursor_rv,
                current_head_rv,
            } => write!(
                f,
                "watch cursor rv {cursor_rv} is ahead of current head rv {current_head_rv}"
            ),
            Self::InvalidEvent { field, message } => write!(f, "invalid watch {field}: {message}"),
        }
    }
}

impl core::error::Error for WatchError {}

/// Bounded, monotonic ring buffer of fleet [`WatchEvent`] records.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WatchRing {
    pub head_rv: u64,
    pub capacity: usize,
    pub events: alloc::collections::VecDeque<WatchEvent>,
}

impl Default for WatchRing {
    fn default() -> Self {
        Self::new(MAX_WATCH_RING_EVENTS)
    }
}

impl WatchRing {
    /// Construct an empty watch ring with the given bounded retention capacity.
    /// Zero is clamped to 1 and values above [`MAX_WATCH_RING_EVENTS`] are capped.
    #[must_use]
    pub fn new(capacity: impl core::convert::TryInto<u64>) -> Self {
        let cap_u64 = capacity.try_into().unwrap_or(MAX_WATCH_RING_EVENTS as u64);
        let bounded_u64 = cap_u64.clamp(1, MAX_WATCH_RING_EVENTS as u64);
        let bounded = usize::try_from(bounded_u64).unwrap_or(MAX_WATCH_RING_EVENTS);
        Self {
            head_rv: 0,
            capacity: bounded,
            events: alloc::collections::VecDeque::new(),
        }
    }

    /// Current monotonic head resource version (`0` before any mutation).
    #[must_use]
    pub const fn head_rv(&self) -> u64 {
        self.head_rv
    }

    /// Oldest retained `rv` currently in the ring, if any.
    #[must_use]
    pub fn oldest_rv(&self) -> Option<u64> {
        self.events.front().map(|event| event.rv)
    }

    /// Construct a `Bookmark` event pinned at the current `head_rv` without
    /// advancing the ring.
    #[must_use]
    pub fn bookmark(&self, observed_ms: u64) -> WatchEvent {
        WatchEvent {
            rv: self.head_rv,
            kind: WatchEventKind::Bookmark,
            resource: WatchResourceKind::Bookmark,
            key: alloc::string::String::from("bookmark"),
            observed_ms,
            payload_json: None,
        }
    }

    // r[impl kiln.fleet.watch.monotonic]
    /// Advance `head_rv` by 1, validate and append one event to the ring,
    /// evicting the oldest event if the ring exceeds `capacity`.
    ///
    /// # Errors
    /// Returns [`WatchError::InvalidEvent`] if the event kind is `Bookmark`,
    /// `key` or `payload_json` violates bounds, or `head_rv` overflows.
    pub fn record(
        &mut self,
        kind: WatchEventKind,
        resource: WatchResourceKind,
        key: alloc::string::String,
        observed_ms: u64,
        payload_json: Option<alloc::string::String>,
    ) -> Result<WatchEvent, WatchError> {
        if kind == WatchEventKind::Bookmark {
            return Err(WatchError::InvalidEvent {
                field: "kind".to_string(),
                message: "bookmark frames are synthetic and cannot be committed to the ring"
                    .to_string(),
            });
        }
        if !crate::support::bounded_line(&key, MAX_WATCH_RESOURCE_KEY_BYTES) {
            return Err(WatchError::InvalidEvent {
                field: "key".to_string(),
                message: alloc::format!(
                    "must be non-empty single-line text of at most {MAX_WATCH_RESOURCE_KEY_BYTES} bytes"
                ),
            });
        }
        if let Some(payload) = &payload_json
            && payload.len() > MAX_WATCH_PAYLOAD_BYTES
        {
            return Err(WatchError::InvalidEvent {
                field: "payload_json".to_string(),
                message: alloc::format!("exceeds maximum size of {MAX_WATCH_PAYLOAD_BYTES} bytes"),
            });
        }

        let next_rv = self
            .head_rv
            .checked_add(1)
            .ok_or_else(|| WatchError::InvalidEvent {
                field: "rv".to_string(),
                message: "resource version overflow".to_string(),
            })?;
        let event = WatchEvent {
            rv: next_rv,
            kind,
            resource,
            key,
            observed_ms,
            payload_json,
        };
        let cap = self.capacity.clamp(1, MAX_WATCH_RING_EVENTS);
        while self.events.len() >= cap {
            self.events.pop_front();
        }
        self.events.push_back(event.clone());
        self.head_rv = next_rv;
        Ok(event)
    }

    // r[impl kiln.fleet.watch.monotonic]
    // r[impl kiln.fleet.watch.resume]
    // r[impl kiln.fleet.watch.too_old]
    /// Return all retained events strictly after `cursor_rv` in ascending order,
    /// or [`WatchError::TooOld`] when any event between `cursor_rv + 1` and
    /// `head_rv` has already been evicted.
    ///
    /// # Errors
    /// Returns [`WatchError::CursorAhead`] if `cursor_rv > head_rv`, or
    /// [`WatchError::TooOld`] if the cursor falls behind the retained window.
    pub fn watch_since(&self, cursor_rv: u64) -> Result<alloc::vec::Vec<WatchEvent>, WatchError> {
        if cursor_rv > self.head_rv {
            return Err(WatchError::CursorAhead {
                cursor_rv,
                current_head_rv: self.head_rv,
            });
        }
        if cursor_rv == self.head_rv {
            return Ok(alloc::vec::Vec::new());
        }
        let Some(oldest_rv) = self.oldest_rv() else {
            return Err(WatchError::TooOld {
                cursor_rv,
                oldest_rv: self.head_rv,
                current_head_rv: self.head_rv,
            });
        };
        let first_needed = cursor_rv.saturating_add(1);
        if first_needed < oldest_rv {
            return Err(WatchError::TooOld {
                cursor_rv,
                oldest_rv,
                current_head_rv: self.head_rv,
            });
        }
        Ok(self
            .events
            .iter()
            .filter(|event| event.rv > cursor_rv)
            .cloned()
            .collect())
    }
}
