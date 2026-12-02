//! Provider-neutral facts from one admitted selected-work snapshot, and the
//! per-attempt contracts, transitions and completion decisions Kiln owns.
//!
//! An adapter admits the producer record (the producer's own admission decides
//! producer validity) and maps it into these types. Nothing here parses
//! guidance prose, executes actions or grants authority. Lifecycle and
//! obligation meaning stay with the producer; Kiln decides attempt binding,
//! refresh or replan, and whether its own canonical checks and authoritative
//! completion discharge the same obligation identifiers.

mod gate;
mod model;
mod pact;
#[cfg(test)]
mod suite;

pub use gate::{
    AuthoritativeCompletion, AuthoritativeVerdict, CanonicalCheckObservation, CheckState,
    EvidenceObservationState, GapReason, HoldReason, ObligationCompletion,
    ObligationEvidenceObservation, ObligationGap, PLANNING_STAGES, TypedReadiness,
    decide_obligation_completion, evidence_observations, typed_readiness,
};
pub use model::{
    AdmittedSelectedWork, ArtifactStatus, CohortField, CompletionInputs, ContextEntryFact,
    ContextFacts, DependencyFact, EnumerationFacts, EvidenceKind, EvidenceRequirement, FactState,
    IntakeProfile, LIFECYCLE_OWNER, MAX_CHECK_OBSERVATIONS, MAX_SELECTED_WORK_HISTORY,
    NodeSelection, OBLIGATION_GUIDANCE_SCHEMA, ObligationEvaluation, ObligationNode,
    ObligationNodeKind, ObligationOutcome, ObligationPlan, ObligationSection, REPLAN_OWNER,
    ReadinessFacts, ReferenceKind, ReferenceScope, RemainingCondition, RemainingKind,
    RemainingWorkFact, SELECTED_WORK_CONTRACT_SCHEMA, SELECTED_WORK_DISPLAY_SCHEMA,
    SelectedWorkCohort, SourceArtifactFact, SourceFacts, SourceRevisionKind, SourceRootKind,
    StableBlocker, StageReadiness, StageState, UnitState, VERIFICATION_OWNER, WorkReference,
    WorkSelection, WorkUnitFact,
};
pub use pact::{
    AttemptSnapshotContract, BriefState, Currency, DisplayCoverage, DisplayObligation,
    GuidanceAvailability, HistoricalContract, ObligationBrief, ObligationGuidanceProjection,
    RestrictedSelectedWorkDisplay, SelectedWorkHistory, SelectedWorkObservation,
    SelectedWorkSurface, SelectedWorkTransition, SurfaceObservation, TransitionKind, bind_attempt,
    classify_observation, guidance_projection, restricted_display,
};
