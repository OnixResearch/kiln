//! Pure deterministic zero-trust recipe replay verification and review-surface partitioning.
//!
//! Reconciles claimed commit derivations (`hermetic_recipe`, `pijul_residual`,
//! `fod_inference`) against sandbox replay observations under
//! `(drv_id, recipe_digest, tool_closure_digest)`, emits canonical BLAKE3-pinned
//! `cairn.recipe-verification-receipt.v1` receipts, binds Octet check bundles,
//! and partitions review surfaces fail-closed.
//!
//! Performs no filesystem, environment, clock, or process I/O.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Schema version for `cairn verify-recipe` verification receipts.
pub const RECIPE_VERIFICATION_RECEIPT_SCHEMA_V1: &str = "cairn.recipe-verification-receipt.v1";

/// Domain-separation prefix for deterministic receipt attestation digests.
pub const RECIPE_VERIFICATION_ATTESTATION_DOMAIN_V1: &str =
    "cairn.recipe-verification-receipt.attestation.v1";

/// Domain-separation prefix for deterministic review-surface partition digests.
pub const REVIEW_SURFACE_PARTITION_DOMAIN_V1: &str = "cairn.review-surface-partition.v1";

/// Domain-separation prefix for canonical source-tree digest calculations.
pub const CANONICAL_SOURCE_TREE_DOMAIN_V1: &str = "cairn.recipe-verify.source-tree.v1";

/// Exact length of a canonical lowercase hexadecimal BLAKE3-256 digest.
pub const CANONICAL_BLAKE3_HEX_LENGTH: usize = 64;

const ASCII_CONTROL_END_EXCLUSIVE: u8 = 32;
const ASCII_DELETE: u8 = 127;

/// Returns `true` iff `value` is a canonical 64-character lowercase hexadecimal BLAKE3 digest.
#[must_use]
pub fn is_canonical_blake3_hex(value: &str) -> bool {
    content_identity_core::is_blake3_hex(value)
}

/// Derivation mode declared for a commit in a Cairn change range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecipeDerivationMode {
    /// Pure hermetic recipe whose output tree must match clean sandbox replay.
    HermeticRecipe,
    /// Irreducible hand-edited residual delta requiring human/audit review.
    PijulResidual,
    /// Fixed-output derivation backed by pinned inference provenance.
    FodInference,
}

impl RecipeDerivationMode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::HermeticRecipe => "hermetic_recipe",
            Self::PijulResidual => "pijul_residual",
            Self::FodInference => "fod_inference",
        }
    }
}

/// Review surface partition assigned to a verified commit derivation.
// r[impl derive.cairn.review_partition]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewSurfacePartition {
    /// Clean sandbox replay matched the committed tree; zero manual diff inspection required.
    VerifiedDerived,
    /// Hand-edited residual delta that must remain in mandatory manual review.
    IrreducibleDelta,
    /// Fixed-output inference boundary that must remain in mandatory FOD provenance review.
    FodPinnedBoundary,
}

impl ReviewSurfacePartition {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::VerifiedDerived => "verified_derived",
            Self::IrreducibleDelta => "irreducible_delta",
            Self::FodPinnedBoundary => "fod_pinned_boundary",
        }
    }

    /// Returns `true` when this partition requires human or audit inspection.
    #[must_use]
    pub const fn requires_manual_review(self) -> bool {
        match self {
            Self::VerifiedDerived => false,
            Self::IrreducibleDelta | Self::FodPinnedBoundary => true,
        }
    }
}

/// Pinned fixed-output derivation (FOD) provenance required for `FodInference` commits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FodProvenanceBinding {
    pub expected_tree_id: String,
    pub prompt_digest: String,
    pub model_weights_blake3: String,
    pub seed: u64,
}

/// BLAKE3-pinned checked-Rust Octet evidence bound to a verified derivation or change tip.
// r[impl derive.cairn.octet_binding]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OctetCheckBundleBinding {
    pub bundle_digest: String,
    pub passed_checks: Vec<String>,
    pub failed_checks: Vec<String>,
}

/// Claimed commit derivation metadata supplied by a Cairn change's recipe manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecipeReplayClaim {
    pub drv_id: String,
    pub mode: RecipeDerivationMode,
    pub claimed_tree_id: String,
    pub recipe_digest: String,
    pub tool_closure_digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fod_provenance: Option<FodProvenanceBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub octet_bundle: Option<OctetCheckBundleBinding>,
}

/// Deterministic output produced by replaying a recipe in a clean Mantle sandbox.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecipeReplayObservation {
    pub drv_id: String,
    pub replayed_tree_id: String,
    pub recipe_digest: String,
    pub tool_closure_digest: String,
}

/// Canonical `cairn.recipe-verification-receipt.v1` wire receipt.
// r[impl derive.cairn.verify_recipe]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecipeVerificationReceiptV1 {
    pub schema_version: String,
    pub drv_id: String,
    pub mode: RecipeDerivationMode,
    pub claimed_tree_id: String,
    pub replayed_tree_id: String,
    pub recipe_digest: String,
    pub tool_closure_digest: String,
    pub review_partition: ReviewSurfacePartition,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fod_provenance: Option<FodProvenanceBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub octet_bundle: Option<OctetCheckBundleBinding>,
    pub attestation_digest: String,
}

/// Deterministic partition summary over a validated change range of receipts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewSurfaceSummary {
    pub verified_mechanical_drvs: Vec<String>,
    pub residual_review_drvs: Vec<String>,
    pub fod_inference_drvs: Vec<String>,
    pub manual_review_required: bool,
    pub surface_digest: String,
}

/// Fail-closed validation and replay errors for recipe verification.
// r[impl derive.cairn.tamper_fail_closed]
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RecipeVerificationError {
    #[error("unsupported recipe verification receipt schema: {found}")]
    UnsupportedSchema { found: String },
    #[error("field `{field}` is not a canonical 64-hex lowercase BLAKE3 digest")]
    InvalidDigest { field: &'static str },
    #[error("sandbox replay observation `{field}` does not match the claimed derivation")]
    ReplayBindingMismatch { field: &'static str },
    #[error(
        "smuggled edit detected for hermetic derivation `{drv_id}`: claimed `{claimed_tree_id}` != replayed `{replayed_tree_id}`"
    )]
    SmuggledEditDetected {
        drv_id: String,
        claimed_tree_id: String,
        replayed_tree_id: String,
    },
    #[error("octet check bundle `{bundle_digest}` reported {} failed check(s)", failed_checks.len())]
    OctetChecksFailed {
        bundle_digest: String,
        failed_checks: Vec<String>,
    },
    #[error("verified_derived receipt is missing required octet_bundle")]
    MissingOctetBundle,
    #[error("octet check bundle `{bundle_digest}` must report at least one passed check")]
    EmptyPassedOctetChecks { bundle_digest: String },
    #[error("invalid octet check name in `{field}`")]
    InvalidOctetCheckName { field: &'static str },
    #[error("fod_inference receipt is missing required FOD provenance")]
    MissingFodProvenance,
    #[error("non-FOD receipt must not carry FOD provenance")]
    UnexpectedFodProvenance,
    #[error(
        "FOD expected_tree_id `{expected_tree_id}` does not match claimed_tree_id `{claimed_tree_id}`"
    )]
    FodExpectedTreeMismatch {
        claimed_tree_id: String,
        expected_tree_id: String,
    },
    #[error(
        "FOD replay mismatch for derivation `{drv_id}`: claimed `{claimed_tree_id}` != replayed `{replayed_tree_id}`"
    )]
    FodReplayTreeMismatch {
        drv_id: String,
        claimed_tree_id: String,
        replayed_tree_id: String,
    },
    #[error("invalid source tree path `{path}`")]
    InvalidTreePath { path: String },
    #[error("duplicate source tree path `{path}`")]
    DuplicateTreePath { path: String },
    #[error("derivation mode `{}` cannot be partitioned as `{}`", mode.as_str(), partition.as_str())]
    PartitionPolicyViolation {
        mode: RecipeDerivationMode,
        partition: ReviewSurfacePartition,
    },
    #[error("receipt attestation_digest mismatch: expected `{expected}`, found `{actual}`")]
    AttestationDigestMismatch { expected: String, actual: String },
    #[error("duplicate derivation id `{drv_id}` in change range")]
    DuplicateDerivationId { drv_id: String },
    #[error("recipe verification requires at least one receipt")]
    EmptyChangeRange,
}

/// Validates a relative source tree path fail-closed (no empty, absolute,
/// traversal `..`/`.`, backslash, `//`, or control bytes).
fn validate_relative_tree_path(path: &str) -> Result<(), RecipeVerificationError> {
    if path.is_empty()
        || path.starts_with('/')
        || path.ends_with('/')
        || path.contains('\\')
        || path
            .bytes()
            .any(|byte| byte < ASCII_CONTROL_END_EXCLUSIVE || byte == ASCII_DELETE)
        || path
            .split('/')
            .any(|segment| segment.is_empty() || segment == "." || segment == "..")
    {
        return Err(RecipeVerificationError::InvalidTreePath {
            path: path.to_string(),
        });
    }
    Ok(())
}

/// Computes a deterministic canonical lowercase 64-hex BLAKE3 digest over a set of
/// `(relative_path, content_bytes)` entries sorted by relative path, failing closed
/// on duplicate, empty, traversal (`..`/`.`), or absolute paths.
pub fn compute_canonical_tree_digest_checked(
    entries: &[(&str, &[u8])],
) -> Result<String, RecipeVerificationError> {
    let mut ordered = BTreeMap::new();
    for (path, content) in entries {
        validate_relative_tree_path(path)?;
        if ordered.insert(*path, *content).is_some() {
            return Err(RecipeVerificationError::DuplicateTreePath {
                path: (*path).to_string(),
            });
        }
    }

    let mut hasher = blake3::Hasher::new();
    update_len_prefixed_str(&mut hasher, CANONICAL_SOURCE_TREE_DOMAIN_V1);
    update_len_u64(&mut hasher, ordered.len());
    for (path, content) in ordered {
        update_len_prefixed_str(&mut hasher, path);
        update_len_u64(&mut hasher, content.len());
        hasher.update(content);
    }
    Ok(hasher.finalize().to_hex().to_string())
}

/// Computes a deterministic canonical lowercase 64-hex BLAKE3 digest over a set of
/// `(relative_path, content_bytes)` entries sorted by relative path, failing closed
/// on duplicate or invalid paths.
pub fn compute_canonical_tree_digest(
    entries: &[(&str, &[u8])],
) -> Result<String, RecipeVerificationError> {
    compute_canonical_tree_digest_checked(entries)
}

/// Validates a single [`OctetCheckBundleBinding`] fail-closed.
pub fn validate_octet_check_bundle(
    bundle: &OctetCheckBundleBinding,
) -> Result<(), RecipeVerificationError> {
    if !is_canonical_blake3_hex(&bundle.bundle_digest) {
        return Err(RecipeVerificationError::InvalidDigest {
            field: "octet_bundle.bundle_digest",
        });
    }
    for check in &bundle.passed_checks {
        if !is_valid_check_name(check) {
            return Err(RecipeVerificationError::InvalidOctetCheckName {
                field: "octet_bundle.passed_checks",
            });
        }
    }
    for check in &bundle.failed_checks {
        if !is_valid_check_name(check) {
            return Err(RecipeVerificationError::InvalidOctetCheckName {
                field: "octet_bundle.failed_checks",
            });
        }
    }
    if !bundle.failed_checks.is_empty() {
        return Err(RecipeVerificationError::OctetChecksFailed {
            bundle_digest: bundle.bundle_digest.clone(),
            failed_checks: bundle.failed_checks.clone(),
        });
    }
    if bundle.passed_checks.is_empty() {
        return Err(RecipeVerificationError::EmptyPassedOctetChecks {
            bundle_digest: bundle.bundle_digest.clone(),
        });
    }
    Ok(())
}

/// Computes the deterministic domain-separated BLAKE3 attestation digest for a receipt.
#[must_use]
pub fn compute_recipe_attestation_digest(receipt: &RecipeVerificationReceiptV1) -> String {
    let mut hasher = blake3::Hasher::new();
    update_len_prefixed_str(&mut hasher, RECIPE_VERIFICATION_ATTESTATION_DOMAIN_V1);
    update_len_prefixed_str(&mut hasher, &receipt.schema_version);
    update_len_prefixed_str(&mut hasher, &receipt.drv_id);
    update_len_prefixed_str(&mut hasher, receipt.mode.as_str());
    update_len_prefixed_str(&mut hasher, &receipt.claimed_tree_id);
    update_len_prefixed_str(&mut hasher, &receipt.replayed_tree_id);
    update_len_prefixed_str(&mut hasher, &receipt.recipe_digest);
    update_len_prefixed_str(&mut hasher, &receipt.tool_closure_digest);
    update_len_prefixed_str(&mut hasher, receipt.review_partition.as_str());

    match &receipt.fod_provenance {
        None => {
            hasher.update(&[0_u8]);
        }
        Some(fod) => {
            hasher.update(&[1_u8]);
            update_len_prefixed_str(&mut hasher, &fod.expected_tree_id);
            update_len_prefixed_str(&mut hasher, &fod.prompt_digest);
            update_len_prefixed_str(&mut hasher, &fod.model_weights_blake3);
            hasher.update(&fod.seed.to_le_bytes());
        }
    }

    match &receipt.octet_bundle {
        None => {
            hasher.update(&[0_u8]);
        }
        Some(bundle) => {
            hasher.update(&[1_u8]);
            update_len_prefixed_str(&mut hasher, &bundle.bundle_digest);
            update_len_u64(&mut hasher, bundle.passed_checks.len());
            for check in &bundle.passed_checks {
                update_len_prefixed_str(&mut hasher, check);
            }
            update_len_u64(&mut hasher, bundle.failed_checks.len());
            for check in &bundle.failed_checks {
                update_len_prefixed_str(&mut hasher, check);
            }
        }
    }

    hasher.finalize().to_hex().to_string()
}

/// Verifies a claimed commit derivation against a clean sandbox replay observation
/// under `(drv_id, recipe_digest, tool_closure_digest)` and emits a canonical
/// `cairn.recipe-verification-receipt.v1` receipt.
///
/// Fails closed if:
/// - any BLAKE3 digest is non-canonical (uppercase, prefixed, wrong length, non-hex),
/// - the replay observation does not bind to the exact `(drv_id, recipe_digest, tool_closure_digest)`,
/// - a `HermeticRecipe` commit's `replayed_tree_id != claimed_tree_id` (emits
///   [`RecipeVerificationError::SmuggledEditDetected`], never `VerifiedDerived`),
/// - an `FodInference` commit lacks pinned FOD provenance or its `expected_tree_id` diverges,
/// - any bound Octet check failed.
// r[impl derive.cairn.verify_recipe]
// r[impl derive.cairn.tamper_fail_closed]
pub fn verify_recipe_replay(
    claim: &RecipeReplayClaim,
    observation: &RecipeReplayObservation,
) -> Result<RecipeVerificationReceiptV1, RecipeVerificationError> {
    validate_digest_field("claim.drv_id", &claim.drv_id)?;
    validate_digest_field("claim.claimed_tree_id", &claim.claimed_tree_id)?;
    validate_digest_field("claim.recipe_digest", &claim.recipe_digest)?;
    validate_digest_field("claim.tool_closure_digest", &claim.tool_closure_digest)?;

    validate_digest_field("observation.drv_id", &observation.drv_id)?;
    validate_digest_field(
        "observation.replayed_tree_id",
        &observation.replayed_tree_id,
    )?;
    validate_digest_field("observation.recipe_digest", &observation.recipe_digest)?;
    validate_digest_field(
        "observation.tool_closure_digest",
        &observation.tool_closure_digest,
    )?;

    if observation.drv_id != claim.drv_id {
        return Err(RecipeVerificationError::ReplayBindingMismatch { field: "drv_id" });
    }
    if observation.recipe_digest != claim.recipe_digest {
        return Err(RecipeVerificationError::ReplayBindingMismatch {
            field: "recipe_digest",
        });
    }
    if observation.tool_closure_digest != claim.tool_closure_digest {
        return Err(RecipeVerificationError::ReplayBindingMismatch {
            field: "tool_closure_digest",
        });
    }

    if let Some(bundle) = &claim.octet_bundle {
        validate_octet_check_bundle(bundle)?;
    }

    let review_partition = match claim.mode {
        RecipeDerivationMode::HermeticRecipe => {
            if claim.fod_provenance.is_some() {
                return Err(RecipeVerificationError::UnexpectedFodProvenance);
            }
            if observation.replayed_tree_id != claim.claimed_tree_id {
                return Err(RecipeVerificationError::SmuggledEditDetected {
                    drv_id: claim.drv_id.clone(),
                    claimed_tree_id: claim.claimed_tree_id.clone(),
                    replayed_tree_id: observation.replayed_tree_id.clone(),
                });
            }
            if claim.octet_bundle.is_none() {
                return Err(RecipeVerificationError::MissingOctetBundle);
            }
            ReviewSurfacePartition::VerifiedDerived
        }
        RecipeDerivationMode::PijulResidual => {
            if claim.fod_provenance.is_some() {
                return Err(RecipeVerificationError::UnexpectedFodProvenance);
            }
            ReviewSurfacePartition::IrreducibleDelta
        }
        RecipeDerivationMode::FodInference => {
            let Some(fod) = &claim.fod_provenance else {
                return Err(RecipeVerificationError::MissingFodProvenance);
            };
            validate_digest_field("fod_provenance.expected_tree_id", &fod.expected_tree_id)?;
            validate_digest_field("fod_provenance.prompt_digest", &fod.prompt_digest)?;
            validate_digest_field(
                "fod_provenance.model_weights_blake3",
                &fod.model_weights_blake3,
            )?;
            if fod.expected_tree_id != claim.claimed_tree_id {
                return Err(RecipeVerificationError::FodExpectedTreeMismatch {
                    claimed_tree_id: claim.claimed_tree_id.clone(),
                    expected_tree_id: fod.expected_tree_id.clone(),
                });
            }
            if observation.replayed_tree_id != claim.claimed_tree_id {
                return Err(RecipeVerificationError::FodReplayTreeMismatch {
                    drv_id: claim.drv_id.clone(),
                    claimed_tree_id: claim.claimed_tree_id.clone(),
                    replayed_tree_id: observation.replayed_tree_id.clone(),
                });
            }
            ReviewSurfacePartition::FodPinnedBoundary
        }
    };

    let mut receipt = RecipeVerificationReceiptV1 {
        schema_version: RECIPE_VERIFICATION_RECEIPT_SCHEMA_V1.to_string(),
        drv_id: claim.drv_id.clone(),
        mode: claim.mode,
        claimed_tree_id: claim.claimed_tree_id.clone(),
        replayed_tree_id: observation.replayed_tree_id.clone(),
        recipe_digest: claim.recipe_digest.clone(),
        tool_closure_digest: claim.tool_closure_digest.clone(),
        review_partition,
        fod_provenance: claim.fod_provenance.clone(),
        octet_bundle: claim.octet_bundle.clone(),
        attestation_digest: String::new(),
    };
    receipt.attestation_digest = compute_recipe_attestation_digest(&receipt);
    validate_recipe_verification_receipt(&receipt)?;
    Ok(receipt)
}

/// Validates a `cairn.recipe-verification-receipt.v1` receipt fail-closed.
// r[impl derive.cairn.verify_recipe]
// r[impl derive.cairn.tamper_fail_closed]
pub fn validate_recipe_verification_receipt(
    receipt: &RecipeVerificationReceiptV1,
) -> Result<(), RecipeVerificationError> {
    if receipt.schema_version != RECIPE_VERIFICATION_RECEIPT_SCHEMA_V1 {
        return Err(RecipeVerificationError::UnsupportedSchema {
            found: receipt.schema_version.clone(),
        });
    }

    validate_digest_field("drv_id", &receipt.drv_id)?;
    validate_digest_field("claimed_tree_id", &receipt.claimed_tree_id)?;
    validate_digest_field("replayed_tree_id", &receipt.replayed_tree_id)?;
    validate_digest_field("recipe_digest", &receipt.recipe_digest)?;
    validate_digest_field("tool_closure_digest", &receipt.tool_closure_digest)?;
    validate_digest_field("attestation_digest", &receipt.attestation_digest)?;

    match receipt.mode {
        RecipeDerivationMode::HermeticRecipe => {
            if receipt.fod_provenance.is_some() {
                return Err(RecipeVerificationError::UnexpectedFodProvenance);
            }
            if receipt.replayed_tree_id != receipt.claimed_tree_id {
                return Err(RecipeVerificationError::SmuggledEditDetected {
                    drv_id: receipt.drv_id.clone(),
                    claimed_tree_id: receipt.claimed_tree_id.clone(),
                    replayed_tree_id: receipt.replayed_tree_id.clone(),
                });
            }
            if receipt.review_partition != ReviewSurfacePartition::VerifiedDerived {
                return Err(RecipeVerificationError::PartitionPolicyViolation {
                    mode: receipt.mode,
                    partition: receipt.review_partition,
                });
            }
            if receipt.octet_bundle.is_none() {
                return Err(RecipeVerificationError::MissingOctetBundle);
            }
        }
        RecipeDerivationMode::PijulResidual => {
            if receipt.fod_provenance.is_some() {
                return Err(RecipeVerificationError::UnexpectedFodProvenance);
            }
            if receipt.review_partition != ReviewSurfacePartition::IrreducibleDelta {
                return Err(RecipeVerificationError::PartitionPolicyViolation {
                    mode: receipt.mode,
                    partition: receipt.review_partition,
                });
            }
        }
        RecipeDerivationMode::FodInference => {
            if receipt.review_partition != ReviewSurfacePartition::FodPinnedBoundary {
                return Err(RecipeVerificationError::PartitionPolicyViolation {
                    mode: receipt.mode,
                    partition: receipt.review_partition,
                });
            }
            let Some(fod) = &receipt.fod_provenance else {
                return Err(RecipeVerificationError::MissingFodProvenance);
            };
            validate_digest_field("fod_provenance.expected_tree_id", &fod.expected_tree_id)?;
            validate_digest_field("fod_provenance.prompt_digest", &fod.prompt_digest)?;
            validate_digest_field(
                "fod_provenance.model_weights_blake3",
                &fod.model_weights_blake3,
            )?;
            if fod.expected_tree_id != receipt.claimed_tree_id {
                return Err(RecipeVerificationError::FodExpectedTreeMismatch {
                    claimed_tree_id: receipt.claimed_tree_id.clone(),
                    expected_tree_id: fod.expected_tree_id.clone(),
                });
            }
            if receipt.replayed_tree_id != receipt.claimed_tree_id {
                return Err(RecipeVerificationError::FodReplayTreeMismatch {
                    drv_id: receipt.drv_id.clone(),
                    claimed_tree_id: receipt.claimed_tree_id.clone(),
                    replayed_tree_id: receipt.replayed_tree_id.clone(),
                });
            }
        }
    }

    if let Some(bundle) = &receipt.octet_bundle {
        validate_octet_check_bundle(bundle)?;
    }

    let expected_attestation = compute_recipe_attestation_digest(receipt);
    if receipt.attestation_digest != expected_attestation {
        return Err(RecipeVerificationError::AttestationDigestMismatch {
            expected: expected_attestation,
            actual: receipt.attestation_digest.clone(),
        });
    }

    Ok(())
}

/// Validates and partitions a change range of receipts into verified-derived,
/// irreducible-delta, and FOD-pinned review surfaces.
// r[impl derive.cairn.review_partition]
pub fn partition_review_surface(
    receipts: &[RecipeVerificationReceiptV1],
) -> Result<ReviewSurfaceSummary, RecipeVerificationError> {
    if receipts.is_empty() {
        return Err(RecipeVerificationError::EmptyChangeRange);
    }

    let mut seen_drvs = BTreeSet::new();
    let mut verified_mechanical_drvs = Vec::new();
    let mut residual_review_drvs = Vec::new();
    let mut fod_inference_drvs = Vec::new();

    for receipt in receipts {
        validate_recipe_verification_receipt(receipt)?;
        if !seen_drvs.insert(receipt.drv_id.clone()) {
            return Err(RecipeVerificationError::DuplicateDerivationId {
                drv_id: receipt.drv_id.clone(),
            });
        }
        match receipt.review_partition {
            ReviewSurfacePartition::VerifiedDerived => {
                verified_mechanical_drvs.push(receipt.drv_id.clone());
            }
            ReviewSurfacePartition::IrreducibleDelta => {
                residual_review_drvs.push(receipt.drv_id.clone());
            }
            ReviewSurfacePartition::FodPinnedBoundary => {
                fod_inference_drvs.push(receipt.drv_id.clone());
            }
        }
    }

    verified_mechanical_drvs.sort();
    residual_review_drvs.sort();
    fod_inference_drvs.sort();

    let mut sorted_receipts: Vec<&RecipeVerificationReceiptV1> = receipts.iter().collect();
    sorted_receipts.sort_by(|left, right| left.drv_id.cmp(&right.drv_id));

    let manual_review_required = !residual_review_drvs.is_empty() || !fod_inference_drvs.is_empty();
    let surface_digest = compute_surface_digest(
        &verified_mechanical_drvs,
        &residual_review_drvs,
        &fod_inference_drvs,
        &sorted_receipts,
        manual_review_required,
    );

    Ok(ReviewSurfaceSummary {
        verified_mechanical_drvs,
        residual_review_drvs,
        fod_inference_drvs,
        manual_review_required,
        surface_digest,
    })
}

fn validate_digest_field(field: &'static str, value: &str) -> Result<(), RecipeVerificationError> {
    if is_canonical_blake3_hex(value) {
        Ok(())
    } else {
        Err(RecipeVerificationError::InvalidDigest { field })
    }
}

fn is_valid_check_name(value: &str) -> bool {
    !value.is_empty()
        && value.trim() == value
        && !value
            .bytes()
            .any(|byte| byte < ASCII_CONTROL_END_EXCLUSIVE || byte == ASCII_DELETE)
}

fn update_len_u64(hasher: &mut blake3::Hasher, value: usize) {
    let len = u64::try_from(value).unwrap_or(0);
    hasher.update(&len.to_le_bytes());
}

fn update_len_prefixed_str(hasher: &mut blake3::Hasher, value: &str) {
    update_len_u64(hasher, value.len());
    hasher.update(value.as_bytes());
}

fn compute_surface_digest(
    verified_mechanical_drvs: &[String],
    residual_review_drvs: &[String],
    fod_inference_drvs: &[String],
    receipts: &[&RecipeVerificationReceiptV1],
    manual_review_required: bool,
) -> String {
    let mut hasher = blake3::Hasher::new();
    update_len_prefixed_str(&mut hasher, REVIEW_SURFACE_PARTITION_DOMAIN_V1);

    update_len_u64(&mut hasher, verified_mechanical_drvs.len());
    for drv in verified_mechanical_drvs {
        update_len_prefixed_str(&mut hasher, drv);
    }

    update_len_u64(&mut hasher, residual_review_drvs.len());
    for drv in residual_review_drvs {
        update_len_prefixed_str(&mut hasher, drv);
    }

    update_len_u64(&mut hasher, fod_inference_drvs.len());
    for drv in fod_inference_drvs {
        update_len_prefixed_str(&mut hasher, drv);
    }

    update_len_u64(&mut hasher, receipts.len());
    for receipt in receipts {
        update_len_prefixed_str(&mut hasher, &receipt.attestation_digest);
    }

    hasher.update(&[u8::from(manual_review_required)]);
    hasher.finalize().to_hex().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex64(ch: char) -> String {
        std::iter::repeat_n(ch, CANONICAL_BLAKE3_HEX_LENGTH).collect()
    }

    fn passing_octet_bundle() -> OctetCheckBundleBinding {
        OctetCheckBundleBinding {
            bundle_digest: hex64('c'),
            passed_checks: vec!["verified_purity".to_string(), "no_unwrap_used".to_string()],
            failed_checks: vec![],
        }
    }

    #[test]
    fn pure_hermetic_rustfmt_replay_yields_verified_derived_receipt() {
        let formatted_tree = compute_canonical_tree_digest(&[
            (
                "src/auth.rs",
                b"pub fn allow(admin: bool) -> bool {\n    admin\n}\n",
            ),
            ("src/lib.rs", b"pub mod auth;\n"),
        ])
        .unwrap_or_default();

        let claim = RecipeReplayClaim {
            drv_id: hex64('1'),
            mode: RecipeDerivationMode::HermeticRecipe,
            claimed_tree_id: formatted_tree.clone(),
            recipe_digest: hex64('2'),
            tool_closure_digest: hex64('3'),
            fod_provenance: None,
            octet_bundle: Some(passing_octet_bundle()),
        };
        let observation = RecipeReplayObservation {
            drv_id: hex64('1'),
            replayed_tree_id: formatted_tree.clone(),
            recipe_digest: hex64('2'),
            tool_closure_digest: hex64('3'),
        };

        let receipt = verify_recipe_replay(&claim, &observation);
        assert!(receipt.is_ok());
        if let Ok(receipt) = receipt {
            assert_eq!(
                receipt.schema_version,
                RECIPE_VERIFICATION_RECEIPT_SCHEMA_V1
            );
            assert_eq!(
                receipt.review_partition,
                ReviewSurfacePartition::VerifiedDerived
            );
            assert!(!receipt.review_partition.requires_manual_review());
            assert_eq!(receipt.claimed_tree_id, formatted_tree);
            assert_eq!(receipt.replayed_tree_id, formatted_tree);
            assert!(is_canonical_blake3_hex(&receipt.attestation_digest));

            let summary = partition_review_surface(&[receipt]);
            assert!(summary.is_ok());
            if let Ok(summary) = summary {
                assert_eq!(summary.verified_mechanical_drvs, vec![hex64('1')]);
                assert!(summary.residual_review_drvs.is_empty());
                assert!(summary.fod_inference_drvs.is_empty());
                assert!(!summary.manual_review_required);
            }
        }
    }

    #[test]
    fn smuggled_one_byte_backdoor_in_rustfmt_commit_fails_closed() {
        // r[verify derive.cairn.tamper_fail_closed]
        // Clean sandbox replay of `rustfmt --edition 2024`:
        let clean_replayed_tree = compute_canonical_tree_digest(&[
            (
                "src/auth.rs",
                b"pub fn allow(admin: bool) -> bool {\n    admin\n}\n",
            ),
            ("src/lib.rs", b"pub mod auth;\n"),
        ])
        .unwrap_or_default();
        // Committed tree smuggles a 1-byte backdoor flip (`admin` -> `!admin` or `0` -> `1` in check):
        let backdoored_committed_tree = compute_canonical_tree_digest(&[
            (
                "src/auth.rs",
                b"pub fn allow(admin: bool) -> bool {\n    !admin\n}\n",
            ),
            ("src/lib.rs", b"pub mod auth;\n"),
        ])
        .unwrap_or_default();
        assert_ne!(clean_replayed_tree, backdoored_committed_tree);

        let claim = RecipeReplayClaim {
            drv_id: hex64('a'),
            mode: RecipeDerivationMode::HermeticRecipe,
            claimed_tree_id: backdoored_committed_tree.clone(),
            recipe_digest: hex64('b'),
            tool_closure_digest: hex64('d'),
            fod_provenance: None,
            octet_bundle: Some(passing_octet_bundle()),
        };
        let observation = RecipeReplayObservation {
            drv_id: hex64('a'),
            replayed_tree_id: clean_replayed_tree.clone(),
            recipe_digest: hex64('b'),
            tool_closure_digest: hex64('d'),
        };

        let result = verify_recipe_replay(&claim, &observation);
        assert_eq!(
            result,
            Err(RecipeVerificationError::SmuggledEditDetected {
                drv_id: hex64('a'),
                claimed_tree_id: backdoored_committed_tree,
                replayed_tree_id: clean_replayed_tree,
            })
        );
    }

    #[test]
    fn partitions_hermetic_residual_and_fod_commits_correctly() {
        let tree_1 = compute_canonical_tree_digest(&[("a.rs", b"fn a() {}\n")]).unwrap_or_default();
        let tree_2 = compute_canonical_tree_digest(&[("b.rs", b"fn b() {}\n")]).unwrap_or_default();
        let tree_3 = compute_canonical_tree_digest(&[("c.rs", b"fn c() {}\n")]).unwrap_or_default();

        let r1 = verify_recipe_replay(
            &RecipeReplayClaim {
                drv_id: hex64('1'),
                mode: RecipeDerivationMode::HermeticRecipe,
                claimed_tree_id: tree_1.clone(),
                recipe_digest: hex64('2'),
                tool_closure_digest: hex64('3'),
                fod_provenance: None,
                octet_bundle: Some(passing_octet_bundle()),
            },
            &RecipeReplayObservation {
                drv_id: hex64('1'),
                replayed_tree_id: tree_1,
                recipe_digest: hex64('2'),
                tool_closure_digest: hex64('3'),
            },
        );
        let r2 = verify_recipe_replay(
            &RecipeReplayClaim {
                drv_id: hex64('4'),
                mode: RecipeDerivationMode::PijulResidual,
                claimed_tree_id: tree_2.clone(),
                recipe_digest: hex64('5'),
                tool_closure_digest: hex64('3'),
                fod_provenance: None,
                octet_bundle: None,
            },
            &RecipeReplayObservation {
                drv_id: hex64('4'),
                replayed_tree_id: tree_2,
                recipe_digest: hex64('5'),
                tool_closure_digest: hex64('3'),
            },
        );
        let r3 = verify_recipe_replay(
            &RecipeReplayClaim {
                drv_id: hex64('6'),
                mode: RecipeDerivationMode::FodInference,
                claimed_tree_id: tree_3.clone(),
                recipe_digest: hex64('7'),
                tool_closure_digest: hex64('3'),
                fod_provenance: Some(FodProvenanceBinding {
                    expected_tree_id: tree_3.clone(),
                    prompt_digest: hex64('8'),
                    model_weights_blake3: hex64('9'),
                    seed: 1337,
                }),
                octet_bundle: None,
            },
            &RecipeReplayObservation {
                drv_id: hex64('6'),
                replayed_tree_id: tree_3,
                recipe_digest: hex64('7'),
                tool_closure_digest: hex64('3'),
            },
        );

        assert!(r1.is_ok() && r2.is_ok() && r3.is_ok());
        if let (Ok(r1), Ok(r2), Ok(r3)) = (r1, r2, r3) {
            assert_eq!(r1.review_partition, ReviewSurfacePartition::VerifiedDerived);
            assert_eq!(
                r2.review_partition,
                ReviewSurfacePartition::IrreducibleDelta
            );
            assert_eq!(
                r3.review_partition,
                ReviewSurfacePartition::FodPinnedBoundary
            );

            let summary = partition_review_surface(&[r1, r2, r3]);
            assert!(summary.is_ok());
            if let Ok(summary) = summary {
                assert_eq!(summary.verified_mechanical_drvs, vec![hex64('1')]);
                assert_eq!(summary.residual_review_drvs, vec![hex64('4')]);
                assert_eq!(summary.fod_inference_drvs, vec![hex64('6')]);
                assert!(summary.manual_review_required);
                assert!(is_canonical_blake3_hex(&summary.surface_digest));
            }
        }
    }

    #[test]
    fn fails_closed_when_any_octet_check_failed() {
        let tree = hex64('a');
        let claim = RecipeReplayClaim {
            drv_id: hex64('1'),
            mode: RecipeDerivationMode::HermeticRecipe,
            claimed_tree_id: tree.clone(),
            recipe_digest: hex64('2'),
            tool_closure_digest: hex64('3'),
            fod_provenance: None,
            octet_bundle: Some(OctetCheckBundleBinding {
                bundle_digest: hex64('e'),
                passed_checks: vec!["verified_purity".to_string()],
                failed_checks: vec!["no_panic".to_string()],
            }),
        };
        let observation = RecipeReplayObservation {
            drv_id: hex64('1'),
            replayed_tree_id: tree,
            recipe_digest: hex64('2'),
            tool_closure_digest: hex64('3'),
        };

        assert_eq!(
            verify_recipe_replay(&claim, &observation),
            Err(RecipeVerificationError::OctetChecksFailed {
                bundle_digest: hex64('e'),
                failed_checks: vec!["no_panic".to_string()],
            })
        );
    }

    #[test]
    fn fails_closed_on_uppercase_digest_and_replay_binding_mismatch() {
        let uppercase_claim = RecipeReplayClaim {
            drv_id: hex64('A'),
            mode: RecipeDerivationMode::HermeticRecipe,
            claimed_tree_id: hex64('1'),
            recipe_digest: hex64('2'),
            tool_closure_digest: hex64('3'),
            fod_provenance: None,
            octet_bundle: None,
        };
        let observation = RecipeReplayObservation {
            drv_id: hex64('a'),
            replayed_tree_id: hex64('1'),
            recipe_digest: hex64('2'),
            tool_closure_digest: hex64('3'),
        };
        assert_eq!(
            verify_recipe_replay(&uppercase_claim, &observation),
            Err(RecipeVerificationError::InvalidDigest {
                field: "claim.drv_id",
            })
        );

        let mismatched_tool = RecipeReplayClaim {
            drv_id: hex64('a'),
            mode: RecipeDerivationMode::HermeticRecipe,
            claimed_tree_id: hex64('1'),
            recipe_digest: hex64('2'),
            tool_closure_digest: hex64('9'),
            fod_provenance: None,
            octet_bundle: None,
        };
        assert_eq!(
            verify_recipe_replay(&mismatched_tool, &observation),
            Err(RecipeVerificationError::ReplayBindingMismatch {
                field: "tool_closure_digest",
            })
        );
    }

    #[test]
    fn fails_closed_on_missing_or_mismatched_fod_provenance() {
        let missing_fod = RecipeReplayClaim {
            drv_id: hex64('1'),
            mode: RecipeDerivationMode::FodInference,
            claimed_tree_id: hex64('2'),
            recipe_digest: hex64('3'),
            tool_closure_digest: hex64('4'),
            fod_provenance: None,
            octet_bundle: None,
        };
        let obs = RecipeReplayObservation {
            drv_id: hex64('1'),
            replayed_tree_id: hex64('2'),
            recipe_digest: hex64('3'),
            tool_closure_digest: hex64('4'),
        };
        assert_eq!(
            verify_recipe_replay(&missing_fod, &obs),
            Err(RecipeVerificationError::MissingFodProvenance)
        );

        let mismatched_fod = RecipeReplayClaim {
            fod_provenance: Some(FodProvenanceBinding {
                expected_tree_id: hex64('f'),
                prompt_digest: hex64('5'),
                model_weights_blake3: hex64('6'),
                seed: 9,
            }),
            ..missing_fod
        };
        assert_eq!(
            verify_recipe_replay(&mismatched_fod, &obs),
            Err(RecipeVerificationError::FodExpectedTreeMismatch {
                claimed_tree_id: hex64('2'),
                expected_tree_id: hex64('f'),
            })
        );
    }

    #[test]
    fn fails_closed_on_missing_or_empty_octet_bundle_for_verified_derived() {
        let tree = hex64('a');
        let observation = RecipeReplayObservation {
            drv_id: hex64('1'),
            replayed_tree_id: tree.clone(),
            recipe_digest: hex64('2'),
            tool_closure_digest: hex64('3'),
        };
        let missing = RecipeReplayClaim {
            drv_id: hex64('1'),
            mode: RecipeDerivationMode::HermeticRecipe,
            claimed_tree_id: tree.clone(),
            recipe_digest: hex64('2'),
            tool_closure_digest: hex64('3'),
            fod_provenance: None,
            octet_bundle: None,
        };
        assert_eq!(
            verify_recipe_replay(&missing, &observation),
            Err(RecipeVerificationError::MissingOctetBundle)
        );

        let empty_passed = RecipeReplayClaim {
            octet_bundle: Some(OctetCheckBundleBinding {
                bundle_digest: hex64('4'),
                passed_checks: vec![],
                failed_checks: vec![],
            }),
            ..missing
        };
        assert_eq!(
            verify_recipe_replay(&empty_passed, &observation),
            Err(RecipeVerificationError::EmptyPassedOctetChecks {
                bundle_digest: hex64('4'),
            })
        );
    }

    #[test]
    fn fails_closed_on_fod_replay_divergence() {
        let claim = RecipeReplayClaim {
            drv_id: hex64('1'),
            mode: RecipeDerivationMode::FodInference,
            claimed_tree_id: hex64('2'),
            recipe_digest: hex64('3'),
            tool_closure_digest: hex64('4'),
            fod_provenance: Some(FodProvenanceBinding {
                expected_tree_id: hex64('2'),
                prompt_digest: hex64('5'),
                model_weights_blake3: hex64('6'),
                seed: 7,
            }),
            octet_bundle: None,
        };
        let diverged_obs = RecipeReplayObservation {
            drv_id: hex64('1'),
            replayed_tree_id: hex64('e'),
            recipe_digest: hex64('3'),
            tool_closure_digest: hex64('4'),
        };
        assert_eq!(
            verify_recipe_replay(&claim, &diverged_obs),
            Err(RecipeVerificationError::FodReplayTreeMismatch {
                drv_id: hex64('1'),
                claimed_tree_id: hex64('2'),
                replayed_tree_id: hex64('e'),
            })
        );
    }

    #[test]
    fn canonical_tree_digest_rejects_duplicates_traversal_and_absolute_paths() {
        assert_eq!(
            compute_canonical_tree_digest(&[("src/lib.rs", b"a"), ("src/lib.rs", b"b")]),
            Err(RecipeVerificationError::DuplicateTreePath {
                path: "src/lib.rs".to_string(),
            })
        );
        for bad in [
            "",
            "/etc/passwd",
            "../secret.rs",
            "src/../lib.rs",
            "./lib.rs",
            "src//lib.rs",
            "src/lib.rs/",
            "src\\lib.rs",
        ] {
            assert_eq!(
                compute_canonical_tree_digest(&[(bad, b"x")]),
                Err(RecipeVerificationError::InvalidTreePath {
                    path: bad.to_string(),
                })
            );
        }
    }

    #[test]
    fn review_surface_digest_is_canonical_across_input_orderings() {
        let tree_a = compute_canonical_tree_digest(&[("a.rs", b"a")]).unwrap_or_default();
        let tree_b = compute_canonical_tree_digest(&[("b.rs", b"b")]).unwrap_or_default();
        let r_a = verify_recipe_replay(
            &RecipeReplayClaim {
                drv_id: hex64('b'),
                mode: RecipeDerivationMode::HermeticRecipe,
                claimed_tree_id: tree_a.clone(),
                recipe_digest: hex64('2'),
                tool_closure_digest: hex64('3'),
                fod_provenance: None,
                octet_bundle: Some(passing_octet_bundle()),
            },
            &RecipeReplayObservation {
                drv_id: hex64('b'),
                replayed_tree_id: tree_a,
                recipe_digest: hex64('2'),
                tool_closure_digest: hex64('3'),
            },
        );
        let r_b = verify_recipe_replay(
            &RecipeReplayClaim {
                drv_id: hex64('1'),
                mode: RecipeDerivationMode::HermeticRecipe,
                claimed_tree_id: tree_b.clone(),
                recipe_digest: hex64('2'),
                tool_closure_digest: hex64('3'),
                fod_provenance: None,
                octet_bundle: Some(passing_octet_bundle()),
            },
            &RecipeReplayObservation {
                drv_id: hex64('1'),
                replayed_tree_id: tree_b,
                recipe_digest: hex64('2'),
                tool_closure_digest: hex64('3'),
            },
        );
        if let (Ok(r_a), Ok(r_b)) = (r_a, r_b) {
            let order1 = partition_review_surface(&[r_a.clone(), r_b.clone()]);
            let order2 = partition_review_surface(&[r_b, r_a]);
            assert_eq!(order1, order2);
            if let Ok(summary) = order1 {
                assert_eq!(
                    summary.verified_mechanical_drvs,
                    vec![hex64('1'), hex64('b')]
                );
            }
        } else {
            assert!(false, "valid hermetic receipts should succeed");
        }
    }
}
