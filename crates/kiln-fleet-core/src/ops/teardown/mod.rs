//! Pure attempt lifecycle finalizers state machine (`no_std + alloc`).

#[cfg(test)]
mod tests;
mod transitions;

pub use transitions::step_finalizers;

/// Maximum failed attempts per finalizer key before transitioning to stuck.
pub const MAX_FINALIZER_ATTEMPTS: u32 = 3;
/// Initial retry backoff delay in milliseconds after the first failure.
pub const BASE_FINALIZER_RETRY_DELAY_MS: u64 = 5_000;
/// Maximum capped retry backoff delay in milliseconds.
pub const MAX_FINALIZER_RETRY_DELAY_MS: u64 = 60_000;
/// Maximum UTF-8 byte length for an operator force-clear reason.
pub const MAX_FORCE_CLEAR_REASON_BYTES: usize = 256;
/// Maximum UTF-8 byte length for an operator identifier on force-clear.
pub const MAX_FORCE_CLEAR_OPERATOR_BYTES: usize = 128;
/// Maximum UTF-8 byte length for a recorded finalizer failure diagnostic.
pub const MAX_FINALIZER_ERROR_BYTES: usize = 512;

/// Canonical cleanup obligations attached to an attempt.
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum FinalizerKey {
    WorktreePruned,
    ClaimReleased,
    HerdrPaneClosed,
    GuestStopped,
    ArtifactFlushed,
}

impl FinalizerKey {
    /// All canonical finalizer keys in deterministic order.
    pub const ALL: [Self; 5] = [
        Self::WorktreePruned,
        Self::ClaimReleased,
        Self::HerdrPaneClosed,
        Self::GuestStopped,
        Self::ArtifactFlushed,
    ];

    /// Canonical string identifier for telemetry, logs, and wire contracts.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::WorktreePruned => "kiln.worktree/pruned",
            Self::ClaimReleased => "kiln.claim/released",
            Self::HerdrPaneClosed => "kiln.herdr/pane-closed",
            Self::GuestStopped => "kiln.guest/stopped",
            Self::ArtifactFlushed => "kiln.artifact/flushed",
        }
    }
}

/// Intended terminal outcome recorded once attempt execution finishes.
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum TargetOutcome {
    Succeeded,
    Failed,
    Cancelled,
}

/// Lifecycle phase of an attempt with respect to finalizer completion.
#[derive(
    Clone,
    Debug,
    Default,
    Eq,
    PartialEq,
    Ord,
    PartialOrd,
    Hash,
    serde::Serialize,
    serde::Deserialize,
)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum AttemptLifecyclePhase {
    #[default]
    Running,
    Terminating {
        target: TargetOutcome,
        started_ms: u64,
    },
    FinalizerStuck {
        target: TargetOutcome,
        stuck_key: FinalizerKey,
        last_error: alloc::string::String,
    },
    Terminal {
        outcome: TargetOutcome,
        completed_ms: u64,
        force_cleared: bool,
    },
}

impl AttemptLifecyclePhase {
    /// Returns `true` once the lifecycle has reached a terminal outcome.
    #[must_use]
    pub const fn is_terminal(&self) -> bool {
        matches!(self, Self::Terminal { .. })
    }
}

/// Auditable record created when an operator force-clears a pending finalizer.
#[derive(
    Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(deny_unknown_fields)]
pub struct ForceClearAudit {
    pub key: FinalizerKey,
    pub operator: alloc::string::String,
    pub reason: alloc::string::String,
    pub cleared_ms: u64,
}

/// Pure state tracked for one attempt's lifecycle finalizers.
#[derive(
    Clone,
    Debug,
    Default,
    Eq,
    PartialEq,
    Ord,
    PartialOrd,
    Hash,
    serde::Serialize,
    serde::Deserialize,
)]
#[serde(deny_unknown_fields)]
pub struct FinalizerState {
    pub phase: AttemptLifecyclePhase,
    pub pending: alloc::collections::BTreeSet<FinalizerKey>,
    pub attempts: alloc::collections::BTreeMap<FinalizerKey, u32>,
    pub force_clear_audit: Option<ForceClearAudit>,
}

impl FinalizerState {
    /// Creates a fresh attempt lifecycle in [`AttemptLifecyclePhase::Running`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

/// Pure commands driving the finalizer state machine.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum FinalizerCommand {
    Attach {
        key: FinalizerKey,
    },
    RequestFinish {
        target: TargetOutcome,
        now_ms: u64,
    },
    Complete {
        key: FinalizerKey,
        now_ms: u64,
    },
    FailAttempt {
        key: FinalizerKey,
        error: alloc::string::String,
        now_ms: u64,
    },
    OperatorForceClear {
        key: FinalizerKey,
        operator: alloc::string::String,
        reason: alloc::string::String,
        now_ms: u64,
    },
}

/// Pure shell effects requested by [`step_finalizers`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "effect", rename_all = "snake_case")]
pub enum FinalizerEffect {
    RunFinalizer {
        key: FinalizerKey,
        attempt: u32,
        not_before_ms: u64,
    },
    EmitStuckAlert {
        key: FinalizerKey,
        last_error: alloc::string::String,
    },
    RecordForceClear {
        key: FinalizerKey,
        operator: alloc::string::String,
        reason: alloc::string::String,
    },
}

/// Rejection reasons returned by [`step_finalizers`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "error", rename_all = "snake_case")]
pub enum FinalizerError {
    InvalidPhaseForAttach,
    InvalidPhaseForComplete,
    InvalidPhaseForFailAttempt,
    InvalidPhaseForForceClear,
    FinalizerNotPending { key: FinalizerKey },
    InvalidErrorMessage,
    InvalidForceClearOperator,
    InvalidForceClearReason,
}

impl core::fmt::Display for FinalizerError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::InvalidPhaseForAttach => {
                write!(
                    f,
                    "finalizers may only be attached while attempt is running"
                )
            }
            Self::InvalidPhaseForComplete => {
                write!(
                    f,
                    "cannot complete finalizers while attempt is still running"
                )
            }
            Self::InvalidPhaseForFailAttempt => {
                write!(f, "finalizer failures are only accepted while terminating")
            }
            Self::InvalidPhaseForForceClear => {
                write!(
                    f,
                    "force-clear is only permitted while terminating or stuck"
                )
            }
            Self::FinalizerNotPending { key } => {
                write!(f, "finalizer {} is not pending", key.as_str())
            }
            Self::InvalidErrorMessage => write!(
                f,
                "finalizer error message must be non-empty, bounded, and single-line"
            ),
            Self::InvalidForceClearOperator => write!(
                f,
                "force-clear operator must be non-empty, bounded, and single-line"
            ),
            Self::InvalidForceClearReason => write!(
                f,
                "force-clear reason must be non-empty, bounded, and single-line"
            ),
        }
    }
}

/// Computes the bounded exponential retry delay after `failed_attempts` failures.
#[must_use]
pub fn retry_delay_ms(failed_attempts: u32) -> u64 {
    let shift = failed_attempts.saturating_sub(1).min(31);
    let multiplier = 1_u64 << shift;
    BASE_FINALIZER_RETRY_DELAY_MS
        .saturating_mul(multiplier)
        .min(MAX_FINALIZER_RETRY_DELAY_MS)
}
