//! Fenced, leased fleet claims with Kiln as the only grantor.

mod checks;
mod engine;
mod ops;
mod resize;
#[cfg(test)]
mod tests;

pub use engine::{claim_identity, decide, pending_mirror_effects};
pub use kiln_impl_core::fleet_claim_types::{
    ClaimConflict, ClaimState, FleetAgent, FleetClaim, MAX_AGENT_FIELD_BYTES, MirrorStatus,
};

pub const FLEET_CLAIM_SCHEMA: &str = "kiln.fleet-claim.v1";
pub const MS_PER_MINUTE: u64 = 60 * 1_000;
pub const DEFAULT_CLAIM_LEASE_MS: u64 = 60 * MS_PER_MINUTE;
pub const MIN_CLAIM_LEASE_MS: u64 = MS_PER_MINUTE;
pub const MAX_CLAIM_LEASE_MS: u64 = 4 * 60 * MS_PER_MINUTE;
/// Whole-machine (`<machine> system`) deploy locks are capped at 30 minutes.
pub const MAX_WHOLE_MACHINE_LEASE_MS: u64 = 30 * MS_PER_MINUTE;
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
}

impl Default for FleetClaimRegistry {
    fn default() -> Self {
        Self {
            claims: alloc::collections::BTreeMap::new(),
            next_fence: FIRST_FLEET_FENCE,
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
    Swept(alloc::vec::Vec<crate::types::ContentId>),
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
}

pub(super) type Decided = (
    FleetClaimRegistry,
    ClaimOutcome,
    alloc::vec::Vec<ClaimEffect>,
);
