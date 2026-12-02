//! Proof manifest contract validation against frozen policy and retained facts.

use alloc::string::ToString;

/// Validate the complete proof claim against frozen policy and the actual
/// retained adapter artifact. This is contract validation, not a proof checker.
pub fn validate_manifest(
    policy: &super::model::ProofVerificationPolicy,
    expected: &super::model::ProofExpectedBinding,
    manifest: &super::model::ProofEvidenceManifest,
) -> crate::types::CoreResult<()> {
    super::guard::validate_profile(policy)?;
    validate_subject_binding(policy, expected, manifest)?;
    validate_claims_and_policy(policy, manifest)?;
    validate_tools(policy, manifest)?;
    validate_required_roles(policy, manifest)?;
    validate_check_results(policy, manifest)
}

fn validate_subject_binding(
    policy: &super::model::ProofVerificationPolicy,
    expected: &super::model::ProofExpectedBinding,
    manifest: &super::model::ProofEvidenceManifest,
) -> crate::types::CoreResult<()> {
    if manifest.schema != super::model::PROOF_EVIDENCE_SCHEMA
        || manifest.backend != policy.backend
        || manifest.module != policy.module
        || manifest.toolchain != policy.toolchain
        || manifest.adapter_invocation_blake3 != policy.adapter_invocation_blake3
        || manifest.work_id != expected.work_id
        || manifest.work_version != expected.work_version
        || manifest.attempt_id != expected.attempt_id
        || manifest.fence != expected.fence
        || manifest.repository != expected.repository
        || manifest.candidate != expected.candidate
        || manifest.tree != expected.tree
        || manifest.acceptance_digest != expected.acceptance_digest
        || manifest.profile_digest != expected.profile_digest
        || manifest.proof_artifact.path != expected.artifact.path
        || manifest.proof_artifact.blake3 != expected.artifact.blake3
        || manifest.proof_artifact.bytes != expected.artifact.bytes
        || manifest.proof_artifact.bytes > super::model::MAX_PROOF_ARTIFACT_BYTES
    {
        return Err(super::guard::refusal(
            "proof_binding_mismatch",
            "manifest.subject",
            "manifest does not match exact admitted subject and retained artifact",
        ));
    }
    Ok(())
}

fn validate_claims_and_policy(
    policy: &super::model::ProofVerificationPolicy,
    manifest: &super::model::ProofEvidenceManifest,
) -> crate::types::CoreResult<()> {
    if manifest
        .claims
        .iter()
        .any(|claim| claim.id.is_empty() || claim.theorem.is_empty())
        || manifest
            .assumptions
            .iter()
            .collect::<alloc::collections::BTreeSet<_>>()
            .len()
            != manifest.assumptions.len()
        || !super::guard::identity_list_is_bounded(&manifest.semantic_dependencies)
        || !super::guard::identity_list_is_bounded(&manifest.assumptions)
    {
        return Err(super::guard::refusal(
            "proof_manifest_malformed",
            "manifest",
            "proof inventory contains malformed or duplicate entries",
        ));
    }
    let mut claims = manifest.claims.clone();
    let mut expected_claims = policy.claims.clone();
    claims.sort_by(|a, b| (&a.id, &a.theorem).cmp(&(&b.id, &b.theorem)));
    expected_claims.sort_by(|a, b| (&a.id, &a.theorem).cmp(&(&b.id, &b.theorem)));
    if claims != expected_claims
        || claims.is_empty()
        || claims.len() > super::model::MAX_PROOF_CLAIMS
    {
        return Err(super::guard::refusal(
            "proof_claim_mismatch",
            "manifest.claims",
            "required theorem inventory differs from trusted policy",
        ));
    }
    if manifest.specification_blake3 != policy.specification_blake3
        || manifest.semantic_dependencies != policy.semantic_dependencies
        || manifest.assumption_policy_blake3 != policy.assumption_policy_blake3
        || manifest
            .assumptions
            .iter()
            .any(|item| !policy.allowed_assumptions.contains(item))
    {
        return Err(super::guard::refusal(
            "proof_policy_mismatch",
            "manifest.assumptions",
            "specification, dependencies, or assumptions differ from trusted policy",
        ));
    }
    Ok(())
}

fn validate_tools(
    policy: &super::model::ProofVerificationPolicy,
    manifest: &super::model::ProofEvidenceManifest,
) -> crate::types::CoreResult<()> {
    if manifest.producer_source_revision != policy.producer_source_revision
        || manifest.producer_profile_sha256 != policy.producer_profile_sha256
        || manifest.producer_executable_sha256 != policy.producer_executable_sha256
        || manifest.checker_source_revision != policy.checker_source_revision
        || manifest.checker_executable_sha256 != policy.checker_executable_sha256
        || manifest.build_configuration_blake3 != policy.build_configuration_blake3
        || manifest.producer_runtime_identity_blake3 != policy.producer_runtime_identity_blake3
        || manifest.replay_runtime_identity_blake3 != policy.replay_runtime_identity_blake3
        || manifest.limit_identity_blake3 != policy.limit_identity_blake3
        || manifest.tools != policy.tools
    {
        return Err(super::guard::refusal(
            "proof_tool_mismatch",
            "manifest.tool_identity",
            "producer, checker, build, runtime, or limits differ from trusted profile",
        ));
    }
    Ok(())
}

fn validate_required_roles(
    policy: &super::model::ProofVerificationPolicy,
    manifest: &super::model::ProofEvidenceManifest,
) -> crate::types::CoreResult<()> {
    if manifest.checks.len() != policy.required_checks.len()
        || manifest.checks.len() > super::model::MAX_PROOF_CHECKS
    {
        return Err(super::guard::refusal(
            "proof_check_inventory",
            "manifest.checks",
            "required replay/control inventory is incomplete or has extras",
        ));
    }
    let mut required_ids = alloc::collections::BTreeSet::new();
    let mut roles = alloc::collections::BTreeSet::new();
    for required in &policy.required_checks {
        if required.id.is_empty()
            || required.role.is_empty()
            || !required_ids.insert(required.id.as_str())
        {
            return Err(super::guard::refusal(
                "proof_check_inventory",
                "profile.required_checks",
                "trusted replay/control inventory is malformed",
            ));
        }
        roles.insert(required.role.as_str());
    }
    validate_backend_roles(policy, &roles)
}

fn validate_backend_roles(
    policy: &super::model::ProofVerificationPolicy,
    roles: &alloc::collections::BTreeSet<&str>,
) -> crate::types::CoreResult<()> {
    if policy.backend == super::model::ProofBackend::Egglog
        && !["egglog_saturation", "invalid_control"]
            .iter()
            .all(|role| roles.contains(role))
    {
        return Err(super::guard::refusal(
            "proof_unsupported",
            "profile.required_checks",
            "Egglog trusted profile must require egglog_saturation and invalid_control checks",
        ));
    }
    if policy.backend == super::model::ProofBackend::Lean
        && (![
            "official_replay",
            "producer_replay",
            "nanoda",
            "invalid_control",
        ]
        .iter()
        .all(|role| roles.contains(role))
            || policy
                .required_checks
                .iter()
                .filter(|check| check.role == "invalid_control")
                .count()
                != super::model::LEAN_INVALID_CONTROL_COUNT
            || policy.allowed_assumptions.len() != 3
            || !["propext", "Classical.choice", "Quot.sound"]
                .iter()
                .all(|name| {
                    policy
                        .allowed_assumptions
                        .iter()
                        .any(|allowed| allowed == name)
                }))
    {
        return Err(super::guard::refusal(
            "proof_check_inventory",
            "profile.required_checks",
            "Lean requires official replay, fresh producer replay, Nanoda, all nine frozen invalid controls, and the pinned axiom allowlist",
        ));
    }
    Ok(())
}

fn validate_check_results(
    policy: &super::model::ProofVerificationPolicy,
    manifest: &super::model::ProofEvidenceManifest,
) -> crate::types::CoreResult<()> {
    let mut seen = alloc::collections::BTreeSet::new();
    for required in &policy.required_checks {
        let Some(actual) = manifest
            .checks
            .iter()
            .find(|row| row.id == required.id && row.role == required.role)
        else {
            return Err(super::guard::refusal(
                "proof_check_missing",
                "manifest.checks",
                "required replay or control result is omitted",
            ));
        };
        if !seen.insert(actual.id.as_str())
            || actual.disposition != super::model::ProofDisposition::Passed
            || actual.exit_code != Some(0)
            || actual.stdout.len() > super::model::MAX_PROOF_RAW_OUTPUT_BYTES
            || actual.stderr.len() > super::model::MAX_PROOF_RAW_OUTPUT_BYTES
            || blake3::hash(actual.stdout.as_bytes()).to_hex().to_string() != actual.stdout_blake3
            || blake3::hash(actual.stderr.as_bytes()).to_hex().to_string() != actual.stderr_blake3
        {
            return Err(super::guard::refusal(
                "proof_check_nonpassing",
                "manifest.checks",
                "required proof check did not pass with bound raw outputs",
            ));
        }
    }
    Ok(())
}
