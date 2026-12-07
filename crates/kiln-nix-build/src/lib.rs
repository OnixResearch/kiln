#![cfg_attr(
    not(test),
    deny(
        clippy::wildcard_enum_match_arm,
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation
    )
)]

mod composition;
pub mod distributed;
pub mod reuse;
mod state;

pub use composition::{
    NixBuildIntent, admit_task_derivation, build_task, plan_for_admitted_task, plan_for_task,
    profile_for_admitted_task, profile_for_task,
};
pub use distributed::{SealedPipelineRun, StreamingRealizationPipeline};
pub use kiln_ci_core::nix_ci::{
    BuildReuseDisposition, CachedBuildHit, GcRootPlan, ObservedDerivation,
};
pub use reuse::{
    BuildReuseStore, MAX_REUSE_CACHE_BYTES, MAX_REUSE_CACHE_ENTRIES, pin_latest_branch_gc_roots,
};
pub use state::{NixBuildProfileSource, NixBuildState, STATE_SCHEMA};
