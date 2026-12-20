//! Integration tests for Kiln's proof-carrying Vein / Octet / Kamacite merge-train gate.
//!
//! Verifies end-to-end against [`MergeTrainState`]:
//! 1. A PR introducing high-confidence `strictly-weaker` semantic drift with a concrete
//!    `full_input_witness` is REJECTED by the merge-train gate.
//! 2. A PR touching `EquivCerts.lean` without a chained `kamacite` + `compiler-lab` receipt
//!    is REJECTED fail-closed.
//! 3. A PR touching `EquivCerts.lean` with a valid chained `kamacite.vein-proof-cert-receipt.v1`
//!    receipt (strict 3-axiom `compiler-lab` audit, matching `cert_blake3`, valid `audit_blake3`)
//!    PASSES the gate and admits into [`MergeTrainState`].

use kiln_review_core::merge_train::{
    CompilerLabAuditBinding, DriftConfidence, DriftRelation,
    KAMACITE_VEIN_PROOF_CERT_RECEIPT_SCHEMA_V1, KamaciteVeinProofCertReceiptV1, MergeTrainCommand,
    MergeTrainPolicy, MergeTrainState, OctetSeamDriftReport, ProofCertGateConfig,
    SemanticDriftObservation, VeinGateRejectionReason, VeinMergeTrainGateInput,
};

fn hex64(ch: char) -> String {
    std::iter::repeat_n(ch, 64).collect()
}

fn build_train() -> Result<MergeTrainState, String> {
    let policy = MergeTrainPolicy::default().with_vein_gate(ProofCertGateConfig::default_strict());
    MergeTrainState::new("dev", policy).map_err(|err| err.to_string())
}

#[test]
fn merge_train_rejects_weaker_semantic_drift_pr_with_concrete_witness() -> Result<(), String> {
    let train = build_train()?;
    let witness = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    let input = VeinMergeTrainGateInput {
        pr_number: 101,
        head_sha: hex64('1'),
        changed_files: vec!["crates/kiln-adapter-github/src/landing.rs".to_string()],
        drift_report: Some(OctetSeamDriftReport {
            diff_base: "origin/main".to_string(),
            command_passed: false,
            strictly_weaker_count: 1,
            findings: vec![SemanticDriftObservation {
                function_name: "commit".to_string(),
                file_path: "crates/kiln-adapter-github/src/landing.rs".to_string(),
                relation: DriftRelation::StrictlyWeaker,
                confidence: DriftConfidence::High,
                full_input_witness: Some(witness.to_string()),
                counterexample: Some("b = 65 ('A')".to_string()),
            }],
        }),
        proof_receipts: vec![],
    };

    let verdict = train.evaluate_vein_gate(&input);
    assert!(!verdict.admitted, "weaker-drift PR must be rejected");
    assert!(
        verdict.rejections.iter().any(|reason| matches!(
            reason,
            VeinGateRejectionReason::WeakerSemanticDrift {
                function_name,
                full_input_witness: Some(actual_witness),
                ..
            } if function_name == "commit" && actual_witness == witness
        )),
        "expected WeakerSemanticDrift with concrete witness, got: {:?}",
        verdict.rejections
    );
    Ok(())
}

#[test]
fn merge_train_rejects_equiv_certs_without_receipt_and_admits_with_valid_chained_receipt()
-> Result<(), String> {
    let mut train = build_train()?;
    let cert_path = "lean/EquivCerts.lean";
    let cert_blake3 = hex64('a');
    let audit_blake3 = hex64('b');

    let clean_drift = OctetSeamDriftReport {
        diff_base: "origin/main".to_string(),
        command_passed: true,
        strictly_weaker_count: 0,
        findings: vec![],
    };

    // 1. Without a Kamacite receipt, touching EquivCerts.lean MUST fail closed.
    let uncertified = VeinMergeTrainGateInput {
        pr_number: 102,
        head_sha: hex64('2'),
        changed_files: vec![cert_path.to_string()],
        drift_report: Some(clean_drift.clone()),
        proof_receipts: vec![],
    };
    let rejected = train.evaluate_vein_gate(&uncertified);
    assert!(
        !rejected.admitted,
        "PR touching EquivCerts.lean without receipt must be rejected"
    );
    assert!(
        rejected.rejections.iter().any(|reason| matches!(
            reason,
            VeinGateRejectionReason::MissingProofCertReceipt { cert_path: p } if p == cert_path
        )),
        "expected MissingProofCertReceipt, got: {:?}",
        rejected.rejections
    );

    // 2. With a valid chained Kamacite + strict 3-axiom compiler-lab receipt, PR PASSES
    //    and can be enqueued on the merge train.
    let certified = VeinMergeTrainGateInput {
        pr_number: 102,
        head_sha: hex64('2'),
        changed_files: vec![cert_path.to_string()],
        drift_report: Some(clean_drift),
        proof_receipts: vec![KamaciteVeinProofCertReceiptV1 {
            schema: KAMACITE_VEIN_PROOF_CERT_RECEIPT_SCHEMA_V1.to_string(),
            passed: true,
            cert_path: cert_path.to_string(),
            cert_envelope_blake3: cert_blake3.clone(),
            compiler_lab_audit: Some(CompilerLabAuditBinding {
                passed: true,
                axiom_audit_passed: true,
                cert_blake3,
                audit_blake3,
                theorem_count: 1,
                unapproved_axioms: vec![],
            }),
        }],
    };
    let admitted = train.evaluate_vein_gate(&certified);
    assert!(
        admitted.admitted,
        "proof-carrying PR must pass gate, got rejections: {:?}",
        admitted.rejections
    );
    assert_eq!(admitted.verified_cert_paths, vec![cert_path.to_string()]);

    let enqueue = train.apply(MergeTrainCommand::Enqueue {
        pr_number: 102,
        repository: "onixresearch/kiln".to_string(),
        target_branch: "dev".to_string(),
        head_sha: hex64('2'),
        change_id: None,
        author: "kiln-w41-gate".to_string(),
        reviewed: true,
        last_green_ms: Some(1_000),
        enqueued_at_ms: 2_000,
    });
    assert!(
        enqueue.is_ok(),
        "certified PR should enqueue cleanly: {enqueue:?}"
    );
    Ok(())
}
