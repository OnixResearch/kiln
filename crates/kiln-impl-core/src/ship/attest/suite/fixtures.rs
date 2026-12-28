//! Shared fixtures for proof evidence contract tests.

use alloc::string::ToString;

pub(super) use crate::test_support::content_id as cid;

pub(super) fn check_mut(
    manifest: &mut super::super::ProofEvidenceManifest,
    index: usize,
) -> &mut super::super::ProofCheckResult {
    manifest
        .checks
        .get_mut(index)
        .unwrap_or_else(|| unreachable!("fixture check {index}"))
}

pub(super) fn hex(byte: char) -> alloc::string::String {
    byte.to_string().repeat(64)
}

fn required_checks() -> alloc::vec::Vec<super::super::ProofCheckRequirement> {
    [
        ("official", "official_replay"),
        ("producer", "producer_replay"),
        ("nanoda", "nanoda"),
        ("control-1", "invalid_control"),
        ("control-2", "invalid_control"),
        ("control-3", "invalid_control"),
        ("control-4", "invalid_control"),
        ("control-5", "invalid_control"),
        ("control-6", "invalid_control"),
        ("control-7", "invalid_control"),
        ("control-8", "invalid_control"),
        ("control-9", "invalid_control"),
    ]
    .into_iter()
    .map(|(id, role)| super::super::ProofCheckRequirement {
        id: id.into(),
        role: role.into(),
    })
    .collect()
}

fn make_policy(
    tools: alloc::vec::Vec<super::super::ProofToolIdentity>,
) -> super::super::ProofVerificationPolicy {
    super::super::ProofVerificationPolicy {
        backend: super::super::ProofBackend::Lean,
        qualified: true,
        manifest_artifact: "proof/manifest.json".into(),
        adapter_check_id: "lean-proof".into(),
        module: "Example".into(),
        toolchain: "leanprover/lean4:v4.20.0".into(),
        proof_artifact: "proof/module.olean".into(),
        adapter_invocation_blake3: hex('7'),
        claims: alloc::vec![super::super::ProofClaim {
            id: "claim-1".into(),
            theorem: "Example.sound".into(),
        }],
        specification_blake3: hex('b'),
        semantic_dependencies: alloc::vec!["dep-sha256-a".into()],
        assumption_policy_blake3: hex('c'),
        allowed_assumptions: alloc::vec![
            "propext".into(),
            "Classical.choice".into(),
            "Quot.sound".into(),
        ],
        required_checks: required_checks(),
        approved_inputs: alloc::vec![
            super::super::ProofApprovedInput {
                id: "specification".into(),
                path: "proof/spec.lean".into(),
                blake3: crate::types::Blake3Hex::new(hex('b')).unwrap_or_else(|_| unreachable!()),
            },
            super::super::ProofApprovedInput {
                id: "assumption_policy".into(),
                path: "proof/axioms.json".into(),
                blake3: crate::types::Blake3Hex::new(hex('c')).unwrap_or_else(|_| unreachable!()),
            },
            super::super::ProofApprovedInput {
                id: "dep-sha256-a".into(),
                path: "proof/dep.lean".into(),
                blake3: crate::types::Blake3Hex::new(hex('d')).unwrap_or_else(|_| unreachable!()),
            },
        ],
        producer_source_revision: "producer-rev".into(),
        producer_profile_sha256: hex('a'),
        producer_executable_sha256: hex('a'),
        checker_source_revision: "checker-rev".into(),
        checker_executable_sha256: hex('a'),
        build_configuration_blake3: hex('d'),
        producer_runtime_identity_blake3: hex('e'),
        replay_runtime_identity_blake3: hex('f'),
        limit_identity_blake3: hex('1'),
        tools,
    }
}

fn make_expected() -> super::super::ProofExpectedBinding {
    super::super::ProofExpectedBinding {
        work_id: "work-identity".into(),
        work_version: 7,
        attempt_id: "attempt".into(),
        fence: 9,
        repository: "repo".into(),
        candidate: "commit".into(),
        tree: "tree".into(),
        acceptance_digest: cid('2'),
        profile_digest: cid('3'),
        artifact: super::super::RetainedProofArtifact {
            path: "proof/module.olean".into(),
            blake3: crate::types::Blake3Hex::new(hex('4')).unwrap_or_else(|_| unreachable!()),
            bytes: 32,
        },
    }
}

fn make_manifest(
    policy: &super::super::ProofVerificationPolicy,
    expected: &super::super::ProofExpectedBinding,
    tools: alloc::vec::Vec<super::super::ProofToolIdentity>,
) -> super::super::ProofEvidenceManifest {
    let checks = policy
        .required_checks
        .iter()
        .map(|check| super::super::ProofCheckResult {
            id: check.id.clone(),
            role: check.role.clone(),
            disposition: super::super::ProofDisposition::Passed,
            exit_code: Some(0),
            stdout: "fixture output".into(),
            stderr: alloc::string::String::new(),
            stdout_blake3: blake3::hash(b"fixture output").to_hex().to_string(),
            stderr_blake3: blake3::hash(b"").to_hex().to_string(),
        })
        .collect();
    super::super::ProofEvidenceManifest {
        schema: super::super::PROOF_EVIDENCE_SCHEMA.into(),
        backend: super::super::ProofBackend::Lean,
        module: policy.module.clone(),
        toolchain: policy.toolchain.clone(),
        adapter_invocation_blake3: policy.adapter_invocation_blake3.clone(),
        work_id: expected.work_id.clone(),
        work_version: expected.work_version,
        attempt_id: expected.attempt_id.clone(),
        fence: expected.fence,
        repository: expected.repository.clone(),
        candidate: expected.candidate.clone(),
        tree: expected.tree.clone(),
        acceptance_digest: expected.acceptance_digest.clone(),
        profile_digest: expected.profile_digest.clone(),
        claims: policy.claims.clone(),
        specification_blake3: policy.specification_blake3.clone(),
        semantic_dependencies: policy.semantic_dependencies.clone(),
        assumption_policy_blake3: policy.assumption_policy_blake3.clone(),
        assumptions: alloc::vec!["propext".into()],
        proof_artifact: super::super::ProofArtifact {
            path: expected.artifact.path.clone(),
            blake3: expected.artifact.blake3.clone(),
            bytes: expected.artifact.bytes,
        },
        producer_source_revision: policy.producer_source_revision.clone(),
        producer_profile_sha256: policy.producer_profile_sha256.clone(),
        producer_executable_sha256: policy.producer_executable_sha256.clone(),
        checker_source_revision: policy.checker_source_revision.clone(),
        checker_executable_sha256: policy.checker_executable_sha256.clone(),
        build_configuration_blake3: policy.build_configuration_blake3.clone(),
        producer_runtime_identity_blake3: policy.producer_runtime_identity_blake3.clone(),
        replay_runtime_identity_blake3: policy.replay_runtime_identity_blake3.clone(),
        limit_identity_blake3: policy.limit_identity_blake3.clone(),
        tools,
        checks,
    }
}

pub(super) fn fixture() -> (
    super::super::ProofVerificationPolicy,
    super::super::ProofExpectedBinding,
    super::super::ProofEvidenceManifest,
) {
    let tools = alloc::vec![super::super::ProofToolIdentity {
        name: "lean".into(),
        path: "/nix/store/lean/bin/lean".into(),
        source_revision: "rev-a".into(),
        sha256: hex('a'),
    }];
    let policy = make_policy(tools.clone());
    let expected = make_expected();
    let manifest = make_manifest(&policy, &expected, tools);
    (policy, expected, manifest)
}
