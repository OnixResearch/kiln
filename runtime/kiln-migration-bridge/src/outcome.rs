//! Bridge verdicts and Aspen's canonical evidence for one invocation.
use molten::fabric_transport::direct;

use crate::{BridgeError, Side};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Verdict {
    /// Refused before the operation was consumed; no protected socket opened.
    Refused,
    /// Aspen acknowledged every protected-socket write, both directions
    /// half-closed cleanly and owned transport cleanup was observed.
    Delivered,
    /// Consumed without definitive delivery. Reconcile; never replay.
    ReconcileRequired,
}

impl Verdict {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Refused => "refused",
            Self::Delivered => "delivered",
            Self::ReconcileRequired => "reconcile-required",
        }
    }
}

/// Aspen's canonical direct-stream evidence for one invocation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StreamReceipt {
    pub terminal: &'static str,
    pub delivery: &'static str,
    pub path: &'static str,
    pub sent_bytes: u64,
    pub received_bytes: u64,
    pub sent_frames: u64,
    pub received_frames: u64,
    pub local_consumed_bytes: u64,
    pub automatic_retry_count: u64,
    pub duration_ms: u64,
    pub reset_observed: bool,
    pub cleanup_observed: bool,
    pub evidence_ref: String,
    /// Canonical Preserves bytes of `fabric-direct-stream-evidence-v1`.
    pub evidence: Vec<u8>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BridgeOutcome {
    pub plan_identity: String,
    pub side: Side,
    pub verdict: Verdict,
    pub receipt: Option<StreamReceipt>,
    pub listener_closed: bool,
    /// Always false: a byte-stream receipt never commits placement, resumes
    /// the destination or retires the source.
    pub placement_committed: bool,
}

pub(crate) fn receipt(evidence: &direct::Evidence) -> Result<StreamReceipt, BridgeError> {
    let bytes = molten::preserves_rail::canonical_bytes(&evidence.value)
        .map_err(|error| BridgeError::ReconcileRequired(format!("evidence encoding: {error:?}")))?;
    Ok(StreamReceipt {
        terminal: evidence.terminal.as_str(),
        delivery: evidence.delivery.as_str(),
        path: evidence.actual_path.as_str(),
        sent_bytes: evidence.sent_bytes,
        received_bytes: evidence.received_bytes,
        sent_frames: evidence.sent_frames,
        received_frames: evidence.received_frames,
        local_consumed_bytes: evidence.local_consumed_bytes,
        automatic_retry_count: evidence.automatic_retry_count,
        duration_ms: evidence.duration_ms,
        reset_observed: evidence.reset_observed,
        cleanup_observed: evidence.cleanup_observed,
        evidence_ref: evidence.evidence_ref.clone(),
        evidence: bytes,
    })
}
