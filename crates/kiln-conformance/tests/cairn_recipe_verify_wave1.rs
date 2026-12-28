//! Wave 1 conformance tests for `derive-world-cairn-recipe-verify`.
//!
//! Proves zero-trust recipe verification fails closed on a 1-byte backdoor
//! smuggled inside a `rustfmt --edition 2024` commit, rejects forged
//! attestations and forbidden review-surface exemptions, and enforces strict
//! Octet BLAKE3 check-bundle binding.

use std::io::Write;
use std::process::{Command, Stdio};

use kiln_ci_core::monorepo::blake3_framed_identity;
use kiln_review_core::recipe_verification::{
    FodProvenanceBinding, OctetCheckBundleBinding, RECIPE_VERIFICATION_RECEIPT_SCHEMA_V1,
    RecipeDerivationMode, RecipeGateRejectionReason, RecipeVerificationError,
    RecipeVerificationGate, RecipeVerificationGateInput, RecipeVerificationGateVerdict,
    RecipeVerificationReceiptV1, ReviewSurfacePartition, compute_recipe_attestation_digest,
    partition_review_surface, validate_recipe_verification_receipt,
};

fn canonical_tree_digest(source_bytes: &[u8]) -> String {
    blake3_framed_identity("mantle.vcs.tree.v1", &[("src/auth.rs", source_bytes)])
        .as_str()
        .to_owned()
}

fn canonical_drv_digest(label: &str) -> String {
    blake3_framed_identity("mantle.vcs.drv.v1", &[("label", label.as_bytes())])
        .as_str()
        .to_owned()
}

fn canonical_tool_digest(label: &str) -> String {
    blake3_framed_identity("mantle.vcs.tool.v1", &[("tool", label.as_bytes())])
        .as_str()
        .to_owned()
}

fn passing_octet_bundle(label: &str) -> OctetCheckBundleBinding {
    OctetCheckBundleBinding {
        bundle_digest: blake3_framed_identity("octet.bundle.v1", &[("label", label.as_bytes())])
            .as_str()
            .to_owned(),
        passed_checks: vec![
            "verified_purity".to_owned(),
            "no_unwrap_used".to_owned(),
            "forbid_unsafe_code".to_owned(),
        ],
        failed_checks: Vec::new(),
    }
}

fn build_signed_receipt(
    drv_id: String,
    mode: RecipeDerivationMode,
    claimed_tree_id: String,
    replayed_tree_id: String,
    review_partition: ReviewSurfacePartition,
    fod_provenance: Option<FodProvenanceBinding>,
    octet_bundle: Option<OctetCheckBundleBinding>,
) -> RecipeVerificationReceiptV1 {
    let mut receipt = RecipeVerificationReceiptV1 {
        schema_version: RECIPE_VERIFICATION_RECEIPT_SCHEMA_V1.to_owned(),
        drv_id,
        mode,
        claimed_tree_id,
        replayed_tree_id,
        recipe_digest: canonical_tool_digest("rustfmt --edition 2024"),
        tool_closure_digest: canonical_tool_digest("rustfmt-closure-edition-2024"),
        review_partition,
        fod_provenance,
        octet_bundle,
        attestation_digest: String::new(),
    };
    receipt.attestation_digest = compute_recipe_attestation_digest(&receipt);
    receipt
}

fn replay_rustfmt_edition_2024(parent_source: &[u8]) -> Result<Vec<u8>, String> {
    let mut child = Command::new("rustfmt")
        .args(["--edition", "2024", "--emit", "stdout"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("failed to spawn rustfmt: {err}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(parent_source)
            .map_err(|err| format!("failed to write rustfmt stdin: {err}"))?;
    }

    let output = child
        .wait_with_output()
        .map_err(|err| format!("failed waiting for rustfmt: {err}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("rustfmt exited non-zero: {stderr}"));
    }
    Ok(output.stdout)
}

// r[verify derive.cairn.tamper_fail_closed]
// r[verify derive.cairn.verify_recipe]
// r[verify derive.cairn.kiln_gate]
#[test]
fn smuggled_one_byte_backdoor_inside_rustfmt_commit_fails_closed() -> Result<(), String> {
    // Parent tree contains unformatted authorization check (`==`).
    let parent_unformatted = b"pub fn allow_admin(role:u8)->bool{role==1}\n";

    // Clean deterministic replay of `rustfmt --edition 2024` on the parent tree.
    let replayed_formatted = replay_rustfmt_edition_2024(parent_unformatted)?;
    let expected_clean = b"pub fn allow_admin(role: u8) -> bool {\n    role == 1\n}\n";
    assert_eq!(replayed_formatted.as_slice(), expected_clean);

    // Adversary commits the formatted output with a 1-byte backdoor (`==` -> `!=`).
    let mut smuggled_backdoor = replayed_formatted.clone();
    let eq_pos = smuggled_backdoor
        .windows(2)
        .position(|pair| pair == b"==")
        .ok_or_else(|| "expected `==` operator in formatted source".to_owned())?;
    let target_byte = smuggled_backdoor
        .get_mut(eq_pos)
        .ok_or_else(|| "expected mutable byte at `==` offset".to_owned())?;
    *target_byte = b'!';

    // Confirm strictly 1 byte differs between honest replay and smuggled commit.
    assert_eq!(replayed_formatted.len(), smuggled_backdoor.len());
    let differing_bytes = replayed_formatted
        .iter()
        .zip(smuggled_backdoor.iter())
        .filter(|(a, b)| a != b)
        .count();
    assert_eq!(differing_bytes, 1);

    let replayed_tree_id = canonical_tree_digest(&replayed_formatted);
    let claimed_tree_id = canonical_tree_digest(&smuggled_backdoor);
    assert_ne!(replayed_tree_id, claimed_tree_id);

    let drv_id = canonical_drv_digest("rustfmt-smuggled-backdoor-1byte");
    let receipt = build_signed_receipt(
        drv_id.clone(),
        RecipeDerivationMode::HermeticRecipe,
        claimed_tree_id.clone(),
        replayed_tree_id.clone(),
        ReviewSurfacePartition::VerifiedDerived,
        None,
        Some(passing_octet_bundle("rustfmt-backdoor")),
    );

    // 1. Direct receipt validation MUST fail closed with `SmuggledEditDetected`.
    assert_eq!(
        validate_recipe_verification_receipt(&receipt),
        Err(RecipeVerificationError::SmuggledEditDetected {
            drv_id: drv_id.clone(),
            claimed_tree_id: claimed_tree_id.clone(),
            replayed_tree_id: replayed_tree_id.clone(),
        })
    );

    // 2. Review surface partitioning MUST refuse to partition a smuggled derivation.
    assert_eq!(
        partition_review_surface(std::slice::from_ref(&receipt)),
        Err(RecipeVerificationError::SmuggledEditDetected {
            drv_id: drv_id.clone(),
            claimed_tree_id: claimed_tree_id.clone(),
            replayed_tree_id: replayed_tree_id.clone(),
        })
    );

    // 3. Strict readiness gate MUST reject fail-closed even with passing Octet evidence.
    let gate = RecipeVerificationGate::strict();
    let verdict = gate.evaluate(&RecipeVerificationGateInput {
        expected_tip_tree_id: claimed_tree_id.clone(),
        receipts: vec![receipt],
        tip_octet_bundle: Some(passing_octet_bundle("tip-octet")),
    });
    assert_eq!(
        verdict,
        RecipeVerificationGateVerdict::Rejected {
            reason: RecipeGateRejectionReason::ReceiptInvalid(
                RecipeVerificationError::SmuggledEditDetected {
                    drv_id,
                    claimed_tree_id,
                    replayed_tree_id,
                }
            )
        }
    );
    assert!(verdict.is_rejected());
    assert!(!verdict.is_bypassed());
    // Even manual approval MUST NOT satisfy a fail-closed tamper rejection.
    assert!(!verdict.to_checklist_item(true).satisfied);

    Ok(())
}

// r[verify derive.cairn.tamper_fail_closed]
// r[verify derive.cairn.review_partition]
// r[verify derive.cairn.octet_binding]
#[test]
fn forged_attestation_and_partition_exemption_attempts_fail_closed() -> Result<(), String> {
    let parent_unformatted = b"pub fn allow_admin(role:u8)->bool{role==1}\n";
    let replayed_formatted = replay_rustfmt_edition_2024(parent_unformatted)?;
    let clean_tree = canonical_tree_digest(&replayed_formatted);

    // Positive control: honest `rustfmt --edition 2024` replay bypasses manual diff review.
    let honest = build_signed_receipt(
        canonical_drv_digest("rustfmt-honest"),
        RecipeDerivationMode::HermeticRecipe,
        clean_tree.clone(),
        clean_tree.clone(),
        ReviewSurfacePartition::VerifiedDerived,
        None,
        Some(passing_octet_bundle("honest-octet")),
    );
    let gate = RecipeVerificationGate::strict();
    let honest_verdict = gate.evaluate(&RecipeVerificationGateInput {
        expected_tip_tree_id: clean_tree.clone(),
        receipts: vec![honest.clone()],
        tip_octet_bundle: None,
    });
    assert!(honest_verdict.is_bypassed());
    assert!(honest_verdict.to_checklist_item(false).satisfied);

    // Negative 1: attacker overwrites `replayed_tree_id` post-attestation without matching digest.
    let mut forged_attestation = honest;
    let fake_tree = canonical_tree_digest(b"pub fn allow_admin(_role: u8) -> bool { true }\n");
    forged_attestation.claimed_tree_id = fake_tree.clone();
    forged_attestation.replayed_tree_id = fake_tree.clone();
    assert!(matches!(
        validate_recipe_verification_receipt(&forged_attestation),
        Err(RecipeVerificationError::AttestationDigestMismatch { .. })
    ));
    let forged_verdict = gate.evaluate(&RecipeVerificationGateInput {
        expected_tip_tree_id: fake_tree,
        receipts: vec![forged_attestation],
        tip_octet_bundle: Some(passing_octet_bundle("tip")),
    });
    assert!(forged_verdict.is_rejected());
    assert!(!forged_verdict.to_checklist_item(true).satisfied);

    // Negative 2: attacker attempts to classify a `PijulResidual` hand edit as `VerifiedDerived`.
    let residual_disguised = build_signed_receipt(
        canonical_drv_digest("residual-disguised-as-derived"),
        RecipeDerivationMode::PijulResidual,
        clean_tree.clone(),
        clean_tree.clone(),
        ReviewSurfacePartition::VerifiedDerived,
        None,
        Some(passing_octet_bundle("residual")),
    );
    assert_eq!(
        validate_recipe_verification_receipt(&residual_disguised),
        Err(RecipeVerificationError::PartitionPolicyViolation {
            mode: RecipeDerivationMode::PijulResidual,
            partition: ReviewSurfacePartition::VerifiedDerived,
        })
    );

    // Negative 3: attacker attempts to classify a `FodInference` commit as `VerifiedDerived`.
    let fod_disguised = build_signed_receipt(
        canonical_drv_digest("fod-disguised-as-derived"),
        RecipeDerivationMode::FodInference,
        clean_tree.clone(),
        clean_tree.clone(),
        ReviewSurfacePartition::VerifiedDerived,
        Some(FodProvenanceBinding {
            expected_tree_id: clean_tree.clone(),
            prompt_digest: canonical_drv_digest("prompt"),
            model_weights_blake3: canonical_drv_digest("weights"),
            seed: 7,
        }),
        Some(passing_octet_bundle("fod")),
    );
    assert_eq!(
        validate_recipe_verification_receipt(&fod_disguised),
        Err(RecipeVerificationError::PartitionPolicyViolation {
            mode: RecipeDerivationMode::FodInference,
            partition: ReviewSurfacePartition::VerifiedDerived,
        })
    );

    // Negative 4: strict gate rejects receipts missing Octet BLAKE3 check bundle.
    let no_octet = build_signed_receipt(
        canonical_drv_digest("missing-octet"),
        RecipeDerivationMode::HermeticRecipe,
        clean_tree.clone(),
        clean_tree.clone(),
        ReviewSurfacePartition::VerifiedDerived,
        None,
        None,
    );
    let missing_octet_verdict = gate.evaluate(&RecipeVerificationGateInput {
        expected_tip_tree_id: clean_tree,
        receipts: vec![no_octet],
        tip_octet_bundle: None,
    });
    assert_eq!(
        missing_octet_verdict,
        RecipeVerificationGateVerdict::Rejected {
            reason: RecipeGateRejectionReason::MissingOctetBinding,
        }
    );

    Ok(())
}

// r[verify derive.cairn.review_partition]
// r[verify derive.cairn.kiln_gate]
#[test]
fn mixed_derivation_chain_partitions_review_surface_without_exempting_residuals_or_fods() {
    let t1 = canonical_tree_digest(b"step1-formatted");
    let t2 = canonical_tree_digest(b"step2-residual-logic");
    let t3 = canonical_tree_digest(b"step3-fod-summary");

    let drv_fmt = canonical_drv_digest("drv-1-rustfmt");
    let drv_res = canonical_drv_digest("drv-2-pijul-residual");
    let drv_fod = canonical_drv_digest("drv-3-fod-inference");

    let receipts = vec![
        build_signed_receipt(
            drv_fmt.clone(),
            RecipeDerivationMode::HermeticRecipe,
            t1.clone(),
            t1,
            ReviewSurfacePartition::VerifiedDerived,
            None,
            Some(passing_octet_bundle("step1")),
        ),
        build_signed_receipt(
            drv_res.clone(),
            RecipeDerivationMode::PijulResidual,
            t2.clone(),
            t2,
            ReviewSurfacePartition::IrreducibleDelta,
            None,
            Some(passing_octet_bundle("step2")),
        ),
        build_signed_receipt(
            drv_fod.clone(),
            RecipeDerivationMode::FodInference,
            t3.clone(),
            t3.clone(),
            ReviewSurfacePartition::FodPinnedBoundary,
            Some(FodProvenanceBinding {
                expected_tree_id: t3.clone(),
                prompt_digest: canonical_drv_digest("prompt-v1"),
                model_weights_blake3: canonical_drv_digest("weights-v1"),
                seed: 1337,
            }),
            Some(passing_octet_bundle("step3")),
        ),
    ];

    let gate = RecipeVerificationGate::strict();
    let verdict = gate.evaluate(&RecipeVerificationGateInput {
        expected_tip_tree_id: t3,
        receipts,
        tip_octet_bundle: None,
    });

    match &verdict {
        RecipeVerificationGateVerdict::ManualReviewRequired { surface, .. } => {
            assert_eq!(surface.verified_mechanical_drvs, vec![drv_fmt]);
            assert_eq!(surface.residual_review_drvs, vec![drv_res]);
            assert_eq!(surface.fod_inference_drvs, vec![drv_fod]);
            assert!(surface.manual_review_required);
        }
        other => {
            assert!(
                matches!(
                    other,
                    RecipeVerificationGateVerdict::ManualReviewRequired { .. }
                ),
                "expected ManualReviewRequired for mixed chain, got {other:?}"
            );
        }
    }
    assert!(!verdict.to_checklist_item(false).satisfied);
    assert!(verdict.to_checklist_item(true).satisfied);
}
