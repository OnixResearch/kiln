#![no_std]
#![forbid(unsafe_code)]
//! Pure transactional planning and uncertain-outcome reconciliation.
//!
//! The crate receives explicit facts and returns deterministic plans,
//! classifications, and effect commands. Consumers retain persistence,
//! transactions, clocks, locks, effects, cancellation, cleanup, authority,
//! product policy, and evidence.

extern crate alloc;

mod bounds;
mod cas;
mod execution;
mod issue;
mod name;
mod planner;
mod storage;

pub use bounds::{Bound, Limits};
pub use cas::{
    PublicationClassification, PublicationIntent, PublicationObservation, classify_publication,
    plan_publication,
};
pub use execution::{
    AbandonDecision, AttemptReservation, AttemptState, DispatchIntent,
    DuplicateRiskAcknowledgement, EffectTerminal, RecoveryDecision, ReservationObservation,
    TerminalObservation, UnknownOutcomeAcknowledgement, abandon_attempt, admit_dispatch,
    plan_retry, recover_attempt, reserve_attempt,
};
pub use issue::CoreError;
pub use name::{Blake3IdentityDeriver, Generation, Identity, Revision};
pub use planner::{
    CurrentFacts, FreshnessError, ImmutablePlan, Operation, OperationDraft, PlanningInput,
    Prerequisite, build_plan, check_freshness,
};
pub use storage::{
    CommitObservation, PersistenceBinding, PersistenceDecision, PersistenceState,
    PublishedReservation, QuarantineReason, QuarantineStatus, ReadBackObservation, ReopenIntent,
    admit_published, classify_commit, reconcile_read_back,
};
