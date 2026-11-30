#![no_std]
#![forbid(unsafe_code)]
//! Pure differential execution identity, admission, comparison, replay, and accelerator policy.
//!
//! The core receives explicit values and performs no backend, process, file,
//! network, clock, VM, or fault effect.

extern crate alloc;

// r[impl onix.differential_harness.functional_core]
// r[impl onix.differential_harness.source_inventory]
// r[verify onix.differential_harness.functional_core.explicit]
// r[verify onix.differential_harness.source_inventory.complete]
pub mod accelerator;
pub mod coverage;
pub mod diff;
pub mod digest;
mod integer;
pub mod property;
pub mod publication;
pub mod record;
pub mod reproduction;
pub mod request;
pub mod simulation;

pub use accelerator::{
    DisjointWritePlan, LaunchAdmissionError, LaunchGeometry, LaunchIndexError, TransferAction,
    TransferState, TransferTransitionError, WorkItemCoordinate, admit_disjoint_write_launch,
    linear_write_index, transition_transfer,
};
pub use coverage::{
    NegativeTestClass, PositiveTestClass, TestClassError, TestClassInventory, validate_test_classes,
};
pub use diff::{
    Attribution, ComparisonReport, ComparisonVerdict, IndependenceError, MismatchPath,
    MismatchSurface, OracleClassification, OracleError, OracleFixture, OracleReport,
    admit_independent_backends, classify_with_oracle, compare_pairwise,
};
pub use digest::{Identity, IdentityError};
pub use integer::{
    AdmittedCorpusCase, ArithmeticRule, CorpusCaseDraft, CorpusError, CorpusLimits, CorpusOutput,
    CorpusOutputDraft, CorpusWorkload, StencilBoundary, admit_corpus_case, admit_corpus_output,
    evaluate_corpus,
};
pub use property::{
    GeneratedCase, GenerationError, GenerationReport, GenerationStop, GeneratorProfile,
    MetamorphicVerdict, check_metamorphic_relation, generate_cases,
};
pub use publication::{
    GitObjectFormat, GitObjectId, GitObjectIdError, SourceBinding, SourceSelection,
    SourceSelectionError, admit_git_object_id, admit_legacy_sha1_revision, classify_format,
    git_format_supported, source_selection_by_git_object_ids, validate_source_selection,
};
pub use record::{
    AdmittedObservation, CanonicalValue, NormalizedObservation, ObservationAdmissionError,
    ObservationBounds, ObservationProfiles, OptionalOutcome, ResourceOutcome, SemanticEvent,
    admit_observation,
};
pub use reproduction::{
    ChaosControlBinding, EntropyBinding, ReplayArtifact, ReplayContext, ReplayError,
    build_replay_artifact, validate_replay,
};
pub use request::{
    CaseAdmissionError, CaseCondition, CaseDraft, CaseProfiles, ExecutionCase, admit_case,
};
pub use simulation::{
    EvidenceAdmissionError, EvidenceClaim, EvidenceFacts, ExecutionMedium, LegacyEvidenceClass,
    ObservationSource, admit_evidence_claims, admit_legacy_class, claim_label, classify_claim,
    classify_legacy_class, classify_medium, classify_source, legacy_class_label, medium_label,
    project_legacy_class, source_label,
};
