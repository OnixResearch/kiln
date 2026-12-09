//! Pure `#![no_std]` + `alloc` zero-downtime host drain planner and state machine.
//!
//! Orchestrates staged, idempotent, fail-closed host evacuation before NixOS deploys
//! or host reboots:
//! 1. Cordon/taint host (`NoSchedule` maintenance gate)
//! 2. Verify Raft quorum preservation and preferred-leader transfer off the draining host
//! 3. Drain queued scheduling reservations targeting the host
//! 4. Evacuate movable Cloud Hypervisor guest attempts (respecting pinned workloads and budgets)
//! 5. Migrate bare-metal interactive Rex agent sessions with atomic Kiln claim `holder.host` transfer
//! 6. Verify zero active workloads (`kiln doctor host` gate) -> `ReadyForMaintenance`
//! 7. Post-maintenance resume & rebalance hook -> `Resumed`
//!
//! Every transition is deterministic and pure: wall-clock timestamps (`now_ms: u64`)
//! and external observations are passed explicitly. Uncertain outcomes fail closed and
//! block downstream evacuation or source retirement until explicitly reconciled.

mod machine;
mod plan;
#[cfg(test)]
mod tests;
mod types;

pub use plan::{plan_claim_host_transfer, plan_host_drain, plan_host_resume, raft_quorum_size};
pub use types::{
    BareMetalAgentWorkload, ClaimHostTransferPlan, ClaimHostTransferRequest, DrainPeer,
    DrainPolicyBounds, EvacuationVerification, HostClaimRef, HostDrainEffect, HostDrainOutcome,
    HostDrainPlan, HostDrainReconcileObservation, HostDrainRequest, HostDrainState,
    HostDrainStepKind, HostDrainStepObservation, HostDrainStepStatus, MovableGuestWorkload,
    PinnedWorkload, PlannedAgentMigration, PlannedDrainStep, PlannedGuestEvacuation,
    PlannedPinnedStop, PlannedRaftTransfer, RaftGroupTransferReceipt, RaftGroupView,
    RaftLeaderReceipt, RaftVoterView, RebalanceAction, ResumeRebalancePlan,
};

pub const HOST_DRAIN_PLAN_SCHEMA: &str = "kiln.fleet-host-drain-plan.v1";
pub const HOST_DRAIN_STEP_SCHEMA: &str = "kiln.fleet-host-drain-step.v1";
pub const CLAIM_HOST_TRANSFER_SCHEMA: &str = "kiln.fleet-claim-host-transfer.v1";
pub const HOST_RESUME_PLAN_SCHEMA: &str = "kiln.fleet-host-resume-plan.v1";

pub const MAX_HOST_DRAIN_TOKEN_BYTES: usize = 128;
pub const MAX_HOST_DRAIN_DIAGNOSTIC_BYTES: usize = 512;
pub const MAX_HOST_DRAIN_SCOPE_BYTES: usize = 256;
pub const MAX_HOST_DRAIN_CLAIMS_PER_AGENT: usize = 64;
pub const MAX_HOST_DRAIN_SCOPES_PER_CLAIM: usize = 64;
pub const MAX_HOST_DRAIN_RAFT_GROUPS: usize = 16;
pub const MAX_HOST_DRAIN_VOTERS: usize = 32;
pub const MAX_HOST_DRAIN_PEERS: usize = 128;
pub const MAX_HOST_DRAIN_WORKLOADS: usize = 256;

pub const DEFAULT_MAX_STEP_RETRIES: u32 = 3;
pub const MAX_ALLOWED_STEP_RETRIES: u32 = 16;
pub const MIN_STEP_TIMEOUT_MS: u64 = 1_000;
pub const MAX_STEP_TIMEOUT_MS: u64 = 900_000;
pub const DEFAULT_STEP_TIMEOUT_MS: u64 = 60_000;
pub const MAX_DRAIN_TIMEOUT_MS: u64 = 3_600_000;
