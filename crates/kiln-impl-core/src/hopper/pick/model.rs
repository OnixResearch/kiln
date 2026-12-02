//! Admitted selected-work snapshot data model.

mod graph;
mod header;
mod record;

pub use graph::{
    EnumerationFacts, EvidenceKind, EvidenceRequirement, NodeSelection, ObligationEvaluation,
    ObligationNode, ObligationNodeKind, ObligationOutcome, ObligationPlan, ObligationSection,
    ReferenceKind, ReferenceScope, RemainingCondition, RemainingKind, RemainingWorkFact, UnitState,
    WorkReference, WorkUnitFact,
};
pub use header::{
    ArtifactStatus, CohortField, CompletionInputs, ContextEntryFact, ContextFacts, DependencyFact,
    FactState, IntakeProfile, LIFECYCLE_OWNER, MAX_CHECK_OBSERVATIONS, MAX_SELECTED_WORK_HISTORY,
    OBLIGATION_GUIDANCE_SCHEMA, REPLAN_OWNER, ReadinessFacts, SELECTED_WORK_CONTRACT_SCHEMA,
    SELECTED_WORK_DISPLAY_SCHEMA, SelectedWorkCohort, SourceArtifactFact, SourceFacts,
    SourceRevisionKind, SourceRootKind, StableBlocker, StageReadiness, StageState,
    VERIFICATION_OWNER, WorkSelection,
};
pub use record::AdmittedSelectedWork;
