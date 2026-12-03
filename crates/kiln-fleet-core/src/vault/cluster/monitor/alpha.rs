/// Deterministic action emitted by [`super::evaluate_watchdog`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum WatchdogAction {
    WakeMember {
        member: alloc::string::String,
        unread_seqs: alloc::vec::Vec<u64>,
        reason: alloc::string::String,
    },
    DeadlockEscalation {
        waiting_members: alloc::vec::Vec<alloc::string::String>,
        reason: alloc::string::String,
    },
    StaleObservationEscalation {
        member: alloc::string::String,
        last_observed_ms: u64,
        stale_for_ms: u64,
        reason: alloc::string::String,
    },
    QuotaFailoverCandidate {
        member: alloc::string::String,
        checkpoint_commit: Option<alloc::string::String>,
        board_cursor: u64,
        paused_reason: alloc::string::String,
    },
    CapacityFailoverCandidate {
        member: alloc::string::String,
        failure_kind: super::super::model::CapacityFailureKind,
        consecutive_errors: u32,
        checkpoint_commit: Option<alloc::string::String>,
        board_cursor: u64,
        reason: alloc::string::String,
    },
}

/// Pure input describing one observed provider capacity or quota failure on a
/// swarm member.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapacityFailureInput {
    pub member: alloc::string::String,
    pub kind: super::super::model::CapacityFailureKind,
    #[serde(default = "crate::support::none")]
    pub checkpoint_commit: Option<alloc::string::String>,
    #[serde(default = "crate::support::none")]
    pub detail: Option<alloc::string::String>,
    pub now_ms: u64,
}

/// Deterministic decision returned by [`super::record_capacity_failure`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum CapacityFailureOutcome {
    Retryable {
        kind: super::super::model::CapacityFailureKind,
        consecutive_errors: u32,
        remaining_before_failover: u32,
    },
    FailoverRequired {
        kind: super::super::model::CapacityFailureKind,
        consecutive_errors: u32,
        board_cursor: u64,
        reason: alloc::string::String,
    },
}

/// Request to transition a `PausedQuota` member onto a replacement model,
/// harness, or host while preserving cursor, checkpoint, and attempt lineage.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuotaFailoverRequest {
    pub member: alloc::string::String,
    pub replacement_model: alloc::string::String,
    #[serde(default = "crate::support::none")]
    pub replacement_harness: Option<alloc::string::String>,
    #[serde(default = "crate::support::none")]
    pub replacement_host: Option<alloc::string::String>,
    #[serde(default = "crate::support::none")]
    pub reason: Option<alloc::string::String>,
}
