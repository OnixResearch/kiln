//! Contract validation tests for Lean, MM0 and Egglog proof backends.

use alloc::string::ToString;

#[test]
fn accepts_only_exact_frozen_lean_evidence_contract() {
    let (policy, expected, manifest) = super::fixtures::fixture();
    assert!(super::super::validate_manifest(&policy, &expected, &manifest).is_ok());
}

#[test]
fn only_assumptions_declared_by_frozen_policy_are_accepted() {
    let (policy, expected, mut manifest) = super::fixtures::fixture();
    manifest.assumptions = policy.allowed_assumptions.clone();
    assert!(super::super::validate_manifest(&policy, &expected, &manifest).is_ok());
    manifest.assumptions.push("unapproved_axiom".into());
    assert!(super::super::validate_manifest(&policy, &expected, &manifest).is_err());
}

#[test]
fn rejects_subject_profile_policy_claim_tool_and_control_substitution() {
    let (policy, expected, mut manifest) = super::fixtures::fixture();
    manifest.fence += 1;
    assert!(super::super::validate_manifest(&policy, &expected, &manifest).is_err());
    let (policy, expected, mut manifest) = super::fixtures::fixture();
    manifest.profile_digest = super::fixtures::cid('8');
    assert!(super::super::validate_manifest(&policy, &expected, &manifest).is_err());
    let (policy, expected, mut manifest) = super::fixtures::fixture();
    manifest.claims.clear();
    assert!(super::super::validate_manifest(&policy, &expected, &manifest).is_err());
    let (policy, expected, mut manifest) = super::fixtures::fixture();
    manifest
        .tools
        .first_mut()
        .unwrap_or_else(|| unreachable!("fixture tool"))
        .sha256 = super::fixtures::hex('9');
    assert!(super::super::validate_manifest(&policy, &expected, &manifest).is_err());
    let (policy, expected, mut manifest) = super::fixtures::fixture();
    manifest.checks.pop();
    assert!(super::super::validate_manifest(&policy, &expected, &manifest).is_err());
    let (policy, expected, mut manifest) = super::fixtures::fixture();
    super::fixtures::check_mut(&mut manifest, 3).exit_code = Some(0);
    super::fixtures::check_mut(&mut manifest, 3).disposition =
        super::super::ProofDisposition::Failed;
    assert!(super::super::validate_manifest(&policy, &expected, &manifest).is_err());
    for mutate in [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11] {
        let (policy, expected, mut manifest) = super::fixtures::fixture();
        match mutate {
            0 => manifest.work_version += 1,
            1 => manifest.attempt_id = "stale-attempt".into(),
            2 => manifest.repository = "other-repo".into(),
            3 => manifest.candidate = "other-candidate".into(),
            4 => manifest.tree = "other-tree".into(),
            5 => {
                manifest.proof_artifact.blake3 =
                    crate::types::Blake3Hex::new(super::fixtures::hex('8'))
                        .unwrap_or_else(|_| unreachable!())
            }
            6 => {
                super::fixtures::check_mut(&mut manifest, 0).disposition =
                    super::super::ProofDisposition::TimedOut;
                super::fixtures::check_mut(&mut manifest, 0).exit_code = Some(0);
            }
            7 => {
                super::fixtures::check_mut(&mut manifest, 1).disposition =
                    super::super::ProofDisposition::Cancelled;
                super::fixtures::check_mut(&mut manifest, 1).exit_code = Some(0);
            }
            8 => manifest.module = "WrongModule".into(),
            9 => manifest.toolchain = "leanprover/lean4:stale".into(),
            10 => manifest.work_id = "other-work".into(),
            _ => manifest.acceptance_digest = super::fixtures::cid('8'),
        }
        assert!(super::super::validate_manifest(&policy, &expected, &manifest).is_err());
    }
}

#[test]
fn mm0_is_unsupported_even_with_a_well_formed_manifest() {
    let (mut policy, expected, mut manifest) = super::fixtures::fixture();
    policy.backend = super::super::ProofBackend::Mm0;
    manifest.backend = super::super::ProofBackend::Mm0;
    assert!(super::super::validate_manifest(&policy, &expected, &manifest).is_err());
}

#[test]
fn egglog_backend_validates_required_roles_and_rejects_missing_roles() {
    let (mut policy, expected, mut manifest) = super::fixtures::fixture();
    policy.backend = super::super::ProofBackend::Egglog;
    manifest.backend = super::super::ProofBackend::Egglog;
    policy.allowed_assumptions = alloc::vec![];
    manifest.assumptions = alloc::vec![];
    // Missing egglog_saturation role fails closed.
    assert!(super::super::validate_manifest(&policy, &expected, &manifest).is_err());

    let sat_req = super::super::ProofCheckRequirement {
        id: "egglog-sat".into(),
        role: "egglog_saturation".into(),
    };
    let inv_req = super::super::ProofCheckRequirement {
        id: "egglog-inv".into(),
        role: "invalid_control".into(),
    };
    policy.required_checks = alloc::vec![sat_req, inv_req];
    manifest.checks = alloc::vec![
        super::super::ProofCheckResult {
            id: "egglog-sat".into(),
            role: "egglog_saturation".into(),
            stdout: "saturated".into(),
            stderr: alloc::string::String::new(),
            disposition: super::super::ProofDisposition::Passed,
            exit_code: Some(0),
            stdout_blake3: blake3::hash(b"saturated").to_hex().to_string(),
            stderr_blake3: blake3::hash(b"").to_hex().to_string(),
        },
        super::super::ProofCheckResult {
            id: "egglog-inv".into(),
            role: "invalid_control".into(),
            stdout: "rejected".into(),
            stderr: alloc::string::String::new(),
            disposition: super::super::ProofDisposition::Passed,
            exit_code: Some(0),
            stdout_blake3: blake3::hash(b"rejected").to_hex().to_string(),
            stderr_blake3: blake3::hash(b"").to_hex().to_string(),
        },
    ];
    assert!(super::super::validate_manifest(&policy, &expected, &manifest).is_ok());
}

#[test]
fn valid_blake3_and_valid_sha256_enforce_canonical_lowercase_hex() {
    let lower = "a".repeat(64);
    let full_lower = "0123456789abcdef".repeat(4);
    let upper = "A".repeat(64);
    let mixed = alloc::format!("{}A", "a".repeat(63));
    let short = "a".repeat(63);
    let long = "a".repeat(65);

    for check in [super::super::valid_blake3, super::super::valid_sha256] {
        assert!(check(&lower));
        assert!(check(&full_lower));
        assert!(!check(&upper));
        assert!(!check(&mixed));
        assert!(!check(&short));
        assert!(!check(&long));
    }

    let (mut policy, expected, mut manifest) = super::fixtures::fixture();
    policy.specification_blake3 = upper.clone();
    manifest.specification_blake3 = upper.clone();
    let blake3_err = super::super::validate_manifest(&policy, &expected, &manifest)
        .err()
        .unwrap_or_else(|| unreachable!("uppercase BLAKE3 digest must fail"));
    assert_eq!(blake3_err.code.as_str(), "proof_profile_malformed");

    let (mut policy, expected, mut manifest) = super::fixtures::fixture();
    policy.producer_profile_sha256 = upper.clone();
    manifest.producer_profile_sha256 = upper;
    let sha256_err = super::super::validate_manifest(&policy, &expected, &manifest)
        .err()
        .unwrap_or_else(|| unreachable!("uppercase SHA-256 digest must fail"));
    assert_eq!(sha256_err.code.as_str(), "proof_profile_malformed");
}
