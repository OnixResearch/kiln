//! Expected subject binding, trusted profile guards and digest validators.

/// Derive the expected outer subject directly from admitted records and actual
/// execution; caller-provided manifest subject fields are never authoritative.
pub fn expected_binding(
    work: &crate::ImplementationWork,
    attempt: &crate::ImplementationAttempt,
    handoff: &crate::CandidateHandoff,
    profile_digest: crate::types::ContentId,
    artifact: super::model::RetainedProofArtifact,
) -> crate::types::CoreResult<super::model::ProofExpectedBinding> {
    Ok(super::model::ProofExpectedBinding {
        work_id: work.identity()?.as_str().into(),
        work_version: work.revision,
        attempt_id: attempt.identity.as_str().into(),
        fence: attempt.fence,
        repository: work.repository.clone(),
        candidate: handoff.candidate.native_id.as_str().into(),
        tree: handoff.tree.native_id.as_str().into(),
        acceptance_digest: crate::acceptance_digest(work)?,
        profile_digest,
        artifact,
    })
}

pub(super) fn validate_profile(
    policy: &super::model::ProofVerificationPolicy,
) -> crate::types::CoreResult<()> {
    if !policy.qualified {
        return Err(refusal(
            "proof_unsupported",
            "profile.qualified",
            "proof backend has no qualified trusted profile",
        ));
    }
    if policy.backend == super::model::ProofBackend::Mm0 {
        return Err(refusal(
            "proof_unsupported",
            "profile.backend",
            "MM0 remains unsupported until a parser-enabled qualified profile and replay fixtures exist",
        ));
    }
    validate_profile_identities(policy)?;
    validate_profile_inventory(policy)?;
    validate_approved_inputs(policy)
}

fn validate_profile_identities(
    policy: &super::model::ProofVerificationPolicy,
) -> crate::types::CoreResult<()> {
    if !valid_blake3(&policy.specification_blake3)
        || !valid_blake3(&policy.assumption_policy_blake3)
        || !valid_blake3(&policy.build_configuration_blake3)
        || !valid_blake3(&policy.producer_runtime_identity_blake3)
        || !valid_blake3(&policy.replay_runtime_identity_blake3)
        || !valid_blake3(&policy.limit_identity_blake3)
        || !valid_sha256(&policy.producer_profile_sha256)
        || !valid_sha256(&policy.producer_executable_sha256)
        || !valid_sha256(&policy.checker_executable_sha256)
        || !valid_blake3(&policy.adapter_invocation_blake3)
        || policy.tools.is_empty()
        || policy.tools.len() > super::model::MAX_PROOF_IDENTITIES
        || policy.tools.iter().any(|tool| {
            tool.name.is_empty()
                || tool.name.len() > super::model::MAX_PROOF_LABEL_BYTES
                || tool.path.is_empty()
                || tool.path.len() > super::model::MAX_PROOF_TEXT_BYTES
                || tool.source_revision.is_empty()
                || tool.source_revision.len() > super::model::MAX_PROOF_LABEL_BYTES
                || !valid_sha256(&tool.sha256)
        })
    {
        return Err(refusal(
            "proof_profile_malformed",
            "profile.identities",
            "trusted proof profile contains malformed identities",
        ));
    }
    if policy.module.is_empty()
        || policy.module.len() > super::model::MAX_PROOF_TEXT_BYTES
        || policy.toolchain.is_empty()
        || policy.toolchain.len() > super::model::MAX_PROOF_LABEL_BYTES
        || policy.module.chars().any(char::is_control)
        || policy.toolchain.chars().any(char::is_control)
    {
        return Err(refusal(
            "proof_profile_malformed",
            "profile.module",
            "module and exact toolchain must be declared",
        ));
    }
    Ok(())
}

fn validate_profile_inventory(
    policy: &super::model::ProofVerificationPolicy,
) -> crate::types::CoreResult<()> {
    let mut claim_ids = alloc::collections::BTreeSet::new();
    if policy.claims.is_empty()
        || policy.claims.len() > super::model::MAX_PROOF_CLAIMS
        || policy.claims.iter().any(|claim| {
            claim.id.is_empty() || claim.theorem.is_empty() || !claim_ids.insert(claim.id.as_str())
        })
        || policy
            .semantic_dependencies
            .iter()
            .collect::<alloc::collections::BTreeSet<_>>()
            .len()
            != policy.semantic_dependencies.len()
        || policy
            .allowed_assumptions
            .iter()
            .collect::<alloc::collections::BTreeSet<_>>()
            .len()
            != policy.allowed_assumptions.len()
        || policy.semantic_dependencies.len() > super::model::MAX_PROOF_IDENTITIES
        || policy.allowed_assumptions.len() > super::model::MAX_PROOF_IDENTITIES
        || !identity_list_is_bounded(&policy.semantic_dependencies)
        || !identity_list_is_bounded(&policy.allowed_assumptions)
        || policy.producer_source_revision.is_empty()
        || policy.checker_source_revision.is_empty()
        || policy
            .producer_source_revision
            .chars()
            .any(char::is_control)
        || policy.checker_source_revision.chars().any(char::is_control)
    {
        return Err(refusal(
            "proof_profile_malformed",
            "profile.inventory",
            "trusted proof profile contains malformed or oversized inventory",
        ));
    }
    Ok(())
}

fn validate_approved_inputs(
    policy: &super::model::ProofVerificationPolicy,
) -> crate::types::CoreResult<()> {
    let mut input_ids = alloc::collections::BTreeSet::new();
    if policy.semantic_dependencies.len().checked_add(2) != Some(policy.approved_inputs.len())
        || policy.approved_inputs.iter().any(|input| {
            input.id.is_empty()
                || input.id.len() > super::model::MAX_PROOF_LABEL_BYTES
                || input.path.is_empty()
                || input.path.len() > super::model::MAX_PROOF_TEXT_BYTES
                || input.id.chars().any(char::is_control)
                || !valid_blake3(&input.blake3)
                || !input_ids.insert(input.id.as_str())
        })
        || !policy
            .approved_inputs
            .iter()
            .any(|input| input.id == "specification" && input.blake3 == policy.specification_blake3)
        || !policy.approved_inputs.iter().any(|input| {
            input.id == "assumption_policy" && input.blake3 == policy.assumption_policy_blake3
        })
        || policy
            .semantic_dependencies
            .iter()
            .any(|id| !policy.approved_inputs.iter().any(|input| &input.id == id))
    {
        return Err(refusal(
            "proof_policy_mismatch",
            "profile.approved_inputs",
            "frozen spec, dependency, or assumption inputs are incomplete or mismatched",
        ));
    }
    Ok(())
}

pub(super) fn refusal(
    code: &'static str,
    field: &'static str,
    message: &'static str,
) -> crate::types::Diagnostic {
    crate::types::Diagnostic::new(code, field, message)
}

/// Small shared helpers used by adapters while retaining Kiln BLAKE3 identity.
pub fn valid_blake3(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub fn valid_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub fn identity_list_is_bounded(values: &[alloc::string::String]) -> bool {
    values.len() <= super::model::MAX_PROOF_IDENTITIES
        && values.iter().all(|value| {
            !value.is_empty() && value.len() <= 1024 && !value.chars().any(char::is_control)
        })
}
