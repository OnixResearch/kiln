#![no_std]
#![forbid(unsafe_code)]
//! Pure, bounded component lifecycle decisions.
//!
//! The crate consumes caller-supplied facts and returns transitions or effect
//! plans. It does not load components, execute effects, persist state, inspect
//! clocks, authorize actions, or issue runtime evidence.

extern crate alloc;

mod bounds;
mod counter;
mod finalizer;
mod graph;
mod machine;
mod manifest;
mod name;
mod policy;
mod selection;

pub use bounds::{Limits, LimitsError};
pub use counter::{AcquisitionPosition, Generation, LifecycleEpisode, ScalarError, UsageCount};
pub use finalizer::{
    AcquiredEffect, CleanupAction, CleanupActionState, CleanupEntry, CleanupObservationError,
    CleanupPlan, CleanupPlanError, CleanupTracker, CleanupVerdict, EffectClass, plan_cleanup,
};
pub use graph::{ActiveComponentView, ActiveTopology, WithdrawalError, plan_withdrawal};
pub use machine::{Lifecycle, LifecycleError, LifecycleFence, LifecyclePhase};
pub use manifest::{
    CatalogError, ComponentDeclaration, ComponentGeneration, ProviderSnapshot, Provision,
    Requirement, admit_snapshot,
};
pub use name::{
    CompensationId, ComponentId, EffectId, IdentityError, IdentityKind, ImplementationId,
    InterfaceId, OperationId, ProvisionId, RequirementId, SnapshotId,
};
pub use policy::{
    CurrentComponent, DesiredComponent, HealthObservation, ReconcileAction, ReconcileError,
    cutover_candidate, reconcile,
};
pub use selection::{
    CommittedView, ProviderError, TargetBinding, TargetView, commit_view, resolve_target,
};
