//! Pure `no_std` Cairn `cairn.recipe-verification-receipt.v1` ingestion and
//! readiness evaluation gate for Kiln review workflows.
//!
//! Enforces fail-closed validation of canonical lowercase 64-hex BLAKE3 digests,
//! sandbox replay integrity, Octet check-bundle evidence, and review-surface
//! partitioning (`VerifiedDerived`, `IrreducibleDelta`, `FodPinnedBoundary`).
//!
//! Performs no filesystem, network, clock, or process I/O.

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

use crate::change_review::ChecklistItem;

/// Schema version for `cairn verify-recipe` verification receipts.
pub const RECIPE_VERIFICATION_RECEIPT_SCHEMA_V1: &str = "cairn.recipe-verification-receipt.v1";

/// Domain-separation prefix for deterministic receipt attestation digests.
pub const RECIPE_VERIFICATION_ATTESTATION_DOMAIN_V1: &str =
    "cairn.recipe-verification-receipt.attestation.v1";

/// Domain-separation prefix for deterministic review-surface partition digests.
pub const REVIEW_SURFACE_PARTITION_DOMAIN_V1: &str = "cairn.review-surface-partition.v1";

/// Domain-separation prefix for deterministic Kiln recipe-verification gate digests.
pub const RECIPE_VERIFICATION_GATE_DOMAIN_V1: &str = "kiln.review.recipe-verification-gate.v1";

/// Exact length of a canonical lowercase hexadecimal BLAKE3-256 digest.
pub const CANONICAL_BLAKE3_HEX_LENGTH: usize = 64;

const ASCII_CONTROL_END_EXCLUSIVE: u8 = 32;
const ASCII_DELETE: u8 = 127;

/// Returns `true` iff `value` is a canonical 64-character lowercase hexadecimal BLAKE3 digest.
#[must_use]
pub fn is_canonical_blake3_hex(value: &str) -> bool {
    kiln_types::is_hex64(value)
}

/// Derivation mode declared for a commit in a Cairn change range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecipeDerivationMode {
    HermeticRecipe,
    PijulResidual,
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
    /// Clean sandbox replay matched the committed tree; eligible for manual diff bypass.
    VerifiedDerived,
    /// Hand-edited residual delta; mandatory manual review.
    IrreducibleDelta,
    /// Fixed-output inference boundary; mandatory FOD provenance review.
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

/// BLAKE3-pinned checked-Rust Octet evidence bound to a receipt or change tip.
// r[impl derive.cairn.octet_binding]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OctetCheckBundleBinding {
    pub bundle_digest: String,
    pub passed_checks: Vec<String>,
    pub failed_checks: Vec<String>,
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

/// Fail-closed validation and ingestion errors for recipe verification receipts.
// r[impl derive.cairn.tamper_fail_closed]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "error", rename_all = "snake_case")]
pub enum RecipeVerificationError {
    UnsupportedSchema {
        found: String,
    },
    InvalidDigest {
        field: String,
    },
    SmuggledEditDetected {
        drv_id: String,
        claimed_tree_id: String,
        replayed_tree_id: String,
    },
    OctetChecksFailed {
        bundle_digest: String,
        failed_checks: Vec<String>,
    },
    InvalidOctetCheckName {
        field: String,
    },
    MissingFodProvenance,
    UnexpectedFodProvenance,
    FodExpectedTreeMismatch {
        claimed_tree_id: String,
        expected_tree_id: String,
    },
    PartitionPolicyViolation {
        mode: RecipeDerivationMode,
        partition: ReviewSurfacePartition,
    },
    AttestationDigestMismatch {
        expected: String,
        actual: String,
    },
    DuplicateDerivationId {
        drv_id: String,
    },
    EmptyChangeRange,
    JsonDecodeFailed {
        detail: String,
    },
}

impl core::fmt::Display for RecipeVerificationError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::UnsupportedSchema { found } => {
                write!(
                    formatter,
                    "unsupported recipe verification receipt schema: {found}"
                )
            }
            Self::InvalidDigest { field } => {
                write!(
                    formatter,
                    "field `{field}` is not a canonical 64-hex lowercase BLAKE3 digest"
                )
            }
            Self::SmuggledEditDetected {
                drv_id,
                claimed_tree_id,
                replayed_tree_id,
            } => {
                write!(
                    formatter,
                    "smuggled edit detected for hermetic derivation `{drv_id}`: claimed `{claimed_tree_id}` != replayed `{replayed_tree_id}`"
                )
            }
            Self::OctetChecksFailed {
                bundle_digest,
                failed_checks,
            } => {
                write!(
                    formatter,
                    "octet check bundle `{bundle_digest}` reported {} failed check(s)",
                    failed_checks.len()
                )
            }
            Self::InvalidOctetCheckName { field } => {
                write!(formatter, "invalid octet check name in `{field}`")
            }
            Self::MissingFodProvenance => {
                formatter.write_str("fod_inference receipt is missing required FOD provenance")
            }
            Self::UnexpectedFodProvenance => {
                formatter.write_str("non-FOD receipt must not carry FOD provenance")
            }
            Self::FodExpectedTreeMismatch {
                claimed_tree_id,
                expected_tree_id,
            } => {
                write!(
                    formatter,
                    "FOD expected_tree_id `{expected_tree_id}` does not match claimed_tree_id `{claimed_tree_id}`"
                )
            }
            Self::PartitionPolicyViolation { mode, partition } => {
                write!(
                    formatter,
                    "derivation mode `{}` cannot be partitioned as `{}`",
                    mode.as_str(),
                    partition.as_str()
                )
            }
            Self::AttestationDigestMismatch { expected, actual } => {
                write!(
                    formatter,
                    "receipt attestation_digest mismatch: expected `{expected}`, found `{actual}`"
                )
            }
            Self::DuplicateDerivationId { drv_id } => {
                write!(
                    formatter,
                    "duplicate derivation id `{drv_id}` in change range"
                )
            }
            Self::EmptyChangeRange => {
                formatter.write_str("recipe verification requires at least one receipt")
            }
            Self::JsonDecodeFailed { detail } => {
                write!(
                    formatter,
                    "failed to decode recipe verification receipt JSON: {detail}"
                )
            }
        }
    }
}

/// Gate policy controlling recipe-verification readiness evaluation in Kiln review.
// r[impl derive.cairn.kiln_gate]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecipeVerificationGate {
    /// When `true`, requires passing `octet` BLAKE3 check-bundle evidence on the tip
    /// or on every receipt in the change range.
    pub require_octet_binding: bool,
    /// When `true`, changes whose commits are 100% replay-verified `VerifiedDerived`
    /// bypass manual diff inspection. When `false`, manual review is always required.
    pub allow_mechanical_bypass: bool,
}

impl Default for RecipeVerificationGate {
    fn default() -> Self {
        Self {
            require_octet_binding: false,
            allow_mechanical_bypass: true,
        }
    }
}

impl RecipeVerificationGate {
    /// Strict production gate: requires passing Octet BLAKE3 check-bundle evidence
    /// and permits manual diff bypass only for 100% replay-verified `VerifiedDerived` changes.
    #[must_use]
    pub const fn strict() -> Self {
        Self {
            require_octet_binding: true,
            allow_mechanical_bypass: true,
        }
    }

    /// Decodes a single raw JSON `cairn.recipe-verification-receipt.v1` receipt and
    /// validates it fail-closed before admission.
    pub fn ingest_receipt_json(
        &self,
        raw_json: &str,
    ) -> Result<RecipeVerificationReceiptV1, RecipeVerificationError> {
        let receipt: RecipeVerificationReceiptV1 =
            serde_json::from_str(raw_json).map_err(|err| {
                RecipeVerificationError::JsonDecodeFailed {
                    detail: format!("{err}"),
                }
            })?;
        validate_recipe_verification_receipt(&receipt)?;
        Ok(receipt)
    }

    /// Evaluates change readiness from a sequence of `cairn.recipe-verification-receipt.v1`
    /// receipts bound to `expected_tip_tree_id`.
    #[must_use]
    pub fn evaluate(&self, input: &RecipeVerificationGateInput) -> RecipeVerificationGateVerdict {
        evaluate_recipe_verification_gate(self, input)
    }
}

/// Pure input to [`RecipeVerificationGate::evaluate`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecipeVerificationGateInput {
    pub expected_tip_tree_id: String,
    pub receipts: Vec<RecipeVerificationReceiptV1>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tip_octet_bundle: Option<OctetCheckBundleBinding>,
}

/// Structured fail-closed rejection reason from [`RecipeVerificationGate`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum RecipeGateRejectionReason {
    InvalidExpectedTipTreeId,
    ReceiptInvalid(RecipeVerificationError),
    TipTreeMismatch {
        expected_tip_tree_id: String,
        actual_tip_tree_id: String,
    },
    TipOctetBundleInvalid(RecipeVerificationError),
    MissingOctetBinding,
}

impl core::fmt::Display for RecipeGateRejectionReason {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::InvalidExpectedTipTreeId => {
                formatter.write_str("expected_tip_tree_id is not a canonical 64-hex BLAKE3 digest")
            }
            Self::ReceiptInvalid(err) => write!(formatter, "receipt rejected: {err}"),
            Self::TipTreeMismatch {
                expected_tip_tree_id,
                actual_tip_tree_id,
            } => {
                write!(
                    formatter,
                    "tip receipt tree_id `{actual_tip_tree_id}` does not match expected tip `{expected_tip_tree_id}`"
                )
            }
            Self::TipOctetBundleInvalid(err) => {
                write!(formatter, "tip octet check bundle rejected: {err}")
            }
            Self::MissingOctetBinding => formatter.write_str(
                "strict recipe verification gate requires passing octet check-bundle evidence",
            ),
        }
    }
}

/// Readiness verdict emitted by [`RecipeVerificationGate::evaluate`].
// r[impl derive.cairn.kiln_gate]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum RecipeVerificationGateVerdict {
    /// Every commit in the change range is replay-verified `VerifiedDerived`.
    /// Manual diff inspection is bypassed.
    BypassManualDiffReview {
        tip_tree_id: String,
        surface: ReviewSurfaceSummary,
        gate_digest: String,
    },
    /// Receipts are valid, but irreducible residual or FOD commits require manual review.
    ManualReviewRequired {
        tip_tree_id: String,
        surface: ReviewSurfaceSummary,
        gate_digest: String,
    },
    /// Fail-closed rejection (smuggled edit, tampered attestation, failed octet checks, etc.).
    Rejected { reason: RecipeGateRejectionReason },
}

impl RecipeVerificationGateVerdict {
    #[must_use]
    pub const fn is_bypassed(&self) -> bool {
        match self {
            Self::BypassManualDiffReview { .. } => true,
            Self::ManualReviewRequired { .. } | Self::Rejected { .. } => false,
        }
    }

    #[must_use]
    pub const fn requires_manual_review(&self) -> bool {
        match self {
            Self::ManualReviewRequired { .. } => true,
            Self::BypassManualDiffReview { .. } | Self::Rejected { .. } => false,
        }
    }

    #[must_use]
    pub const fn is_rejected(&self) -> bool {
        match self {
            Self::Rejected { .. } => true,
            Self::BypassManualDiffReview { .. } | Self::ManualReviewRequired { .. } => false,
        }
    }

    /// Lowers the gate verdict into a Kiln review [`ChecklistItem`].
    ///
    /// - `BypassManualDiffReview` is always satisfied (`true`), even without manual approval.
    /// - `ManualReviewRequired` is satisfied only when `manual_review_approved` is `true`.
    /// - `Rejected` is NEVER satisfied (`false`), even if `manual_review_approved` is `true`.
    #[must_use]
    pub fn to_checklist_item(&self, manual_review_approved: bool) -> ChecklistItem {
        match self {
            Self::BypassManualDiffReview {
                surface,
                gate_digest,
                ..
            } => ChecklistItem {
                key: String::from("recipe_verification_gate"),
                satisfied: true,
                detail: format!(
                    "verified_derived bypass ({} mechanical drv(s); gate_digest={gate_digest})",
                    surface.verified_mechanical_drvs.len()
                ),
            },
            Self::ManualReviewRequired {
                surface,
                gate_digest,
                ..
            } => ChecklistItem {
                key: String::from("recipe_verification_gate"),
                satisfied: manual_review_approved,
                detail: format!(
                    "manual review required ({} residual, {} fod_boundary, {} verified_derived; gate_digest={gate_digest})",
                    surface.residual_review_drvs.len(),
                    surface.fod_inference_drvs.len(),
                    surface.verified_mechanical_drvs.len()
                ),
            },
            Self::Rejected { reason } => ChecklistItem {
                key: String::from("recipe_verification_gate"),
                satisfied: false,
                detail: format!("fail-closed rejection: {reason}"),
            },
        }
    }
}

/// Validates a single [`OctetCheckBundleBinding`] fail-closed.
pub fn validate_octet_check_bundle(
    bundle: &OctetCheckBundleBinding,
) -> Result<(), RecipeVerificationError> {
    if !is_canonical_blake3_hex(&bundle.bundle_digest) {
        return Err(RecipeVerificationError::InvalidDigest {
            field: String::from("octet_bundle.bundle_digest"),
        });
    }
    for check in &bundle.passed_checks {
        if !is_valid_check_name(check) {
            return Err(RecipeVerificationError::InvalidOctetCheckName {
                field: String::from("octet_bundle.passed_checks"),
            });
        }
    }
    for check in &bundle.failed_checks {
        if !is_valid_check_name(check) {
            return Err(RecipeVerificationError::InvalidOctetCheckName {
                field: String::from("octet_bundle.failed_checks"),
            });
        }
    }
    if !bundle.failed_checks.is_empty() {
        return Err(RecipeVerificationError::OctetChecksFailed {
            bundle_digest: bundle.bundle_digest.clone(),
            failed_checks: bundle.failed_checks.clone(),
        });
    }
    Ok(())
}

/// Computes the deterministic domain-separated BLAKE3 attestation digest for a receipt.
///
/// Uses the exact same framing as `OnixResearch/cairn` (`cairn-gate-contract` and `cairn-core`).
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

    String::from(hasher.finalize().to_hex().as_str())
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

/// Validates and partitions a change range of receipts into `verified_derived`,
/// `irreducible_delta`, and `fod_pinned_boundary` review surfaces.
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

    let manual_review_required =
        !residual_review_drvs.is_empty() || !fod_inference_drvs.is_empty();
    let surface_digest = compute_surface_digest(
        &verified_mechanical_drvs,
        &residual_review_drvs,
        &fod_inference_drvs,
        receipts,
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

/// Evaluates whether a change's recipe-verification receipts bypass manual diff review,
/// require manual review of irreducible/FOD deltas, or fail closed.
// r[impl derive.cairn.kiln_gate]
// r[impl derive.cairn.octet_binding]
// r[impl derive.cairn.tamper_fail_closed]
#[must_use]
pub fn evaluate_recipe_verification_gate(
    gate: &RecipeVerificationGate,
    input: &RecipeVerificationGateInput,
) -> RecipeVerificationGateVerdict {
    if !is_canonical_blake3_hex(&input.expected_tip_tree_id) {
        return RecipeVerificationGateVerdict::Rejected {
            reason: RecipeGateRejectionReason::InvalidExpectedTipTreeId,
        };
    }

    let surface = match partition_review_surface(&input.receipts) {
        Ok(surface) => surface,
        Err(err) => {
            return RecipeVerificationGateVerdict::Rejected {
                reason: RecipeGateRejectionReason::ReceiptInvalid(err),
            };
        }
    };

    let Some(tip_receipt) = input.receipts.last() else {
        return RecipeVerificationGateVerdict::Rejected {
            reason: RecipeGateRejectionReason::ReceiptInvalid(
                RecipeVerificationError::EmptyChangeRange,
            ),
        };
    };

    if tip_receipt.claimed_tree_id != input.expected_tip_tree_id {
        return RecipeVerificationGateVerdict::Rejected {
            reason: RecipeGateRejectionReason::TipTreeMismatch {
                expected_tip_tree_id: input.expected_tip_tree_id.clone(),
                actual_tip_tree_id: tip_receipt.claimed_tree_id.clone(),
            },
        };
    }

    if let Some(tip_bundle) = &input.tip_octet_bundle
        && let Err(err) = validate_octet_check_bundle(tip_bundle)
    {
        return RecipeVerificationGateVerdict::Rejected {
            reason: RecipeGateRejectionReason::TipOctetBundleInvalid(err),
        };
    }

    if gate.require_octet_binding {
        let all_receipts_have_octet = input
            .receipts
            .iter()
            .all(|receipt| receipt.octet_bundle.is_some());
        if input.tip_octet_bundle.is_none() && !all_receipts_have_octet {
            return RecipeVerificationGateVerdict::Rejected {
                reason: RecipeGateRejectionReason::MissingOctetBinding,
            };
        }
    }

    let gate_digest = compute_gate_digest(gate, input, &surface);
    if !surface.manual_review_required && gate.allow_mechanical_bypass {
        RecipeVerificationGateVerdict::BypassManualDiffReview {
            tip_tree_id: input.expected_tip_tree_id.clone(),
            surface,
            gate_digest,
        }
    } else {
        RecipeVerificationGateVerdict::ManualReviewRequired {
            tip_tree_id: input.expected_tip_tree_id.clone(),
            surface,
            gate_digest,
        }
    }
}

fn validate_digest_field(field: &str, value: &str) -> Result<(), RecipeVerificationError> {
    if is_canonical_blake3_hex(value) {
        Ok(())
    } else {
        Err(RecipeVerificationError::InvalidDigest {
            field: String::from(field),
        })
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
    receipts: &[RecipeVerificationReceiptV1],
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
    String::from(hasher.finalize().to_hex().as_str())
}

fn compute_gate_digest(
    gate: &RecipeVerificationGate,
    input: &RecipeVerificationGateInput,
    surface: &ReviewSurfaceSummary,
) -> String {
    let mut hasher = blake3::Hasher::new();
    update_len_prefixed_str(&mut hasher, RECIPE_VERIFICATION_GATE_DOMAIN_V1);
    update_len_prefixed_str(&mut hasher, &input.expected_tip_tree_id);
    update_len_prefixed_str(&mut hasher, &surface.surface_digest);
    hasher.update(&[
        u8::from(gate.require_octet_binding),
        u8::from(gate.allow_mechanical_bypass),
    ]);
    match &input.tip_octet_bundle {
        None => {
            hasher.update(&[0_u8]);
        }
        Some(bundle) => {
            hasher.update(&[1_u8]);
            update_len_prefixed_str(&mut hasher, &bundle.bundle_digest);
        }
    }
    String::from(hasher.finalize().to_hex().as_str())
}

#[cfg(test)]
mod tests {
    use alloc::string::ToString;
    use alloc::vec;

    use super::*;

    fn hex64(ch: char) -> String {
        core::iter::repeat_n(ch, CANONICAL_BLAKE3_HEX_LENGTH).collect()
    }

    fn tree_hash(content: &[u8]) -> String {
        blake3::hash(content).to_hex().to_string()
    }

    fn passing_octet() -> OctetCheckBundleBinding {
        OctetCheckBundleBinding {
            bundle_digest: hex64('c'),
            passed_checks: vec!["verified_purity".to_string(), "no_panics".to_string()],
            failed_checks: vec![],
        }
    }

    fn make_receipt(
        drv_id: String,
        mode: RecipeDerivationMode,
        claimed_tree_id: String,
        replayed_tree_id: String,
        review_partition: ReviewSurfacePartition,
        fod_provenance: Option<FodProvenanceBinding>,
        octet_bundle: Option<OctetCheckBundleBinding>,
    ) -> RecipeVerificationReceiptV1 {
        let mut receipt = RecipeVerificationReceiptV1 {
            schema_version: RECIPE_VERIFICATION_RECEIPT_SCHEMA_V1.to_string(),
            drv_id,
            mode,
            claimed_tree_id,
            replayed_tree_id,
            recipe_digest: hex64('2'),
            tool_closure_digest: hex64('3'),
            review_partition,
            fod_provenance,
            octet_bundle,
            attestation_digest: String::new(),
        };
        receipt.attestation_digest = compute_recipe_attestation_digest(&receipt);
        receipt
    }

    #[test]
    fn verified_derived_receipts_bypass_manual_diff_review() {
        let tip = tree_hash(b"pub fn allow(admin: bool) -> bool {\n    admin\n}\n");
        let receipt = make_receipt(
            hex64('1'),
            RecipeDerivationMode::HermeticRecipe,
            tip.clone(),
            tip.clone(),
            ReviewSurfacePartition::VerifiedDerived,
            None,
            Some(passing_octet()),
        );

        let gate = RecipeVerificationGate::strict();
        let verdict = gate.evaluate(&RecipeVerificationGateInput {
            expected_tip_tree_id: tip.clone(),
            receipts: vec![receipt],
            tip_octet_bundle: None,
        });

        assert!(verdict.is_bypassed());
        assert!(!verdict.requires_manual_review());
        assert!(!verdict.is_rejected());

        let item = verdict.to_checklist_item(false);
        assert_eq!(item.key, "recipe_verification_gate");
        assert!(item.satisfied);
    }

    #[test]
    fn smuggled_one_byte_backdoor_fails_closed_in_kiln_review_core() {
        // r[verify derive.cairn.tamper_fail_closed]
        // r[verify derive.cairn.kiln_gate]
        let clean_replayed = tree_hash(b"pub fn allow(admin: bool) -> bool {\n    admin\n}\n");
        let backdoored_claimed = tree_hash(b"pub fn allow(admin: bool) -> bool {\n    !admin\n}\n");
        assert_ne!(clean_replayed, backdoored_claimed);

        let forged_receipt = make_receipt(
            hex64('a'),
            RecipeDerivationMode::HermeticRecipe,
            backdoored_claimed.clone(),
            clean_replayed.clone(),
            ReviewSurfacePartition::VerifiedDerived,
            None,
            Some(passing_octet()),
        );

        let gate = RecipeVerificationGate::strict();
        let verdict = gate.evaluate(&RecipeVerificationGateInput {
            expected_tip_tree_id: backdoored_claimed.clone(),
            receipts: vec![forged_receipt],
            tip_octet_bundle: Some(passing_octet()),
        });

        assert_eq!(
            verdict,
            RecipeVerificationGateVerdict::Rejected {
                reason: RecipeGateRejectionReason::ReceiptInvalid(
                    RecipeVerificationError::SmuggledEditDetected {
                        drv_id: hex64('a'),
                        claimed_tree_id: backdoored_claimed,
                        replayed_tree_id: clean_replayed,
                    }
                )
            }
        );
        assert!(verdict.is_rejected());
        assert!(!verdict.is_bypassed());
        // Even if a human clicked approve, a fail-closed rejection stays unsatisfied!
        assert!(!verdict.to_checklist_item(true).satisfied);
    }

    #[test]
    fn irreducible_delta_and_fod_boundary_enforce_manual_review() {
        let t1 = hex64('4');
        let t2 = hex64('5');
        let t3 = hex64('6');

        let verified = make_receipt(
            hex64('1'),
            RecipeDerivationMode::HermeticRecipe,
            t1.clone(),
            t1,
            ReviewSurfacePartition::VerifiedDerived,
            None,
            Some(passing_octet()),
        );
        let residual = make_receipt(
            hex64('7'),
            RecipeDerivationMode::PijulResidual,
            t2.clone(),
            t2,
            ReviewSurfacePartition::IrreducibleDelta,
            None,
            Some(passing_octet()),
        );
        let fod = make_receipt(
            hex64('8'),
            RecipeDerivationMode::FodInference,
            t3.clone(),
            t3.clone(),
            ReviewSurfacePartition::FodPinnedBoundary,
            Some(FodProvenanceBinding {
                expected_tree_id: t3.clone(),
                prompt_digest: hex64('9'),
                model_weights_blake3: hex64('b'),
                seed: 42,
            }),
            Some(passing_octet()),
        );

        let gate = RecipeVerificationGate::strict();
        let verdict = gate.evaluate(&RecipeVerificationGateInput {
            expected_tip_tree_id: t3,
            receipts: vec![verified, residual, fod],
            tip_octet_bundle: None,
        });

        assert!(verdict.requires_manual_review());
        assert!(!verdict.is_bypassed());
        assert!(!verdict.is_rejected());
        assert!(!verdict.to_checklist_item(false).satisfied);
        assert!(verdict.to_checklist_item(true).satisfied);
    }

    #[test]
    fn rejects_failed_octet_bundle_tip_mismatch_and_missing_strict_octet() {
        let tip = hex64('a');
        let receipt_without_octet = make_receipt(
            hex64('1'),
            RecipeDerivationMode::HermeticRecipe,
            tip.clone(),
            tip.clone(),
            ReviewSurfacePartition::VerifiedDerived,
            None,
            None,
        );

        let strict_gate = RecipeVerificationGate::strict();
        let missing_octet = strict_gate.evaluate(&RecipeVerificationGateInput {
            expected_tip_tree_id: tip.clone(),
            receipts: vec![receipt_without_octet.clone()],
            tip_octet_bundle: None,
        });
        assert_eq!(
            missing_octet,
            RecipeVerificationGateVerdict::Rejected {
                reason: RecipeGateRejectionReason::MissingOctetBinding,
            }
        );

        let failed_tip_octet = strict_gate.evaluate(&RecipeVerificationGateInput {
            expected_tip_tree_id: tip.clone(),
            receipts: vec![receipt_without_octet.clone()],
            tip_octet_bundle: Some(OctetCheckBundleBinding {
                bundle_digest: hex64('d'),
                passed_checks: vec!["verified_purity".to_string()],
                failed_checks: vec!["no_unwrap".to_string()],
            }),
        });
        assert_eq!(
            failed_tip_octet,
            RecipeVerificationGateVerdict::Rejected {
                reason: RecipeGateRejectionReason::TipOctetBundleInvalid(
                    RecipeVerificationError::OctetChecksFailed {
                        bundle_digest: hex64('d'),
                        failed_checks: vec!["no_unwrap".to_string()],
                    }
                )
            }
        );

        let stale_tip = strict_gate.evaluate(&RecipeVerificationGateInput {
            expected_tip_tree_id: hex64('f'),
            receipts: vec![receipt_without_octet],
            tip_octet_bundle: Some(passing_octet()),
        });
        assert_eq!(
            stale_tip,
            RecipeVerificationGateVerdict::Rejected {
                reason: RecipeGateRejectionReason::TipTreeMismatch {
                    expected_tip_tree_id: hex64('f'),
                    actual_tip_tree_id: tip,
                }
            }
        );
    }

    #[test]
    fn ingest_receipt_json_accepts_valid_and_rejects_tampered() {
        let gate = RecipeVerificationGate::strict();
        let tip = hex64('a');
        let valid = make_receipt(
            hex64('1'),
            RecipeDerivationMode::HermeticRecipe,
            tip.clone(),
            tip,
            ReviewSurfacePartition::VerifiedDerived,
            None,
            Some(passing_octet()),
        );
        let serialized = serde_json::to_string(&valid);
        assert!(serialized.is_ok());
        if let Ok(raw) = serialized {
            assert_eq!(gate.ingest_receipt_json(&raw), Ok(valid.clone()));
        }

        let mut tampered = valid;
        tampered.attestation_digest = hex64('0');
        let bad_serialized = serde_json::to_string(&tampered);
        assert!(bad_serialized.is_ok());
        if let Ok(raw) = bad_serialized {
            assert!(matches!(
                gate.ingest_receipt_json(&raw),
                Err(RecipeVerificationError::AttestationDigestMismatch { .. })
            ));
        }
    }
}
