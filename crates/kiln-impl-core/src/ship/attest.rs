//! Backend-neutral proof evidence contracts. These records are proposals until
//! the protected implementer validates them against the frozen profile and
//! actual retained execution observations.

mod guard;
mod model;
mod rules;
#[cfg(test)]
mod suite;

pub use self::guard::{expected_binding, identity_list_is_bounded, valid_blake3, valid_sha256};
pub use self::model::{
    LEAN_INVALID_CONTROL_COUNT, MAX_PROOF_ARTIFACT_BYTES, MAX_PROOF_CHECKS, MAX_PROOF_CLAIMS,
    MAX_PROOF_IDENTITIES, MAX_PROOF_LABEL_BYTES, MAX_PROOF_RAW_OUTPUT_BYTES, MAX_PROOF_TEXT_BYTES,
    PROOF_EVIDENCE_SCHEMA, ProofApprovedInput, ProofArtifact, ProofBackend, ProofCheckRequirement,
    ProofCheckResult, ProofClaim, ProofDisposition, ProofEvidenceManifest, ProofExpectedBinding,
    ProofToolIdentity, ProofVerificationPolicy, RetainedProofArtifact,
};
pub use self::rules::validate_manifest;
