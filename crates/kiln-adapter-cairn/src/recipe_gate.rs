//! Cairn `cairn.recipe-verification-receipt.v1` adapter ingestion and readiness bridge
//! into [`kiln_review_core::recipe_verification::RecipeVerificationGate`].

use kiln_provider_api::{PortFailure, PortResult};
use kiln_review_core::change_review::ChecklistItem;
use kiln_review_core::recipe_verification::{
    OctetCheckBundleBinding, RecipeVerificationError, RecipeVerificationGate,
    RecipeVerificationGateInput, RecipeVerificationGateVerdict, RecipeVerificationReceiptV1,
    validate_recipe_verification_receipt,
};
use serde::{Deserialize, Serialize};

use crate::ship_gate::{CairnShipGateInput, CairnShipVerdict, evaluate_cairn_ship_gate};

/// Combined Cairn ship-gate and recipe-verification readiness outcome.
// r[impl derive.cairn.kiln_gate]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CairnRecipeReadinessReport {
    pub ready: bool,
    pub ship_verdict: CairnShipVerdict,
    pub recipe_verdict: RecipeVerificationGateVerdict,
    pub checklist_item: ChecklistItem,
}

/// Decodes and validates a single `cairn.recipe-verification-receipt.v1` JSON payload
/// fail-closed at the Cairn adapter boundary.
// r[impl derive.cairn.verify_recipe]
// r[impl derive.cairn.tamper_fail_closed]
pub fn admit_recipe_verification_receipt_json(
    raw_json: &str,
) -> PortResult<RecipeVerificationReceiptV1> {
    let receipt: RecipeVerificationReceiptV1 = serde_json::from_str(raw_json).map_err(|err| {
        PortFailure::domain(
            "cairn_recipe_receipt_json",
            "cairn.recipe_verification.receipt",
            format!("failed to parse cairn.recipe-verification-receipt.v1 JSON: {err}"),
        )
    })?;
    validate_recipe_verification_receipt(&receipt).map_err(map_recipe_error)?;
    Ok(receipt)
}

/// Ingests raw JSON `cairn.recipe-verification-receipt.v1` payloads emitted by
/// `cairn verify-recipe` and evaluates them through [`RecipeVerificationGate`].
///
/// Syntax or schema-field errors return `Err(PortFailure)`; syntactically valid
/// receipts carrying smuggled edits, forged attestations, uppercase digests, or
/// failed Octet checks evaluate fail-closed to [`RecipeVerificationGateVerdict::Rejected`].
// r[impl derive.cairn.kiln_gate]
// r[impl derive.cairn.octet_binding]
pub fn evaluate_cairn_recipe_receipts_json(
    gate: &RecipeVerificationGate,
    expected_tip_tree_id: &str,
    raw_receipts_json: &[&str],
    tip_octet_bundle: Option<OctetCheckBundleBinding>,
) -> PortResult<RecipeVerificationGateVerdict> {
    let mut receipts = Vec::with_capacity(raw_receipts_json.len());
    for raw in raw_receipts_json {
        let receipt: RecipeVerificationReceiptV1 = serde_json::from_str(raw).map_err(|err| {
            PortFailure::domain(
                "cairn_recipe_receipt_json",
                "cairn.recipe_verification.receipt",
                format!("failed to parse cairn.recipe-verification-receipt.v1 JSON: {err}"),
            )
        })?;
        receipts.push(receipt);
    }

    let input = RecipeVerificationGateInput {
        expected_tip_tree_id: expected_tip_tree_id.to_string(),
        receipts,
        tip_octet_bundle,
    };
    Ok(gate.evaluate(&input))
}

/// Evaluates combined Cairn ship-gate and recipe-verification readiness.
///
/// `ready` is `true` only when the Cairn ship gate admits the change AND the
/// recipe-verification gate either bypasses manual diff review (`VerifiedDerived`)
/// or has its required manual review explicitly approved (`ManualReviewRequired`).
/// A fail-closed `Rejected` recipe verdict ALWAYS yields `ready == false`.
// r[impl derive.cairn.kiln_gate]
#[must_use]
pub fn evaluate_cairn_recipe_readiness(
    ship_input: &CairnShipGateInput,
    recipe_gate: &RecipeVerificationGate,
    recipe_input: &RecipeVerificationGateInput,
    manual_review_approved: bool,
) -> CairnRecipeReadinessReport {
    let ship_verdict = evaluate_cairn_ship_gate(ship_input);
    let recipe_verdict = recipe_gate.evaluate(recipe_input);
    let checklist_item = recipe_verdict.to_checklist_item(manual_review_approved);
    let ready = ship_verdict.is_admitted() && checklist_item.satisfied;

    CairnRecipeReadinessReport {
        ready,
        ship_verdict,
        recipe_verdict,
        checklist_item,
    }
}

fn map_recipe_error(err: RecipeVerificationError) -> PortFailure {
    let (code, target) = match &err {
        RecipeVerificationError::UnsupportedSchema { .. } => (
            "cairn_recipe_unsupported_schema",
            "cairn.recipe_verification.schema",
        ),
        RecipeVerificationError::InvalidDigest { .. } => (
            "cairn_recipe_invalid_digest",
            "cairn.recipe_verification.digest",
        ),
        RecipeVerificationError::SmuggledEditDetected { .. } => (
            "cairn_recipe_smuggled_edit",
            "cairn.recipe_verification.replay",
        ),
        RecipeVerificationError::OctetChecksFailed { .. } => (
            "cairn_recipe_octet_failed",
            "cairn.recipe_verification.octet",
        ),
        RecipeVerificationError::InvalidOctetCheckName { .. } => (
            "cairn_recipe_invalid_octet_check",
            "cairn.recipe_verification.octet",
        ),
        RecipeVerificationError::MissingFodProvenance
        | RecipeVerificationError::UnexpectedFodProvenance
        | RecipeVerificationError::FodExpectedTreeMismatch { .. } => (
            "cairn_recipe_fod_provenance",
            "cairn.recipe_verification.fod",
        ),
        RecipeVerificationError::PartitionPolicyViolation { .. } => (
            "cairn_recipe_partition_policy",
            "cairn.recipe_verification.partition",
        ),
        RecipeVerificationError::AttestationDigestMismatch { .. } => (
            "cairn_recipe_attestation_mismatch",
            "cairn.recipe_verification.attestation",
        ),
        RecipeVerificationError::DuplicateDerivationId { .. } => (
            "cairn_recipe_duplicate_drv",
            "cairn.recipe_verification.range",
        ),
        RecipeVerificationError::EmptyChangeRange => (
            "cairn_recipe_empty_range",
            "cairn.recipe_verification.range",
        ),
        RecipeVerificationError::JsonDecodeFailed { .. } => (
            "cairn_recipe_receipt_json",
            "cairn.recipe_verification.receipt",
        ),
    };
    PortFailure::domain(code, target, err.to_string())
}

#[cfg(test)]
mod tests {
    use kiln_review_core::recipe_verification::{
        CANONICAL_BLAKE3_HEX_LENGTH, FodProvenanceBinding, RECIPE_VERIFICATION_RECEIPT_SCHEMA_V1,
        RecipeDerivationMode, RecipeGateRejectionReason, ReviewSurfacePartition,
        compute_recipe_attestation_digest,
    };

    use super::*;

    fn hex64(ch: char) -> String {
        std::iter::repeat_n(ch, CANONICAL_BLAKE3_HEX_LENGTH).collect()
    }

    fn valid_ship_input() -> CairnShipGateInput {
        CairnShipGateInput {
            change_id: "derive-world-cairn-recipe-verify".to_string(),
            spec_receipt_blake3: hex64('a'),
            bundle_binary_blake3: hex64('b'),
            chaos_kvm_proof_blake3: hex64('c'),
            candidate_revision: "rev-0123456789abcdef".to_string(),
            verified_revision: "rev-0123456789abcdef".to_string(),
            cairn_gates_passed: true,
        }
    }

    fn passing_octet() -> OctetCheckBundleBinding {
        OctetCheckBundleBinding {
            bundle_digest: hex64('d'),
            passed_checks: vec!["verified_purity".to_string()],
            failed_checks: vec![],
        }
    }

    fn build_receipt(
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
    fn admits_verified_derived_json_and_bypasses_manual_review() {
        let tip = blake3::hash(b"fn fmt_only() {}\n").to_hex().to_string();
        let receipt = build_receipt(
            hex64('1'),
            RecipeDerivationMode::HermeticRecipe,
            tip.clone(),
            tip.clone(),
            ReviewSurfacePartition::VerifiedDerived,
            None,
            Some(passing_octet()),
        );
        let json = serde_json::to_string(&receipt);
        assert!(json.is_ok());

        if let Ok(raw) = json {
            let admitted = admit_recipe_verification_receipt_json(&raw);
            assert_eq!(admitted, Ok(receipt.clone()));

            let verdict = evaluate_cairn_recipe_receipts_json(
                &RecipeVerificationGate::strict(),
                &tip,
                &[raw.as_str()],
                None,
            );
            assert!(matches!(
                verdict,
                Ok(RecipeVerificationGateVerdict::BypassManualDiffReview { .. })
            ));
        }

        let report = evaluate_cairn_recipe_readiness(
            &valid_ship_input(),
            &RecipeVerificationGate::strict(),
            &RecipeVerificationGateInput {
                expected_tip_tree_id: tip,
                receipts: vec![receipt],
                tip_octet_bundle: None,
            },
            false,
        );
        assert!(report.ready);
        assert!(report.recipe_verdict.is_bypassed());
    }

    #[test]
    fn rejects_smuggled_one_byte_backdoor_json_fail_closed() {
        // r[verify derive.cairn.tamper_fail_closed]
        let replayed = blake3::hash(b"pub fn is_admin(x: bool) -> bool { x }\n")
            .to_hex()
            .to_string();
        let smuggled = blake3::hash(b"pub fn is_admin(x: bool) -> bool { !x }\n")
            .to_hex()
            .to_string();

        let forged = build_receipt(
            hex64('9'),
            RecipeDerivationMode::HermeticRecipe,
            smuggled.clone(),
            replayed.clone(),
            ReviewSurfacePartition::VerifiedDerived,
            None,
            Some(passing_octet()),
        );
        let json = serde_json::to_string(&forged);
        assert!(json.is_ok());

        if let Ok(raw) = json {
            let admitted = admit_recipe_verification_receipt_json(&raw);
            assert!(matches!(
                admitted,
                Err(PortFailure::Domain(ref diag)) if diag.code == "cairn_recipe_smuggled_edit"
            ));

            let verdict = evaluate_cairn_recipe_receipts_json(
                &RecipeVerificationGate::strict(),
                &smuggled,
                &[raw.as_str()],
                None,
            );
            assert_eq!(
                verdict,
                Ok(RecipeVerificationGateVerdict::Rejected {
                    reason: RecipeGateRejectionReason::ReceiptInvalid(
                        RecipeVerificationError::SmuggledEditDetected {
                            drv_id: hex64('9'),
                            claimed_tree_id: smuggled.clone(),
                            replayed_tree_id: replayed,
                        }
                    )
                })
            );
        }

        let report = evaluate_cairn_recipe_readiness(
            &valid_ship_input(),
            &RecipeVerificationGate::strict(),
            &RecipeVerificationGateInput {
                expected_tip_tree_id: smuggled,
                receipts: vec![forged],
                tip_octet_bundle: None,
            },
            true,
        );
        assert!(!report.ready);
        assert!(report.recipe_verdict.is_rejected());
    }

    #[test]
    fn residual_and_fod_commits_require_manual_review_before_ready() {
        let tip = hex64('e');
        let fod = build_receipt(
            hex64('5'),
            RecipeDerivationMode::FodInference,
            tip.clone(),
            tip.clone(),
            ReviewSurfacePartition::FodPinnedBoundary,
            Some(FodProvenanceBinding {
                expected_tree_id: tip.clone(),
                prompt_digest: hex64('6'),
                model_weights_blake3: hex64('7'),
                seed: 99,
            }),
            Some(passing_octet()),
        );

        let unapproved = evaluate_cairn_recipe_readiness(
            &valid_ship_input(),
            &RecipeVerificationGate::strict(),
            &RecipeVerificationGateInput {
                expected_tip_tree_id: tip.clone(),
                receipts: vec![fod.clone()],
                tip_octet_bundle: None,
            },
            false,
        );
        assert!(!unapproved.ready);
        assert!(unapproved.recipe_verdict.requires_manual_review());

        let approved = evaluate_cairn_recipe_readiness(
            &valid_ship_input(),
            &RecipeVerificationGate::strict(),
            &RecipeVerificationGateInput {
                expected_tip_tree_id: tip,
                receipts: vec![fod],
                tip_octet_bundle: None,
            },
            true,
        );
        assert!(approved.ready);
        assert!(approved.recipe_verdict.requires_manual_review());
    }
}
