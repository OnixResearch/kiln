//! Fenced, leased fleet claims with Kiln as the only grantor.

mod batch;
mod checks;
mod engine;
mod liveness;
mod ops;
mod queue;
mod resize;
pub mod resources;
#[cfg(test)]
mod tests;
pub mod transfer;

pub use engine::decide;
pub use kiln_impl_core::fleet_claim_types::{
    ClaimConflict, ClaimState, ClaimWaiter, FleetAgent, FleetClaim, MAX_AGENT_FIELD_BYTES,
    MAX_REX_BLOCK_ID_BYTES, MirrorStatus, OpenNeighborView, TeachingConflict,
};
pub use liveness::{
    DEFAULT_ORPHAN_GRACE_MS, LivenessEvaluation, MAX_LIVENESS_PIDS, MAX_LIVENESS_REX_BLOCKS,
    ORPHANED_RELEASE_REASON, validate_liveness_identity,
};
pub use ops::{claim_identity, pending_mirror_effects};
pub use resources::{
    FLEET_RESOURCE_LEASE_SCHEMA, MAX_COUNTING_PERMIT_LIMIT, MAX_OPEN_RESOURCE_LEASES,
    MAX_RESOURCE_NAME_BYTES, MAX_RESOURCES_PER_LEASE, ResourceLease, ResourceLeaseRequest,
    ResourceLeaseState, ResourceLockError, ResourceLockMode, ResourceLockRequest,
    acquire_resource_leases, lease_proofs_for, release_resource_lease, renew_resource_lease,
    resource_lease_identity, sweep_resource_leases,
};
pub use transfer::{
    CLAIM_HOST_TRANSFER_COMMAND_SCHEMA, ClaimHostTransferCommand, ClaimHostTransferOutcome,
    MAX_CLAIM_HOST_TRANSFER_BATCH, transfer_claim_host, transfer_claim_hosts_batch,
};

pub const FLEET_CLAIM_SCHEMA: &str = "kiln.fleet-claim.v1";
pub const MS_PER_MINUTE: u64 = 60 * 1_000;
pub const DEFAULT_CLAIM_LEASE_MS: u64 = 60 * MS_PER_MINUTE;
pub const MIN_CLAIM_LEASE_MS: u64 = MS_PER_MINUTE;
pub const MAX_CLAIM_LEASE_MS: u64 = 4 * 60 * MS_PER_MINUTE;
/// Whole-machine (`<machine> system`) deploy locks are capped at 30 minutes.
pub const MAX_WHOLE_MACHINE_LEASE_MS: u64 = 30 * MS_PER_MINUTE;
/// Whole-repository (`<owner>/<repo> .`) claims are capped at 20 minutes.
pub const MAX_WHOLE_REPO_LEASE_MS: u64 = 20 * MS_PER_MINUTE;
/// Maximum renewals permitted for a whole-repository claim.
pub const MAX_WHOLE_REPO_RENEWALS: u32 = 1;
/// Minimum distinct touched units required to renew a whole-repository claim without auto-narrowing.
pub const MIN_TOUCHED_UNITS_FOR_WHOLE_RENEW: usize = 3;
/// Grace period before a registered waiter triggers an automatic carve on a whole-repository claim.
pub const AUTO_CARVE_GRACE_MS: u64 = 5 * MS_PER_MINUTE;
/// Explicit grace window after grant before untouched units of a whole-repository claim may be carved.
pub const CARVE_GRACE_MS: u64 = AUTO_CARVE_GRACE_MS;
/// Maximum scopes (primary plus `extra_scopes`) under one atomic claim set.
pub const MAX_SCOPES_PER_CLAIM: usize = 32;
/// Maximum observed touched paths retained on one claim.
pub const MAX_TOUCHED_PATHS_PER_CLAIM: usize = 256;
/// Maximum byte length of a whole-repository claim justification.
pub const MAX_WHOLE_REASON_BYTES: usize = 256;
/// Maximum queued waiters stored across the registry.
pub const MAX_CLAIM_WAITERS: usize = 256;
pub const MAX_OPEN_FLEET_CLAIMS: usize = 256;
/// Maximum simultaneous live claims one agent session may hold.
pub const MAX_OPEN_CLAIMS_PER_HOLDER: usize = 6;
/// Maximum simultaneous whole-target (`.` or `system`) live claims per holder.
pub const MAX_WHOLE_CLAIMS_PER_HOLDER: usize = 2;
/// Maximum simultaneous whole-machine (`<machine> system`) live claims per holder.
pub const MAX_WHOLE_MACHINE_CLAIMS_PER_HOLDER: usize = 1;
pub const MAX_PURPOSE_BYTES: usize = 256;
pub const MAX_RELEASE_NOTE_BYTES: usize = 256;
/// A foreign swarm claim older than this no longer conflicts.
pub const FOREIGN_CLAIM_STALE_MS: u64 = crate::implementation::swarm::STALE_CLAIM_MS;
/// First fence a fresh registry hands out; fences never repeat.
pub const FIRST_FLEET_FENCE: u64 = 1;
/// Release reason rendered for a claim swept after its lease.
pub const EXPIRED_RELEASE_REASON: &str = "lease expired";
/// Release reason rendered when a release carries no note.
pub const DEFAULT_RELEASE_REASON: &str = "released";

/// Maximum permitted lease duration for `scope`.
#[must_use]
pub fn max_lease_for(scope: &crate::scope::FleetScope) -> u64 {
    if scope.is_whole_machine() {
        MAX_WHOLE_MACHINE_LEASE_MS
    } else if scope.is_whole_repo() {
        MAX_WHOLE_REPO_LEASE_MS
    } else {
        MAX_CLAIM_LEASE_MS
    }
}

/// Default lease duration for `scope` (clamped to [`max_lease_for`]).
#[must_use]
pub fn default_lease_for(scope: &crate::scope::FleetScope) -> u64 {
    DEFAULT_CLAIM_LEASE_MS.min(max_lease_for(scope))
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FleetClaimRegistry {
    pub claims: alloc::collections::BTreeMap<crate::types::ContentId, FleetClaim>,
    pub next_fence: u64,
    #[serde(
        default = "crate::support::vec",
        skip_serializing_if = "alloc::vec::Vec::is_empty"
    )]
    pub waiters: alloc::vec::Vec<ClaimWaiter>,
    #[serde(
        default = "crate::support::map",
        skip_serializing_if = "alloc::collections::BTreeMap::is_empty"
    )]
    pub resource_leases: alloc::collections::BTreeMap<crate::types::ContentId, ResourceLease>,
}

impl Default for FleetClaimRegistry {
    fn default() -> Self {
        Self {
            claims: alloc::collections::BTreeMap::new(),
            next_fence: FIRST_FLEET_FENCE,
            waiters: alloc::vec::Vec::new(),
            resource_leases: alloc::collections::BTreeMap::new(),
        }
    }
}

impl FleetClaimRegistry {
    /// Live claims at `now_ms`, in identity order.
    pub fn live(&self, now_ms: u64) -> impl Iterator<Item = &FleetClaim> {
        self.claims
            .values()
            .filter(move |claim| claim.is_live(now_ms))
    }

    /// Number of live whole-repository (`.`) claims open at `now_ms`.
    #[must_use]
    pub fn whole_open_count(&self, now_ms: u64) -> u64 {
        self.live(now_ms)
            .filter(|claim| claim.scope.is_whole_repo())
            .fold(0u64, |acc, _| acc.saturating_add(1))
    }

    /// Total number of currently registered claim waiters.
    #[must_use]
    pub fn waiter_count(&self) -> u64 {
        self.waiters
            .iter()
            .fold(0u64, |acc, _| acc.saturating_add(1))
    }
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ClaimCommand {
    Acquire {
        scope: crate::scope::FleetScope,
        holder: FleetAgent,
        purpose: alloc::string::String,
        lease_ms: u64,
        attempt: Option<crate::types::ContentId>,
    },
    AcquireSet {
        scopes: alloc::vec::Vec<crate::scope::FleetScope>,
        holder: FleetAgent,
        purpose: alloc::string::String,
        lease_ms: u64,
        attempt: Option<crate::types::ContentId>,
        #[serde(default = "crate::support::false_flag")]
        force_whole: bool,
        #[serde(default = "crate::support::none")]
        whole_reason: Option<alloc::string::String>,
        #[serde(default = "crate::support::vec")]
        pinned: alloc::vec::Vec<alloc::string::String>,
        #[serde(default = "crate::support::vec")]
        known_units: alloc::vec::Vec<alloc::string::String>,
        #[serde(default = "crate::support::none")]
        holder_pid: Option<u32>,
        #[serde(default = "crate::support::none")]
        rex_block_id: Option<alloc::string::String>,
    },
    ReportTouched {
        identity: crate::types::ContentId,
        fence: u64,
        files: alloc::vec::Vec<alloc::string::String>,
        #[serde(default = "crate::support::vec")]
        pinned: alloc::vec::Vec<alloc::string::String>,
    },
    RegisterWaiter {
        claim_identity: crate::types::ContentId,
        waiter: FleetAgent,
        requested_scope: crate::scope::FleetScope,
    },
    Renew {
        identity: crate::types::ContentId,
        fence: u64,
        lease_ms: u64,
    },
    Release {
        identity: crate::types::ContentId,
        fence: u64,
        note: alloc::string::String,
    },
    Widen {
        identity: crate::types::ContentId,
        fence: u64,
        new_scope: crate::scope::FleetScope,
        lease_ms: u64,
    },
    Narrow {
        identity: crate::types::ContentId,
        fence: u64,
        new_scope: crate::scope::FleetScope,
    },
    Sweep,
    ReportLiveness {
        host: alloc::string::String,
        #[serde(default = "crate::support::vec")]
        live_pids: alloc::vec::Vec<u32>,
        #[serde(default = "crate::support::vec")]
        live_rex_blocks: alloc::vec::Vec<alloc::string::String>,
        #[serde(default = "crate::support::none")]
        grace_ms: Option<u64>,
    },
    MirrorObserved {
        identity: crate::types::ContentId,
        release: bool,
        status: MirrorStatus,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AttemptScope {
    pub attempt: crate::types::ContentId,
    pub scope: crate::scope::FleetScope,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ForeignClaim {
    pub scope: crate::scope::FleetScope,
    pub message_id: alloc::string::String,
    pub author: alloc::string::String,
    pub date_unix_ms: u64,
}

#[derive(Clone, Copy, Debug)]
pub struct ClaimContext<'a> {
    pub now_ms: u64,
    pub attempts: &'a [AttemptScope],
    pub foreign: &'a [ForeignClaim],
    pub coordinator: &'a str,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaimOutcome {
    Granted(FleetClaim),
    Existing(FleetClaim),
    Renewed(FleetClaim),
    Released(FleetClaim),
    Widened(FleetClaim),
    Narrowed(FleetClaim),
    Touched(FleetClaim),
    WaiterRegistered(ClaimWaiter),
    Swept(alloc::vec::Vec<crate::types::ContentId>),
    LivenessEvaluated(LivenessEvaluation),
    Recorded,
    Conflict(ClaimConflict),
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaimEffect {
    PostClaim {
        identity: crate::types::ContentId,
        subject: alloc::string::String,
        body: alloc::string::String,
    },
    PostRelease {
        identity: crate::types::ContentId,
        subject: alloc::string::String,
        references: Option<alloc::string::String>,
        body: alloc::string::String,
    },
    CarveNotice {
        claim_identity: crate::types::ContentId,
        holder: FleetAgent,
        carved_units: alloc::vec::Vec<alloc::string::String>,
        requester: FleetAgent,
    },
    WaiterPing {
        claim_identity: crate::types::ContentId,
        holder: FleetAgent,
        waiter: FleetAgent,
        requested_scope: crate::scope::FleetScope,
        auto_carve_at_ms: u64,
    },
}

pub(super) type Decided = (
    FleetClaimRegistry,
    ClaimOutcome,
    alloc::vec::Vec<ClaimEffect>,
);
