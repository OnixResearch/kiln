//! Obligation completion decisions, check observations, and typed readiness.

mod assess;
mod entry;
mod matchup;
mod types;

pub use assess::decide_obligation_completion;
pub use entry::{HoldReason, PLANNING_STAGES, TypedReadiness, typed_readiness};
pub use types::{
    AuthoritativeCompletion, AuthoritativeVerdict, CanonicalCheckObservation, CheckState,
    EvidenceObservationState, GapReason, ObligationCompletion, ObligationEvidenceObservation,
    ObligationGap, evidence_observations,
};
