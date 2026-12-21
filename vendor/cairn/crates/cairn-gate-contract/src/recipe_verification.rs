//! Wire contract and pure validation for `cairn.recipe-verification-receipt.v1`.
//!
//! Defines canonical lowercase 64-hex BLAKE3 recipe verification receipts,
//! review-surface partitioning classes, and Octet check-bundle bindings.
//! Performs no filesystem, process, network, or clock access.

use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec::Vec;

/// Schema version for `cairn verify-recipe` verification receipts.
pub const RECIPE_VERIFICATION_RECEIPT_SCHEMA_V1: &str = "cairn.recipe-verification-receipt.v1";

/// Domain-separation prefix for deterministic receipt attestation digests.
pub const RECIPE_VERIFICATION_ATTESTATION_DOMAIN_V1: &str =
    "cairn.recipe-verification-receipt.attestation.v1";

/// Domain-separation prefix for deterministic review-surface partition digests.
pub const REVIEW_SURFACE_PARTITION_DOMAIN_V1: &str = "cairn.review-surface-partition.v1";

/// Exact length of a canonical lowercase hexadecimal BLAKE3-256 digest.
pub const CANONICAL_BLAKE3_HEX_LENGTH: usize = 64;

const ASCII_CONTROL_END_EXCLUSIVE: u8 = 32;
const ASCII_DELETE: u8 = 127;

/// Returns `true` iff `value` is a canonical 64-character lowercase hexadecimal BLAKE3 digest.
#[must_use]
pub fn is_canonical_blake3_hex(value: &str) -> bool {
    value.len() == CANONICAL_BLAKE3_HEX_LENGTH
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Derivation mode declared for a commit in a Cairn change range.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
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
    #[cfg_attr(
        dylint_lib = "octet",
        allow(
            fragile_exhaustive_enum_match,
            reason = "Cairn gate-contract owner: every closed-schema derivation mode requires an explicit wire spelling."
        )
    )]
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
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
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
    #[cfg_attr(
        dylint_lib = "octet",
        allow(
            fragile_exhaustive_enum_match,
            reason = "Cairn gate-contract owner: every closed-schema review partition requires an explicit wire spelling."
        )
    )]
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::VerifiedDerived => "verified_derived",
            Self::IrreducibleDelta => "irreducible_delta",
            Self::FodPinnedBoundary => "fod_pinned_boundary",
        }
    }

    /// Returns `true` when this partition requires human or audit inspection.
    #[cfg_attr(
        dylint_lib = "octet",
        allow(
            fragile_exhaustive_enum_match,
            reason = "Cairn gate-contract owner: manual review requirement is exhaustive over closed review partitions."
        )
    )]
    #[must_use]
    pub const fn requires_manual_review(self) -> bool {
        match self {
            Self::VerifiedDerived => false,
            Self::IrreducibleDelta | Self::FodPinnedBoundary => true,
        }
    }
}

/// Pinned fixed-output derivation (FOD) provenance required for `FodInference` commits.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FodProvenanceBinding {
    pub expected_tree_id: String,
    pub prompt_digest: String,
    pub model_weights_blake3: String,
    pub seed: u64,
}

/// BLAKE3-pinned checked-Rust Octet evidence bound to a verified derivation or change tip.
// r[impl derive.cairn.octet_binding]
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OctetCheckBundleBinding {
    pub bundle_digest: String,
    pub passed_checks: Vec<String>,
    pub failed_checks: Vec<String>,
}

/// Canonical `cairn.recipe-verification-receipt.v1` wire receipt.
// r[impl derive.cairn.verify_recipe]
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewSurfaceSummary {
    pub verified_mechanical_drvs: Vec<String>,
    pub residual_review_drvs: Vec<String>,
    pub fod_inference_drvs: Vec<String>,
    pub manual_review_required: bool,
    pub surface_digest: String,
}

/// Fail-closed validation and replay errors for recipe verification receipts.
// r[impl derive.cairn.tamper_fail_closed]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecipeVerificationError {
    UnsupportedSchema {
        found: String,
    },
    InvalidDigest {
        field: &'static str,
    },
    ReplayBindingMismatch {
        field: &'static str,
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
    MissingOctetBundle,
    EmptyPassedOctetChecks {
        bundle_digest: String,
    },
    InvalidOctetCheckName {
        field: &'static str,
    },
    MissingFodProvenance,
    UnexpectedFodProvenance,
    FodExpectedTreeMismatch {
        claimed_tree_id: String,
        expected_tree_id: String,
    },
    FodReplayTreeMismatch {
        drv_id: String,
        claimed_tree_id: String,
        replayed_tree_id: String,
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
}

impl core::fmt::Display for RecipeVerificationError {
    #[cfg_attr(
        dylint_lib = "octet",
        allow(
            missing_const_fn,
            reason = "Cairn gate-contract owner: core::fmt::Display requires a non-const trait method."
        )
    )]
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
            Self::ReplayBindingMismatch { field } => {
                write!(
                    formatter,
                    "sandbox replay observation `{field}` does not match the claimed derivation"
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
            Self::MissingOctetBundle => {
                formatter.write_str("verified_derived receipt is missing required octet_bundle")
            }
            Self::EmptyPassedOctetChecks { bundle_digest } => {
                write!(
                    formatter,
                    "octet check bundle `{bundle_digest}` must report at least one passed check"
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
            Self::FodReplayTreeMismatch {
                drv_id,
                claimed_tree_id,
                replayed_tree_id,
            } => {
                write!(
                    formatter,
                    "FOD replay mismatch for derivation `{drv_id}`: claimed `{claimed_tree_id}` != replayed `{replayed_tree_id}`"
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
        }
    }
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

    fn valid_hermetic_receipt() -> RecipeVerificationReceiptV1 {
        let mut receipt = RecipeVerificationReceiptV1 {
            schema_version: RECIPE_VERIFICATION_RECEIPT_SCHEMA_V1.to_string(),
            drv_id: hex64('1'),
            mode: RecipeDerivationMode::HermeticRecipe,
            claimed_tree_id: hex64('a'),
            replayed_tree_id: hex64('a'),
            recipe_digest: hex64('2'),
            tool_closure_digest: hex64('3'),
            review_partition: ReviewSurfacePartition::VerifiedDerived,
            fod_provenance: None,
            octet_bundle: Some(OctetCheckBundleBinding {
                bundle_digest: hex64('4'),
                passed_checks: vec!["verified_purity".to_string(), "no_panics".to_string()],
                failed_checks: vec![],
            }),
            attestation_digest: hex64('0'),
        };
        receipt.attestation_digest = compute_recipe_attestation_digest(&receipt);
        receipt
    }

    #[test]
    fn valid_hermetic_receipt_round_trips_and_validates() {
        let receipt = valid_hermetic_receipt();
        assert_eq!(validate_recipe_verification_receipt(&receipt), Ok(()));

        let serialized = serde_json::to_string(&receipt);
        assert!(serialized.is_ok());
        if let Ok(json) = serialized {
            let decoded: Result<RecipeVerificationReceiptV1, _> = serde_json::from_str(&json);
            assert_eq!(decoded.ok(), Some(receipt));
        }
    }

    #[test]
    fn rejects_smuggled_edit_on_hermetic_receipt() {
        let mut receipt = valid_hermetic_receipt();
        receipt.replayed_tree_id = hex64('b');
        receipt.attestation_digest = compute_recipe_attestation_digest(&receipt);

        assert_eq!(
            validate_recipe_verification_receipt(&receipt),
            Err(RecipeVerificationError::SmuggledEditDetected {
                drv_id: hex64('1'),
                claimed_tree_id: hex64('a'),
                replayed_tree_id: hex64('b'),
            })
        );
    }

    #[test]
    fn rejects_uppercase_or_non_canonical_blake3_digests() {
        let mut receipt = valid_hermetic_receipt();
        receipt.recipe_digest = hex64('A');
        assert_eq!(
            validate_recipe_verification_receipt(&receipt),
            Err(RecipeVerificationError::InvalidDigest {
                field: "recipe_digest",
            })
        );

        let mut prefixed = valid_hermetic_receipt();
        prefixed.claimed_tree_id = alloc::format!("b3:{}", hex64('a'));
        assert_eq!(
            validate_recipe_verification_receipt(&prefixed),
            Err(RecipeVerificationError::InvalidDigest {
                field: "claimed_tree_id",
            })
        );
    }

    #[test]
    fn rejects_failed_octet_checks_fail_closed() {
        let mut receipt = valid_hermetic_receipt();
        receipt.octet_bundle = Some(OctetCheckBundleBinding {
            bundle_digest: hex64('5'),
            passed_checks: vec!["verified_purity".to_string()],
            failed_checks: vec!["no_unwrap".to_string()],
        });
        receipt.attestation_digest = compute_recipe_attestation_digest(&receipt);

        assert_eq!(
            validate_recipe_verification_receipt(&receipt),
            Err(RecipeVerificationError::OctetChecksFailed {
                bundle_digest: hex64('5'),
                failed_checks: vec!["no_unwrap".to_string()],
            })
        );
    }

    #[test]
    fn rejects_residual_or_fod_claiming_verified_derived() {
        let mut residual = valid_hermetic_receipt();
        residual.mode = RecipeDerivationMode::PijulResidual;
        residual.review_partition = ReviewSurfacePartition::VerifiedDerived;
        residual.attestation_digest = compute_recipe_attestation_digest(&residual);

        assert_eq!(
            validate_recipe_verification_receipt(&residual),
            Err(RecipeVerificationError::PartitionPolicyViolation {
                mode: RecipeDerivationMode::PijulResidual,
                partition: ReviewSurfacePartition::VerifiedDerived,
            })
        );

        let mut fod = valid_hermetic_receipt();
        fod.mode = RecipeDerivationMode::FodInference;
        fod.review_partition = ReviewSurfacePartition::VerifiedDerived;
        fod.fod_provenance = Some(FodProvenanceBinding {
            expected_tree_id: hex64('a'),
            prompt_digest: hex64('6'),
            model_weights_blake3: hex64('7'),
            seed: 42,
        });
        fod.attestation_digest = compute_recipe_attestation_digest(&fod);

        assert_eq!(
            validate_recipe_verification_receipt(&fod),
            Err(RecipeVerificationError::PartitionPolicyViolation {
                mode: RecipeDerivationMode::FodInference,
                partition: ReviewSurfacePartition::VerifiedDerived,
            })
        );
    }

    #[test]
    fn rejects_tampered_attestation_digest() {
        let mut receipt = valid_hermetic_receipt();
        let expected = receipt.attestation_digest.clone();
        receipt.attestation_digest = hex64('f');

        assert_eq!(
            validate_recipe_verification_receipt(&receipt),
            Err(RecipeVerificationError::AttestationDigestMismatch {
                expected,
                actual: hex64('f'),
            })
        );
    }

    #[test]
    fn partitions_mixed_change_range_deterministically() {
        let hermetic = valid_hermetic_receipt();

        let mut residual = RecipeVerificationReceiptV1 {
            schema_version: RECIPE_VERIFICATION_RECEIPT_SCHEMA_V1.to_string(),
            drv_id: hex64('8'),
            mode: RecipeDerivationMode::PijulResidual,
            claimed_tree_id: hex64('c'),
            replayed_tree_id: hex64('c'),
            recipe_digest: hex64('2'),
            tool_closure_digest: hex64('3'),
            review_partition: ReviewSurfacePartition::IrreducibleDelta,
            fod_provenance: None,
            octet_bundle: None,
            attestation_digest: hex64('0'),
        };
        residual.attestation_digest = compute_recipe_attestation_digest(&residual);

        let mut fod = RecipeVerificationReceiptV1 {
            schema_version: RECIPE_VERIFICATION_RECEIPT_SCHEMA_V1.to_string(),
            drv_id: hex64('9'),
            mode: RecipeDerivationMode::FodInference,
            claimed_tree_id: hex64('d'),
            replayed_tree_id: hex64('d'),
            recipe_digest: hex64('2'),
            tool_closure_digest: hex64('3'),
            review_partition: ReviewSurfacePartition::FodPinnedBoundary,
            fod_provenance: Some(FodProvenanceBinding {
                expected_tree_id: hex64('d'),
                prompt_digest: hex64('e'),
                model_weights_blake3: hex64('f'),
                seed: 7,
            }),
            octet_bundle: None,
            attestation_digest: hex64('0'),
        };
        fod.attestation_digest = compute_recipe_attestation_digest(&fod);

        let summary = partition_review_surface(&[hermetic, residual, fod]);
        assert!(summary.is_ok());
        if let Ok(summary) = summary {
            assert_eq!(summary.verified_mechanical_drvs, vec![hex64('1')]);
            assert_eq!(summary.residual_review_drvs, vec![hex64('8')]);
            assert_eq!(summary.fod_inference_drvs, vec![hex64('9')]);
            assert!(summary.manual_review_required);
            assert!(is_canonical_blake3_hex(&summary.surface_digest));
        }
    }

    #[test]
    fn rejects_verified_derived_without_octet_bundle_or_with_empty_passed_checks() {
        let mut missing_bundle = valid_hermetic_receipt();
        missing_bundle.octet_bundle = None;
        missing_bundle.attestation_digest = compute_recipe_attestation_digest(&missing_bundle);
        assert_eq!(
            validate_recipe_verification_receipt(&missing_bundle),
            Err(RecipeVerificationError::MissingOctetBundle)
        );
        assert_eq!(
            partition_review_surface(&[missing_bundle]),
            Err(RecipeVerificationError::MissingOctetBundle)
        );

        let mut empty_passed = valid_hermetic_receipt();
        empty_passed.octet_bundle = Some(OctetCheckBundleBinding {
            bundle_digest: hex64('4'),
            passed_checks: vec![],
            failed_checks: vec![],
        });
        empty_passed.attestation_digest = compute_recipe_attestation_digest(&empty_passed);
        assert_eq!(
            validate_recipe_verification_receipt(&empty_passed),
            Err(RecipeVerificationError::EmptyPassedOctetChecks {
                bundle_digest: hex64('4'),
            })
        );
    }

    #[test]
    fn rejects_fod_inference_when_replayed_tree_differs_from_claimed_tree() {
        let mut fod = RecipeVerificationReceiptV1 {
            schema_version: RECIPE_VERIFICATION_RECEIPT_SCHEMA_V1.to_string(),
            drv_id: hex64('9'),
            mode: RecipeDerivationMode::FodInference,
            claimed_tree_id: hex64('d'),
            replayed_tree_id: hex64('e'),
            recipe_digest: hex64('2'),
            tool_closure_digest: hex64('3'),
            review_partition: ReviewSurfacePartition::FodPinnedBoundary,
            fod_provenance: Some(FodProvenanceBinding {
                expected_tree_id: hex64('d'),
                prompt_digest: hex64('5'),
                model_weights_blake3: hex64('6'),
                seed: 7,
            }),
            octet_bundle: None,
            attestation_digest: hex64('0'),
        };
        fod.attestation_digest = compute_recipe_attestation_digest(&fod);
        assert_eq!(
            validate_recipe_verification_receipt(&fod),
            Err(RecipeVerificationError::FodReplayTreeMismatch {
                drv_id: hex64('9'),
                claimed_tree_id: hex64('d'),
                replayed_tree_id: hex64('e'),
            })
        );
    }

    #[test]
    fn surface_digest_is_order_independent_across_receipt_permutations() {
        let mut r1 = valid_hermetic_receipt();
        r1.drv_id = hex64('a');
        r1.attestation_digest = compute_recipe_attestation_digest(&r1);

        let mut r2 = valid_hermetic_receipt();
        r2.drv_id = hex64('1');
        r2.attestation_digest = compute_recipe_attestation_digest(&r2);

        let forward = partition_review_surface(&[r1.clone(), r2.clone()]);
        let reversed = partition_review_surface(&[r2, r1]);
        assert_eq!(forward, reversed);
        if let Ok(summary) = forward {
            assert_eq!(
                summary.verified_mechanical_drvs,
                vec![hex64('1'), hex64('a')]
            );
        }
    }
}
