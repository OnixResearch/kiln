//! Pure rolling machine drift and finalizer reconcilers (`no_std + alloc`).

mod retry;
mod rolling;
mod step;
#[cfg(test)]
mod tests;
mod topo;

pub use retry::{finalizer_backoff_ms, plan_finalizer_reconcile};
pub use rolling::plan_drift_reconcile;
pub use step::{
    FinalizerCleanupDecision, FinalizerCleanupInput, RolloutDispatchGate, RolloutEffectAck,
    RolloutReconcileError, RolloutRecoveryAction, RolloutRecoveryInput, RolloutReservationState,
    RolloutReserveInput, RolloutReservePlan, check_rollout_freshness,
    classify_rollout_cas_and_recovery, classify_rollout_publication,
    plan_finalizer_cleanup_transition, plan_reserve_before_deploy,
};
pub use topo::{
    MAX_ROLLOUT_HOST_DEPS, MAX_ROLLOUT_WAVE_HOSTS, OrderedRolloutWavePlan, RolloutWaveError,
    RolloutWaveNode, compute_rollout_waves, plan_ordered_rollout_waves,
};

/// Default maximum number of hosts rolling concurrently across the fleet.
pub const DEFAULT_MAX_CONCURRENT_ROLLOUTS: usize = 1;
/// Default lease duration (30 minutes) for a whole-machine `<host> system` deploy claim.
pub const DEFAULT_ROLLOUT_CLAIM_LEASE_MS: u64 = 1_800_000;
/// Default initial backoff delay (5 seconds) before retrying a failed finalizer cleanup.
pub const DEFAULT_CLEANUP_BASE_BACKOFF_MS: u64 = 5_000;
/// Default maximum capped backoff delay (5 minutes) between finalizer cleanup retries.
pub const DEFAULT_CLEANUP_MAX_BACKOFF_MS: u64 = 300_000;
/// Default maximum cleanup attempts per finalizer obligation before escalating to stuck.
pub const DEFAULT_MAX_CLEANUP_ATTEMPTS: u32 = crate::finalizers::MAX_FINALIZER_ATTEMPTS;

/// Per-host read-only snapshot evaluated by [`plan_drift_reconcile`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct HostReconcileInput {
    pub machine: alloc::string::String,
    pub spec: Option<crate::drift::MachineSpec>,
    pub status: Option<crate::drift::MachineObservedStatus>,
    pub pause: Option<crate::scheduling::PauseState>,
    pub active_attempts: usize,
    pub system_claim_held: bool,
}

/// Fleet-wide rolling deployment policy governing drift reconciliation.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RolloutPolicy {
    pub max_concurrent_rollouts: usize,
    pub stale_status_after_ms: u64,
    pub halt_on_any_degraded: bool,
}

impl Default for RolloutPolicy {
    fn default() -> Self {
        Self {
            max_concurrent_rollouts: DEFAULT_MAX_CONCURRENT_ROLLOUTS,
            stale_status_after_ms: crate::drift::DEFAULT_STATUS_STALE_AFTER_MS,
            halt_on_any_degraded: true,
        }
    }
}

/// Structured reason why rolling machine reconciliation halted without advancing further hosts.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RolloutHaltReason {
    DegradedHosts {
        hosts: alloc::vec::Vec<alloc::string::String>,
    },
    FdbBlocked {
        host: alloc::string::String,
        budget: alloc::string::String,
    },
    ConcurrencyCapReached {
        active_hosts: alloc::vec::Vec<alloc::string::String>,
    },
}

/// Pure, ordered action emitted by [`plan_drift_reconcile`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DriftReconcileAction {
    AcquireDeployClaim {
        machine: alloc::string::String,
        target_rev: alloc::string::String,
        spec_generation: u64,
    },
    PauseHost {
        machine: alloc::string::String,
        reason: alloc::string::String,
    },
    WaitDrain {
        machine: alloc::string::String,
        active_attempts: usize,
    },
    RunDeploy {
        machine: alloc::string::String,
        target_rev: alloc::string::String,
        target_flake_ref: alloc::string::String,
        spec_generation: u64,
    },
    ResumeHost {
        machine: alloc::string::String,
        reason: alloc::string::String,
    },
    HaltRollout {
        reason: RolloutHaltReason,
    },
}

/// Deterministic drift classification and rollout plan for the entire fleet snapshot.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DriftReconcilePlan {
    pub actions: alloc::vec::Vec<DriftReconcileAction>,
    pub in_sync_hosts: alloc::vec::Vec<alloc::string::String>,
    pub drifted_hosts: alloc::vec::Vec<alloc::string::String>,
    pub degraded_hosts: alloc::vec::Vec<alloc::string::String>,
    pub unknown_hosts: alloc::vec::Vec<alloc::string::String>,
}

/// Bounded exponential backoff policy governing [`plan_finalizer_reconcile`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FinalizerBackoffPolicy {
    pub base_backoff_ms: u64,
    pub max_backoff_ms: u64,
    pub max_attempts: u32,
}

impl Default for FinalizerBackoffPolicy {
    fn default() -> Self {
        Self {
            base_backoff_ms: DEFAULT_CLEANUP_BASE_BACKOFF_MS,
            max_backoff_ms: DEFAULT_CLEANUP_MAX_BACKOFF_MS,
            max_attempts: DEFAULT_MAX_CLEANUP_ATTEMPTS,
        }
    }
}

/// Scheduled or queued finalizer cleanup work item with retry metadata.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FinalizerWorkItem {
    pub attempt_id: alloc::string::String,
    pub key: crate::finalizers::FinalizerKey,
    pub attempt_number: u32,
    pub next_retry_after_ms: u64,
}

/// Pure cleanup or escalation directive emitted by [`plan_finalizer_reconcile`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FinalizerReconcileAction {
    ExecuteCleanup {
        attempt_id: alloc::string::String,
        key: crate::finalizers::FinalizerKey,
        attempt_number: u32,
    },
    EscalateStuck {
        attempt_id: alloc::string::String,
        key: crate::finalizers::FinalizerKey,
        reason: alloc::string::String,
    },
    WaitBackoff {
        attempt_id: alloc::string::String,
        key: crate::finalizers::FinalizerKey,
        retry_at_ms: u64,
    },
}

/// Deterministic cleanup plan and attempt counts produced by [`plan_finalizer_reconcile`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FinalizerReconcilePlan {
    pub actions: alloc::vec::Vec<FinalizerReconcileAction>,
    pub terminating_attempts: usize,
    pub stuck_attempts: usize,
}
