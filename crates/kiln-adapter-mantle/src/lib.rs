#![cfg_attr(
    not(test),
    deny(
        clippy::wildcard_enum_match_arm,
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation
    )
)]

mod adapter;
pub mod causal_diff;
pub mod fleet_scheduler;
mod mapping;
mod profile;
mod realize;
pub mod reproducibility;
mod runtime;
pub mod wire;

pub use adapter::MantleAdapter;
pub use causal_diff::{
    CacheMissCausalDiff, CausalDiffEntry, CausalDiffError, DerivationFingerprint, DiffSide,
    MAX_CAUSAL_DIFF_ENTRIES, MAX_FINGERPRINT_MAP_ENTRIES,
};
pub use fleet_scheduler::{
    BuilderHealth, DEFAULT_CACHE_AFFINITY_WEIGHT, DEFAULT_DRF_HEADROOM_WEIGHT,
    DerivationPlacementRequest, FleetBuilderCandidate, FleetMantleScheduler, FleetSchedulerPolicy,
    MAX_FLEET_CANDIDATES, MAX_PLACEMENT_INPUTS, MAX_SUPPORTED_SYSTEMS_PER_BUILDER,
    MAX_WARM_INPUTS_PER_BUILDER, PlacementDecision, PlacementError,
};
pub use profile::*;
pub use realize::*;
pub use reproducibility::{
    DualHostReproducibilityProof, HostBuildAttestation, MAX_REPRODUCIBILITY_ATTESTATIONS,
    ProvenanceChainSummary, ReproducibilityError, ReproducibilityVerdict,
};
pub use runtime::{BoundedMantleRuntime, MantleProcessOutput, MantleRuntime, ProcessInvocation};

#[cfg(test)]
mod fault_tests;
#[cfg(test)]
mod tests;
