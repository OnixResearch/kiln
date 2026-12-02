//! Candidate verification evidence admitted from retained canonical CI facts.
//!
//! The verifier shell supplies the actual retained engine observation. This
//! module binds it to the exact candidate handoff, work/version and attempt/fence,
//! refuses partial/failed/untrusted evidence, and returns a deterministic
//! receipt identity. It does not execute checks or create CI facts.

#[cfg(test)]
mod tests;

pub const VERIFICATION_SCHEMA: &str = "kiln.implementation-verification.v1";
pub const MAX_VERIFICATION_CHECKS: usize = 64;
pub const MAX_CHECK_NAME_BYTES: usize = 256;

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidateVerification {
    pub schema: alloc::string::String,
    pub handoff: crate::types::ContentId,
    pub work_identity: crate::types::ContentId,
    pub work_revision: u64,
    pub attempt: crate::types::ContentId,
    pub fence: u64,
    pub candidate: crate::types::ExternalRef,
    pub tree: crate::types::ExternalRef,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub base: Option<crate::types::ExternalRef>,
    pub verification_profile: crate::types::ContentId,
    pub run: kiln_ci_core::ci_facts::CiFact,
}

/// Admit one retained CI fact as verification for the exact candidate handoff.
///
/// Returns the deterministic verification identity. The caller must supply
/// canonical engine evidence; this module does not execute or fetch CI.
// r[impl kiln.implementation.verification]
pub fn admit_candidate_verification(
    work: &crate::ImplementationWork,
    attempt: &crate::ImplementationAttempt,
    handoff: &crate::CandidateHandoff,
    verification: &CandidateVerification,
) -> crate::types::CoreResult<crate::types::ContentId> {
    let handoff_identity = crate::admit_candidate_handoff(work, attempt, handoff)?;
    if verification.schema != VERIFICATION_SCHEMA
        || verification.handoff != handoff_identity
        || verification.work_identity != handoff.work_identity
        || verification.work_revision != handoff.work_revision
        || verification.attempt != handoff.attempt_identity
        || verification.fence != handoff.fence
        || verification.candidate != handoff.candidate
        || verification.tree != handoff.tree
        || verification.base != handoff.base
        || verification.verification_profile != work.verification_profile
    {
        return Err(binding_refusal());
    }
    let checks = admit_verification_run(
        work,
        handoff.candidate.native_id.as_str(),
        &verification.run,
    )?;
    let mut bytes = alloc::vec::Vec::new();
    super::push_str(&mut bytes, VERIFICATION_SCHEMA)?;
    for value in [
        verification.handoff.as_str(),
        verification.work_identity.as_str(),
    ] {
        super::push_str(&mut bytes, value)?;
    }
    bytes.extend_from_slice(&verification.work_revision.to_be_bytes());
    super::push_str(&mut bytes, verification.attempt.as_str())?;
    bytes.extend_from_slice(&verification.fence.to_be_bytes());
    super::push_external(&mut bytes, Some(&verification.candidate))?;
    super::push_external(&mut bytes, Some(&verification.tree))?;
    super::push_external(&mut bytes, verification.base.as_ref())?;
    super::push_str(&mut bytes, verification.verification_profile.as_str())?;
    push_run(&mut bytes, &verification.run, &checks)?;
    crate::content_identity(&bytes)
}

fn binding_refusal() -> crate::types::Diagnostic {
    refusal(
        "implementation_verification_binding",
        "verification.receipt",
        "verification evidence does not bind the exact candidate, work or attempt",
    )
}

/// The canonical CI rules shared by candidate and stack-layer verification: a
/// trusted, terminal, successful, full and clean run of exactly `revision` in
/// the work's project and repository, whose bounded, unique checks all pass
/// with artifact digests. Returns the checks in canonical order.
pub(crate) fn admit_verification_run(
    work: &crate::ImplementationWork,
    revision: &str,
    run: &kiln_ci_core::ci_facts::CiFact,
) -> crate::types::CoreResult<alloc::vec::Vec<kiln_ci_core::ci_facts::CiCheck>> {
    if run.project != work.project
        || run.repository != work.repository
        || run.revision != revision
        || run.ordinal == 0
        || !identifier(&run.run_id, MAX_CHECK_NAME_BYTES)
        || !run.terminal
        || !run.success
        || !run.full_run
        || !run.clean
        || run.untrusted.is_some()
        || run.checks.is_empty()
        || run.checks.len() > MAX_VERIFICATION_CHECKS
    {
        return Err(binding_refusal());
    }
    let mut checks = run.checks.clone();
    checks.sort_by(|left, right| {
        left.name
            .cmp(&right.name)
            .then_with(|| left.kind.cmp(&right.kind))
            .then_with(|| left.outcome.cmp(&right.outcome))
            .then_with(|| left.artifact_digest.cmp(&right.artifact_digest))
    });
    let mut names = alloc::collections::BTreeSet::new();
    for check in &checks {
        if !identifier(&check.name, MAX_CHECK_NAME_BYTES)
            || !identifier(&check.kind, 64)
            || check.outcome != "pass"
            || !names.insert(check.name.as_str())
            || check
                .artifact_digest
                .as_deref()
                .is_none_or(|digest| !hex(digest))
        {
            return Err(refusal(
                "implementation_verification_checks",
                "verification.run.checks",
                "verification checks are empty, duplicated or not all passing",
            ));
        }
    }
    Ok(checks)
}

/// The canonical bytes of an admitted run, in the order both identities use.
pub(crate) fn push_run(
    bytes: &mut impl core::iter::Extend<u8>,
    run: &kiln_ci_core::ci_facts::CiFact,
    checks: &[kiln_ci_core::ci_facts::CiCheck],
) -> crate::types::CoreResult<()> {
    super::push_str(bytes, &run.project)?;
    super::push_str(bytes, &run.repository)?;
    super::push_str(bytes, &run.revision)?;
    super::push_str(bytes, &run.run_id)?;
    bytes.extend(run.ordinal.to_be_bytes());
    bytes.extend([
        u8::from(run.terminal),
        u8::from(run.success),
        u8::from(run.full_run),
        u8::from(run.clean),
    ]);
    if let Some(scope) = &run.scope_identity {
        super::push_str(bytes, scope)?;
    }
    for check in checks {
        push_check(bytes, check)?;
    }
    Ok(())
}

fn push_check(
    bytes: &mut impl core::iter::Extend<u8>,
    check: &kiln_ci_core::ci_facts::CiCheck,
) -> crate::types::CoreResult<()> {
    super::push_str(bytes, &check.name)?;
    super::push_str(bytes, &check.kind)?;
    super::push_str(bytes, &check.outcome)?;
    if let Some(digest) = &check.artifact_digest {
        super::push_str(bytes, digest)?;
    }
    Ok(())
}

fn identifier(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && !value.chars().any(char::is_control)
}

fn hex(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn refusal(code: &str, field: &str, message: &str) -> crate::types::Diagnostic {
    crate::types::Diagnostic::new(code, field, message)
}
