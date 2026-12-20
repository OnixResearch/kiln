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
    CompilerLabAuditBinding, DriftConfidence, DriftRelation,
    KAMACITE_VEIN_PROOF_CERT_RECEIPT_SCHEMA_V1, KamaciteVeinProofCertReceiptV1,
    OctetSeamDriftReport, ProofCertGateConfig, SemanticDriftObservation, VeinGateRejectionReason,
    VeinMergeTrainGate, VeinMergeTrainGateInput, VeinMergeTrainGateVerdict,
    evaluate_vein_merge_train_gate,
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
