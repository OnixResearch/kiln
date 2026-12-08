//! Pure operator control state, bounds, and query/summary data structures.

pub const CONTROLS_SCHEMA: &str = "kiln.fleet-controls.v1";
pub const MAX_CONTROLS_BYTES: u64 = 256 * 1_024;
pub const MAX_REASON_BYTES: usize = 400;
pub const MAX_REQUEST_ID_BYTES: usize = 128;
pub const MAX_RECORDED_REQUEST_IDS: usize = 256;
pub const DEFAULT_PANE_LINES: u32 = 200;
pub const MAX_PANE_LINES: u32 = kiln_adapter_herdr::client::MAX_READ_LINES;
pub const MAX_PANE_TEXT_BYTES: usize = 128 * 1_024;
pub const MAX_EXPIRED_CLAIMS: usize = 100;
pub const MAX_DEFERRED_ITEMS: usize = 32;

/// Recorded drain state for a single fleet machine.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DrainRecord {
    pub draining: bool,
    pub reason: Option<String>,
    pub updated_at_ms: u64,
    pub updated_by: String,
}

/// Persisted global dispatch pause state.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DispatchPauseState {
    pub paused: bool,
    pub reason: Option<String>,
    pub paused_at_ms: Option<u64>,
    pub paused_by: Option<String>,
}

/// Idempotency record for an operator mutation with a `request_id`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordedRequest {
    pub key: String,
    pub payload_hash: String,
    pub response: serde_json::Value,
}

/// Pure operator-control state persisted beside the fleet store.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FleetControls {
    pub schema: String,
    pub dispatch_pause: DispatchPauseState,
    pub drained_machines: std::collections::BTreeMap<String, DrainRecord>,
    #[serde(default = "crate::runtime::default_empty_vec")]
    pub recent_requests: Vec<RecordedRequest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_policy: Option<kiln_fleet_core::live_policy::LivePolicyState>,
}

impl Default for FleetControls {
    fn default() -> Self {
        Self {
            schema: CONTROLS_SCHEMA.to_owned(),
            dispatch_pause: DispatchPauseState::default(),
            drained_machines: std::collections::BTreeMap::new(),
            recent_requests: Vec::new(),
            live_policy: None,
        }
    }
}

/// One deferred work candidate observed during a dispatch tick.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DeferredItem {
    pub work: Option<String>,
    pub reason: String,
}

/// Bounded summary of the most recent dispatch tick.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TickSummary {
    pub ticked_at_ms: u64,
    pub free_slots: u32,
    pub planned_count: usize,
    pub performed_count: usize,
    pub deferred_count: usize,
    pub deferred: Vec<DeferredItem>,
    pub deferral_counts: std::collections::BTreeMap<String, usize>,
}

/// Parsed `?include=` selector for `GET /v1/claims`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClaimsInclude {
    pub foreign: bool,
    pub expired: bool,
}

/// Bounded, ANSI-stripped plain-text pane transcript.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SanitizedPane {
    pub lines: Vec<String>,
    pub text: String,
    pub line_count: usize,
    pub truncated: bool,
}

/// Conflict returned when a `request_id` is reused with a different payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RequestIdConflict;

/// What a Herdr window capture returns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowCaptureFormat {
    /// The ANSI-stripped recent transcript.
    Text,
    /// The visible screen with its escapes, for the read-only viewer.
    Ansi,
}

/// A validated Herdr window capture query.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowCaptureQuery {
    pub lines: u32,
    pub format: WindowCaptureFormat,
}

impl FleetControls {
    /// Whether `machine` is currently marked draining.
    #[must_use]
    pub fn is_draining(&self, machine: &str) -> bool {
        self.drained_machines
            .get(machine)
            .is_some_and(|record| record.draining)
    }

    /// Drain record for `machine`, if currently draining.
    #[must_use]
    pub fn drain_record(&self, machine: &str) -> Option<&DrainRecord> {
        self.drained_machines
            .get(machine)
            .filter(|record| record.draining)
    }

    /// Sorted labels of currently draining machines.
    #[must_use]
    pub fn draining_machines(&self) -> Vec<String> {
        self.drained_machines
            .iter()
            .filter(|(_, record)| record.draining)
            .map(|(machine, _)| machine.clone())
            .collect()
    }

    /// Set or clear drain state on `machine`.
    pub fn set_machine_drain(
        &mut self,
        machine: &str,
        draining: bool,
        reason: Option<String>,
        actor: &str,
        now_ms: u64,
    ) {
        if draining {
            self.drained_machines.insert(
                machine.to_owned(),
                DrainRecord {
                    draining: true,
                    reason,
                    updated_at_ms: now_ms,
                    updated_by: actor.to_owned(),
                },
            );
        } else {
            self.drained_machines.remove(machine);
        }
    }

    /// Set or clear global dispatch pause state.
    pub fn set_dispatch_pause(
        &mut self,
        paused: bool,
        reason: Option<String>,
        actor: &str,
        now_ms: u64,
    ) {
        if paused {
            self.dispatch_pause = DispatchPauseState {
                paused: true,
                reason,
                paused_at_ms: Some(now_ms),
                paused_by: Some(actor.to_owned()),
            };
        } else {
            self.dispatch_pause = DispatchPauseState::default();
        }
    }

    /// Look up a prior idempotent request by `(key, payload_hash)`.
    ///
    /// # Errors
    /// Returns [`RequestIdConflict`] when `key` was already recorded with a
    /// different payload hash.
    pub fn lookup_request(
        &self,
        key: &str,
        payload_hash: &str,
    ) -> Result<Option<&serde_json::Value>, RequestIdConflict> {
        let Some(existing) = self.recent_requests.iter().find(|entry| entry.key == key) else {
            return Ok(None);
        };
        if existing.payload_hash == payload_hash {
            Ok(Some(&existing.response))
        } else {
            Err(RequestIdConflict)
        }
    }

    /// Record a completed idempotent request, evicting the oldest entries past
    /// [`MAX_RECORDED_REQUEST_IDS`].
    pub fn record_request(
        &mut self,
        key: String,
        payload_hash: String,
        response: serde_json::Value,
    ) {
        if self.recent_requests.iter().any(|entry| entry.key == key) {
            return;
        }
        self.recent_requests.push(RecordedRequest {
            key,
            payload_hash,
            response,
        });
        if self.recent_requests.len() > MAX_RECORDED_REQUEST_IDS {
            let excess = self
                .recent_requests
                .len()
                .saturating_sub(MAX_RECORDED_REQUEST_IDS);
            self.recent_requests.drain(..excess);
        }
    }
}
