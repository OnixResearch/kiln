#![no_std]
#![cfg_attr(
    not(test),
    deny(
        clippy::wildcard_enum_match_arm,
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation
    )
)]

extern crate alloc;

pub mod change_review;
pub mod cob;
pub mod hosting;
pub mod merge_train;
pub mod projection;
pub mod recipe_verification;
pub mod review;
pub mod semantic_merge;

pub use merge_train::{
    CompiledGuardRule, CompiledMnemeGuardPack, CompilerLabAuditBinding, DEFAULT_GUARD_SEVERITY,
    DriftConfidence, DriftRelation, ExecutableGuardRule, GuardRuleKind, IncidentOrigin,
    KAMACITE_VEIN_PROOF_CERT_RECEIPT_SCHEMA_V1, KamaciteVeinProofCertReceiptV1,
    MAX_ROLLING_PLAYBOOK_ENTRIES, MNEME_COMPILED_GUARDS_SCHEMA_V1, MNEME_COMPILED_PACK_DOMAIN_V1,
    MNEME_GUARD_RULE_DOMAIN_V1, MNEME_PLAYBOOK_ENTRY_DOMAIN_V1, MNEME_PLAYBOOK_ENTRY_SCHEMA_V1,
    ManualIncidentSpec, MnemeGuardViolation, MnemePlaybookFailureEntry, OctetSeamDriftReport,
    PlaybookSeverity, ProofCertGateConfig, SemanticDriftObservation, VeinGateRejectionReason,
    VeinMergeTrainGate, VeinMergeTrainGateInput, VeinMergeTrainGateVerdict,
    build_manual_incident_entry, build_mneme_playbook_entries, build_mneme_playbook_entry,
    compile_mneme_guards, compile_mneme_guards_with_options, compute_guard_rule_blake3,
    evaluate_compiled_guards, evaluate_vein_merge_train_gate, incident_from_chaoscontrol_report,
    matches_scope_glob, merge_playbook_entries, parse_kamacite_receipt_json,
    parse_vein_drift_report_json, synthesize_legacy_guard_rule,
};
pub use recipe_verification::{
    FodProvenanceBinding, OctetCheckBundleBinding, RECIPE_VERIFICATION_ATTESTATION_DOMAIN_V1,
    RECIPE_VERIFICATION_GATE_DOMAIN_V1, RECIPE_VERIFICATION_RECEIPT_SCHEMA_V1,
    REVIEW_SURFACE_PARTITION_DOMAIN_V1, RecipeDerivationMode, RecipeGateRejectionReason,
    RecipeVerificationError, RecipeVerificationGate, RecipeVerificationGateInput,
    RecipeVerificationGateVerdict, RecipeVerificationReceiptV1, ReviewSurfacePartition,
    ReviewSurfaceSummary, compute_recipe_attestation_digest, evaluate_recipe_verification_gate,
    partition_review_surface, validate_recipe_verification_receipt,
};

#[cfg(test)]
pub(crate) use kiln_ci_core::untrusted;
pub(crate) use kiln_ci_core::{gating, monorepo, paths, source, workflow};

#[doc(hidden)]
pub use kiln_types as types;
