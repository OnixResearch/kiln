//! Continuation bounds, wake hints, policy, views, and step outcomes.

pub const CONTINUATION_SCHEMA: &str = "kiln.implementation-campaign-continuation.v1";

/// A lost notification resumes work within this interval.
pub const DEFAULT_RESCAN_INTERVAL_MS: u64 = 300_000;
/// Delay after the first consecutive driver failure; it doubles per failure.
pub const DEFAULT_RETRY_BASE_MS: u64 = 30_000;
/// Longest delay between failed driver batches.
pub const DEFAULT_RETRY_MAX_MS: u64 = 3_600_000;
/// Consecutive failed batches before the continuation stops for an operator.
pub const DEFAULT_MAX_CONSECUTIVE_FAILURES: u32 = 8;
/// Driver batches one continuation step may run.
pub const DEFAULT_MAX_BATCHES: u32 = 4;
/// Shortest admitted rescan interval or retry delay.
pub const MIN_INTERVAL_MS: u64 = 1_000;
/// Longest admitted rescan interval or retry delay: one day.
pub const MAX_INTERVAL_MS: u64 = 86_400_000;
/// Largest admitted failure budget.
pub const MAX_CONSECUTIVE_FAILURES: u32 = 64;
/// Largest admitted batch bound per continuation step.
pub const MAX_BATCHES: u32 = 32;
/// Largest exponent of the doubling backoff; larger counts stay at the cap.
const MAX_BACKOFF_EXPONENT: u32 = 63;

/// The owner whose observation may have changed. A hint is only a reason to
/// reread canonical state.
#[derive(
    Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum WakeKind {
    Review,
    Verification,
    Source,
    Capacity,
    Reconciliation,
    Integration,
    /// An operator explicitly asked to continue; this also clears the failure
    /// budget and any backoff.
    Operator,
}

impl WakeKind {
    /// Parse the snake_case name used on command lines.
    pub fn parse(value: &str) -> crate::types::CoreResult<Self> {
        Ok(match value {
            "review" => Self::Review,
            "verification" => Self::Verification,
            "source" => Self::Source,
            "capacity" => Self::Capacity,
            "reconciliation" => Self::Reconciliation,
            "integration" => Self::Integration,
            "operator" => Self::Operator,
            _ => {
                return Err(crate::types::Diagnostic::new(
                    "unknown_wake_kind",
                    "kind",
                    "wake kind must be review, verification, source, capacity, reconciliation, integration or operator",
                ));
            }
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WakeHint {
    pub kind: WakeKind,
    /// Campaign store version the notifier observed, when it knows one.
    pub observed_version: Option<u64>,
}

/// How a continuation paces itself. Every field is bounded by [`Self::validate`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContinuationPolicy {
    pub rescan_interval_ms: u64,
    pub retry_base_ms: u64,
    pub retry_max_ms: u64,
    pub max_consecutive_failures: u32,
    pub max_batches: u32,
}

impl ContinuationPolicy {
    pub const DEFAULT: Self = Self {
        rescan_interval_ms: DEFAULT_RESCAN_INTERVAL_MS,
        retry_base_ms: DEFAULT_RETRY_BASE_MS,
        retry_max_ms: DEFAULT_RETRY_MAX_MS,
        max_consecutive_failures: DEFAULT_MAX_CONSECUTIVE_FAILURES,
        max_batches: DEFAULT_MAX_BATCHES,
    };

    pub fn validate(&self) -> crate::types::CoreResult<()> {
        let interval = MIN_INTERVAL_MS..=MAX_INTERVAL_MS;
        for (field, value) in [
            ("continuation.rescan_interval_ms", self.rescan_interval_ms),
            ("continuation.retry_base_ms", self.retry_base_ms),
            ("continuation.retry_max_ms", self.retry_max_ms),
        ] {
            if !interval.contains(&value) {
                return Err(crate::types::Diagnostic::new(
                    "continuation_policy_bound",
                    field,
                    "interval must lie between one second and one day",
                ));
            }
        }
        if self.retry_base_ms > self.retry_max_ms {
            return Err(crate::types::Diagnostic::new(
                "continuation_policy_bound",
                "continuation.retry_base_ms",
                "the first retry delay cannot exceed the longest retry delay",
            ));
        }
        if !(1..=MAX_CONSECUTIVE_FAILURES).contains(&self.max_consecutive_failures) {
            return Err(crate::types::Diagnostic::new(
                "continuation_policy_bound",
                "continuation.max_consecutive_failures",
                "failure budget must be positive and within the named maximum",
            ));
        }
        if !(1..=MAX_BATCHES).contains(&self.max_batches) {
            return Err(crate::types::Diagnostic::new(
                "continuation_policy_bound",
                "continuation.max_batches",
                "batch bound must be positive and within the named maximum",
            ));
        }
        Ok(())
    }

    /// Delay after `failures` consecutive failures: the base, doubled per
    /// further failure, capped at the longest delay.
    #[must_use]
    pub fn backoff_ms(&self, failures: u32) -> u64 {
        let exponent = failures.saturating_sub(1).min(MAX_BACKOFF_EXPONENT);
        match 1_u64.checked_shl(exponent) {
            Some(factor) => self
                .retry_base_ms
                .saturating_mul(factor)
                .min(self.retry_max_ms),
            None => self.retry_max_ms,
        }
    }
}

impl Default for ContinuationPolicy {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// What one bounded driver batch ended with.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatchOutcome {
    /// Every operation was used and the next decision is another owner effect.
    OperationLimit,
    /// No member can act until an observation changes.
    Waiting,
    /// An owner effect remains unresolved; it reconciles before new work.
    AwaitingOwner,
    /// Canonical admission refused the claim: wait for capacity.
    AdmissionRefused,
    Paused,
    /// The selection needs an explicit replan or revision.
    NeedsReplan,
    Cancelled,
    Complete,
    /// Another writer moved the campaign; reread before deciding again.
    StaleVersion,
    /// The driver failed; counts against the failure budget.
    Failed,
}

/// What a continuation decision reads from one canonical campaign snapshot.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CampaignView {
    pub store_version: u64,
    pub complete: bool,
    pub cancelled: bool,
    pub paused: bool,
    /// An owner effect intent or observed result is not yet applied.
    pub unapplied_effect: bool,
}

impl CampaignView {
    #[must_use]
    pub fn of(state: &crate::campaign::CampaignState, store_version: u64) -> Self {
        Self {
            store_version,
            complete: state.complete(),
            cancelled: state.cancelled,
            paused: state.paused,
            unapplied_effect: state
                .pending_effects
                .values()
                .any(|effect| !effect.progress_applied),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DriveReason {
    /// The previous batch stopped at its operation bound with work remaining.
    OperationLimit,
    /// A wake hint arrived since the last batch.
    WakeDemand,
    /// The previous batch failed and its backoff elapsed.
    Retry,
    /// The campaign changed since the last batch.
    VersionChanged,
    /// No batch has run yet.
    FirstStep,
    /// The bounded rescan interval elapsed without other news.
    Rescan,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitReason {
    Backoff,
    /// Admission is paused until an operator continues it.
    Paused,
    /// Nothing changed; wait for a hint, a version change or the rescan.
    AwaitingObservation,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    Complete,
    Cancelled,
    /// Consecutive failures reached the budget; an operator hint clears it.
    FailureBudgetExhausted,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "step", rename_all = "snake_case")]
pub enum ContinuationStep {
    Drive {
        reason: DriveReason,
    },
    /// `until_ms` is the next time a decision can change without new
    /// observations; `None` waits for an operator.
    Wait {
        reason: WaitReason,
        until_ms: Option<u64>,
    },
    Stop {
        reason: StopReason,
    },
}
