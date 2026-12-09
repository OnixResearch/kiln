use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec::Vec;

use crate::guest_move::GuestCompatibilityProfile;
use crate::scheduling::FleetDisruptionBudget;
use crate::types::{ContentId, CoreResult};

/// Bounded retry and timeout policy for one host drain execution.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DrainPolicyBounds {
    pub max_step_retries: u32,
    pub step_timeout_ms: u64,
    pub drain_timeout_ms: u64,
}

impl Default for DrainPolicyBounds {
    fn default() -> Self {
        Self {
            max_step_retries: super::DEFAULT_MAX_STEP_RETRIES,
            step_timeout_ms: super::DEFAULT_STEP_TIMEOUT_MS,
            drain_timeout_ms: crate::scheduling::DEFAULT_DRAIN_TIMEOUT_MS,
        }
    }
}

impl DrainPolicyBounds {
    pub fn validate(&self) -> CoreResult<()> {
        if self.max_step_retries == 0 || self.max_step_retries > super::MAX_ALLOWED_STEP_RETRIES {
            return Err(crate::support::refusal(
                "host_drain_bounds",
                "drain.bounds.max_step_retries",
                "max_step_retries must be within 1..=16",
            ));
        }
        if self.step_timeout_ms < super::MIN_STEP_TIMEOUT_MS
            || self.step_timeout_ms > super::MAX_STEP_TIMEOUT_MS
        {
            return Err(crate::support::refusal(
                "host_drain_bounds",
                "drain.bounds.step_timeout_ms",
                "step_timeout_ms outside bounded range",
            ));
        }
        if self.drain_timeout_ms < self.step_timeout_ms
            || self.drain_timeout_ms > super::MAX_DRAIN_TIMEOUT_MS
        {
            return Err(crate::support::refusal(
                "host_drain_bounds",
                "drain.bounds.drain_timeout_ms",
                "drain_timeout_ms must be >= step_timeout_ms and within maximum bound",
            ));
        }
        Ok(())
    }
}

/// Snapshot of one voter inside a Raft consensus group.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RaftVoterView {
    pub host: String,
    pub healthy: bool,
    pub eligible_leader: bool,
    pub lag_entries: u64,
}

/// Snapshot of one Raft group (e.g. `kiln-fleet` or `celld`) checked before drain.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RaftGroupView {
    pub group_name: String,
    pub voters: Vec<RaftVoterView>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub current_leader: Option<String>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub preferred_leader: Option<String>,
}

/// Running Cloud Hypervisor guest workload eligible for `move-running-guest-workloads`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MovableGuestWorkload {
    pub attempt: ContentId,
    pub session: ContentId,
    pub vm: ContentId,
    pub fence: u64,
    pub placement_version: u64,
    pub profile: GuestCompatibilityProfile,
}

/// Hardware-pinned workload (e.g. Tenstorrent P150x2 or ROCm GPU) that cannot live-migrate.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinnedWorkload {
    pub workload_id: ContentId,
    pub label: String,
    pub accelerator: String,
}

/// Active Kiln claim currently bound to a host and held by a bare-metal agent session.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostClaimRef {
    pub claim_id: ContentId,
    pub holder_host: String,
    pub current_fence: u64,
    pub scopes: Vec<String>,
}

/// Bare-metal interactive Rex agent session running on the draining host.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BareMetalAgentWorkload {
    pub session: ContentId,
    pub agent_label: String,
    #[serde(default = "crate::support::vec")]
    pub active_claims: Vec<HostClaimRef>,
}

/// Candidate peer host that may receive evacuated guests or migrated agents.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DrainPeer {
    pub host: String,
    pub healthy: bool,
    pub draining: bool,
    pub accepts_agents: bool,
    pub disk_ready: bool,
    pub free_guest_slots: u32,
    #[serde(default = "crate::support::vec")]
    pub supported_guest_profiles: Vec<GuestCompatibilityProfile>,
}

/// Input request for planning a zero-downtime host drain.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostDrainRequest {
    pub host: String,
    pub reason: String,
    pub now_ms: u64,
    pub bounds: DrainPolicyBounds,
    #[serde(default = "crate::support::vec")]
    pub raft_groups: Vec<RaftGroupView>,
    #[serde(default = "crate::support::vec")]
    pub disruption_budgets: Vec<FleetDisruptionBudget>,
    #[serde(default = "crate::support::set")]
    pub already_unavailable_hosts: BTreeSet<String>,
    pub queued_reservations: u32,
    #[serde(default = "crate::support::vec")]
    pub movable_guests: Vec<MovableGuestWorkload>,
    #[serde(default = "crate::support::vec")]
    pub pinned_workloads: Vec<PinnedWorkload>,
    #[serde(default = "crate::support::vec")]
    pub bare_metal_agents: Vec<BareMetalAgentWorkload>,
    #[serde(default = "crate::support::vec")]
    pub peers: Vec<DrainPeer>,
    #[serde(default = "crate::support::false_flag")]
    pub allow_pinned_stop: bool,
}

/// Request to atomically transfer a Kiln claim's `holder.host` onto a destination host
/// under a strictly higher fencing token without releasing the scope fence.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaimHostTransferRequest {
    pub claim: HostClaimRef,
    pub session: ContentId,
    pub source_host: String,
    pub destination_host: String,
    pub destination_healthy: bool,
    pub destination_draining: bool,
}

/// Deterministic atomic claim `holder.host` transfer plan.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaimHostTransferPlan {
    pub schema: String,
    pub identity: ContentId,
    pub claim_id: ContentId,
    pub session: ContentId,
    pub source_host: String,
    pub destination_host: String,
    pub previous_fence: u64,
    pub next_fence: u64,
    pub preserved_scopes: Vec<String>,
}

/// Planned Raft preferred-leader transfer for one consensus group.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannedRaftTransfer {
    pub group_name: String,
    pub from_host: String,
    pub target_leader: String,
    pub quorum_size: usize,
    pub remaining_healthy_voters: usize,
}

/// Planned Cloud Hypervisor guest evacuation assignment.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannedGuestEvacuation {
    pub attempt: ContentId,
    pub session: ContentId,
    pub vm: ContentId,
    pub fence: u64,
    pub source_placement_version: u64,
    pub target_placement_version: u64,
    pub destination_host: String,
}

/// Explicitly approved stop of a hardware-pinned workload (`allow_pinned_stop: true`).
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannedPinnedStop {
    pub workload_id: ContentId,
    pub label: String,
    pub accelerator: String,
}

/// Planned bare-metal Rex agent pour-migration plus atomic Kiln claim host transfers.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannedAgentMigration {
    pub session: ContentId,
    pub agent_label: String,
    pub destination_host: String,
    #[serde(default = "crate::support::vec")]
    pub claim_transfers: Vec<ClaimHostTransferPlan>,
}

/// Ordered stages of a zero-downtime host drain and post-maintenance resume.
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum HostDrainStepKind {
    CordonHost,
    TransferRaftLeader,
    DrainReservations,
    EvacuateGuests,
    MigrateAgents,
    VerifyEvacuation,
    ResumeAndRebalance,
}

impl HostDrainStepKind {
    pub const ORDERED: [Self; 7] = [
        Self::CordonHost,
        Self::TransferRaftLeader,
        Self::DrainReservations,
        Self::EvacuateGuests,
        Self::MigrateAgents,
        Self::VerifyEvacuation,
        Self::ResumeAndRebalance,
    ];

    pub const EVACUATION_ORDERED: [Self; 6] = [
        Self::CordonHost,
        Self::TransferRaftLeader,
        Self::DrainReservations,
        Self::EvacuateGuests,
        Self::MigrateAgents,
        Self::VerifyEvacuation,
    ];

    #[must_use]
    pub const fn index(self) -> u32 {
        match self {
            Self::CordonHost => 0,
            Self::TransferRaftLeader => 1,
            Self::DrainReservations => 2,
            Self::EvacuateGuests => 3,
            Self::MigrateAgents => 4,
            Self::VerifyEvacuation => 5,
            Self::ResumeAndRebalance => 6,
        }
    }

    pub(super) const fn slot(self) -> usize {
        match self {
            Self::CordonHost => 0,
            Self::TransferRaftLeader => 1,
            Self::DrainReservations => 2,
            Self::EvacuateGuests => 3,
            Self::MigrateAgents => 4,
            Self::VerifyEvacuation => 5,
            Self::ResumeAndRebalance => 6,
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CordonHost => "cordon_host",
            Self::TransferRaftLeader => "transfer_raft_leader",
            Self::DrainReservations => "drain_reservations",
            Self::EvacuateGuests => "evacuate_guests",
            Self::MigrateAgents => "migrate_agents",
            Self::VerifyEvacuation => "verify_evacuation",
            Self::ResumeAndRebalance => "resume_and_rebalance",
        }
    }
}

/// Execution status of one planned drain step.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostDrainStepStatus {
    Pending,
    Requested,
    Observed,
    Uncertain,
    Failed,
}

/// One step entry inside a [`HostDrainPlan`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannedDrainStep {
    pub kind: HostDrainStepKind,
    pub identity: ContentId,
    pub status: HostDrainStepStatus,
    pub attempts: u32,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub started_at_ms: Option<u64>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub evidence: Option<ContentId>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub diagnostic: Option<String>,
}

/// Deterministic, immutable plan for zero-downtime evacuation of one host.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostDrainPlan {
    pub schema: String,
    pub identity: ContentId,
    pub host: String,
    pub reason: String,
    pub created_at_ms: u64,
    pub drain_deadline_ms: u64,
    pub bounds: DrainPolicyBounds,
    pub queued_reservations: u32,
    #[serde(default = "crate::support::vec")]
    pub raft_transfers: Vec<PlannedRaftTransfer>,
    #[serde(default = "crate::support::vec")]
    pub guest_evacuations: Vec<PlannedGuestEvacuation>,
    #[serde(default = "crate::support::vec")]
    pub pinned_stops: Vec<PlannedPinnedStop>,
    #[serde(default = "crate::support::vec")]
    pub agent_migrations: Vec<PlannedAgentMigration>,
    pub steps: Vec<PlannedDrainStep>,
}

/// Top-level lifecycle outcome of a [`HostDrainState`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostDrainOutcome {
    Planned,
    InProgress,
    Uncertain,
    ReadyForMaintenance,
    Resumed,
    Aborted,
    TimedOut,
}

/// Effect emitted when advancing the drain state machine into a step.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostDrainEffect {
    pub plan: ContentId,
    pub step_identity: ContentId,
    pub kind: HostDrainStepKind,
    pub host: String,
    pub attempt_number: u32,
    pub started_at_ms: u64,
    pub step_deadline_ms: u64,
}

/// Observed Raft leader status for one consensus group after leadership transfer.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RaftGroupTransferReceipt {
    pub group_name: String,
    pub observed_leader: String,
    pub leader_healthy: bool,
    pub quorum_size: usize,
    pub remaining_healthy_voters: usize,
}

/// Combined receipt proving all Raft leadership transfers completed without quorum loss.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RaftLeaderReceipt {
    pub evidence: ContentId,
    #[serde(default = "crate::support::vec")]
    pub groups: Vec<RaftGroupTransferReceipt>,
}

/// `kiln doctor host` observation required to pass [`HostDrainStepKind::VerifyEvacuation`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvacuationVerification {
    pub evidence: ContentId,
    pub host_cordoned: bool,
    pub active_raft_leaders: u32,
    pub queued_reservations: u32,
    pub running_guests: u32,
    pub active_agents: u32,
    pub host_bound_claims: u32,
}

impl EvacuationVerification {
    #[must_use]
    pub const fn is_clean(&self) -> bool {
        self.host_cordoned
            && self.active_raft_leaders == 0
            && self.queued_reservations == 0
            && self.running_guests == 0
            && self.active_agents == 0
            && self.host_bound_claims == 0
    }
}

/// Result reported by the host shell after executing a requested drain step.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HostDrainStepObservation {
    Confirmed { evidence: ContentId },
    LostReply { cause: String },
    Failed { cause: String, retryable: bool },
}

/// Result reported after reconciling an [`HostDrainStepStatus::Uncertain`] step.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HostDrainReconcileObservation {
    Observed { evidence: ContentId },
    StillUnknown { cause: String },
    Failed { cause: String },
}

/// One post-maintenance rebalance action generated when resuming a drained host.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RebalanceAction {
    UncordonHost {
        host: String,
    },
    RestorePreferredRaftLeader {
        group_name: String,
        target_host: String,
    },
    RebalanceGuest {
        attempt: ContentId,
        from_host: String,
        to_host: String,
    },
}

/// Deterministic post-maintenance resume and rebalance plan.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResumeRebalancePlan {
    pub schema: String,
    pub identity: ContentId,
    pub drain_plan: ContentId,
    pub host: String,
    pub resumed_at_ms: u64,
    pub actions: Vec<RebalanceAction>,
}

/// Mutable state machine tracking a single zero-downtime host drain from planning through resume.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostDrainState {
    pub plan: HostDrainPlan,
    pub outcome: HostDrainOutcome,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub raft_receipt: Option<RaftLeaderReceipt>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub verification: Option<EvacuationVerification>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub resume_plan: Option<ResumeRebalancePlan>,
}
