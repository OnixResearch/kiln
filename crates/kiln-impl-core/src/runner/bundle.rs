//! Bounded candidate handoff admission for one implementation attempt.
//!
//! The handoff binds the exact work/version, attempt/fence, repository/base,
//! candidate and tree, changed paths, acceptance-obligation digest,
//! verification profile, toolchain/environment identities and retained
//! evidence references. Admission proves only that the envelope is complete and
//! consistent. It does not execute checks, accept a candidate or publish work.

#[cfg(test)]
mod tests;

pub const CANDIDATE_HANDOFF_SCHEMA: &str = "kiln.implementation-candidate-handoff.v1";
pub const MAX_CHANGED_PATHS: usize = 4_096;
pub const MAX_CANDIDATE_EVIDENCE: usize = 64;

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceKind {
    Check,
    Artifact,
    Reproducer,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceOutcome {
    Passed,
    Failed,
    Unknown,
    Unavailable,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidateEvidence {
    pub identity: crate::types::ContentId,
    pub kind: EvidenceKind,
    pub outcome: EvidenceOutcome,
    pub reference: crate::types::ExternalRef,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidateHandoff {
    pub schema: alloc::string::String,
    pub work_identity: crate::types::ContentId,
    pub work_revision: u64,
    pub attempt_identity: crate::types::ContentId,
    pub fence: u64,
    pub repository: alloc::string::String,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub base: Option<crate::types::ExternalRef>,
    pub candidate: crate::types::ExternalRef,
    pub tree: crate::types::ExternalRef,
    pub changed_paths: alloc::vec::Vec<alloc::string::String>,
    pub acceptance_digest: crate::types::ContentId,
    pub verification_profile: crate::types::ContentId,
    pub toolchain: crate::types::ContentId,
    pub environment: crate::types::ContentId,
    pub evidence: alloc::vec::Vec<CandidateEvidence>,
}

/// Canonical digest of the work's reviewed acceptance obligations.
///
/// A candidate for another work version or another obligation set has a
/// different digest, so a valid verification result cannot be transferred.
// r[impl kiln.implementation.candidate_handoff]
pub fn acceptance_digest(
    work: &crate::ImplementationWork,
) -> crate::types::CoreResult<crate::types::ContentId> {
    let mut bytes = alloc::vec::Vec::new();
    super::push_str(&mut bytes, crate::IMPLEMENTATION_WORK_SCHEMA)?;
    super::push_str(&mut bytes, work.identity()?.as_str())?;
    let mut obligations: alloc::vec::Vec<&crate::AcceptanceObligation> =
        work.acceptance.iter().collect();
    obligations.sort_by(|left, right| left.id.cmp(&right.id));
    for obligation in obligations {
        super::push_str(&mut bytes, &obligation.id)?;
        super::push_str(&mut bytes, &obligation.statement)?;
    }
    crate::content_identity(&bytes)
}

/// Admit one candidate handoff against the exact work and attempt.
///
/// Returns the canonical handoff identity. Admission does not execute or accept
/// the candidate; retained evidence outcomes remain observations.
// r[impl kiln.implementation.candidate_handoff]
pub fn admit_candidate_handoff(
    work: &crate::ImplementationWork,
    attempt: &crate::ImplementationAttempt,
    handoff: &CandidateHandoff,
) -> crate::types::CoreResult<crate::types::ContentId> {
    validate_binding(work, attempt, handoff)?;
    validate_bounds(work, handoff)?;
    validate_paths_and_evidence(work, handoff)?;
    encode_handoff(handoff)
}

fn validate_binding(
    work: &crate::ImplementationWork,
    attempt: &crate::ImplementationAttempt,
    handoff: &CandidateHandoff,
) -> crate::types::CoreResult<()> {
    if attempt
        .handoff
        .as_ref()
        .is_some_and(|stored| stored != handoff)
        || attempt
            .candidate
            .as_ref()
            .is_some_and(|candidate| candidate != &handoff.candidate)
        || handoff.schema != CANDIDATE_HANDOFF_SCHEMA
        || handoff.work_identity != work.identity()?
        || handoff.work_revision != work.revision
        || handoff.work_identity != attempt.work_identity
        || handoff.work_revision != attempt.work_revision
        || handoff.attempt_identity != attempt.identity
        || handoff.fence != attempt.fence
        || handoff.repository != work.repository
        || handoff.base != work.base
        || handoff.base != attempt.base
        || handoff.acceptance_digest != acceptance_digest(work)?
        || handoff.verification_profile != work.verification_profile
    {
        return Err(refusal(
            "implementation_candidate_binding",
            "candidate.handoff",
            "candidate handoff does not bind the exact work, attempt and acceptance contract",
        ));
    }
    Ok(())
}

fn validate_bounds(
    work: &crate::ImplementationWork,
    handoff: &CandidateHandoff,
) -> crate::types::CoreResult<()> {
    handoff.candidate.validate()?;
    handoff.tree.validate()?;
    if !valid_hex(&handoff.acceptance_digest)
        || !valid_hex(&handoff.verification_profile)
        || !valid_hex(&handoff.toolchain)
        || !valid_hex(&handoff.environment)
        || !handoff
            .evidence
            .iter()
            .all(|item| valid_hex(&item.identity))
        || handoff.candidate == handoff.tree
        || (handoff.changed_paths.is_empty()
            && (work.terminal_policy != crate::TerminalPolicy::VerifiedOrAlreadySatisfied
                || handoff.base.as_ref() != Some(&handoff.candidate)))
        || handoff.changed_paths.len() > MAX_CHANGED_PATHS
        || handoff.evidence.is_empty()
        || handoff.evidence.len() > MAX_CANDIDATE_EVIDENCE
    {
        return Err(refusal(
            "implementation_candidate_bounds",
            "candidate.handoff",
            "candidate identity, changed paths or evidence are empty or over bound",
        ));
    }
    Ok(())
}

fn validate_paths_and_evidence(
    work: &crate::ImplementationWork,
    handoff: &CandidateHandoff,
) -> crate::types::CoreResult<()> {
    let admitted_paths: alloc::vec::Vec<&str> = work
        .permitted_paths
        .iter()
        .map(alloc::string::String::as_str)
        .collect();
    let mut changed = alloc::collections::BTreeSet::new();
    for path in &handoff.changed_paths {
        if !safe_relative(path)
            || !changed.insert(path.as_str())
            || !admitted_paths
                .iter()
                .any(|permitted| under_path(path, permitted))
        {
            return Err(refusal(
                "implementation_candidate_paths",
                "candidate.changed_paths",
                "candidate paths are malformed, duplicated or outside the admitted work",
            ));
        }
    }
    let mut evidence = alloc::collections::BTreeSet::new();
    for item in &handoff.evidence {
        item.reference.validate()?;
        if !evidence.insert(&item.identity) {
            return Err(refusal(
                "implementation_candidate_evidence",
                "candidate.evidence",
                "candidate evidence identity is duplicated",
            ));
        }
    }
    Ok(())
}

fn encode_handoff(handoff: &CandidateHandoff) -> crate::types::CoreResult<crate::types::ContentId> {
    let mut bytes = alloc::vec::Vec::new();
    super::push_str(&mut bytes, CANDIDATE_HANDOFF_SCHEMA)?;
    super::push_str(&mut bytes, handoff.work_identity.as_str())?;
    bytes.extend_from_slice(&handoff.work_revision.to_be_bytes());
    super::push_str(&mut bytes, handoff.attempt_identity.as_str())?;
    bytes.extend_from_slice(&handoff.fence.to_be_bytes());
    super::push_str(&mut bytes, &handoff.repository)?;
    super::push_external(&mut bytes, handoff.base.as_ref())?;
    super::push_external(&mut bytes, Some(&handoff.candidate))?;
    super::push_external(&mut bytes, Some(&handoff.tree))?;
    let mut paths: alloc::vec::Vec<&str> = handoff
        .changed_paths
        .iter()
        .map(alloc::string::String::as_str)
        .collect();
    paths.sort_unstable();
    for path in paths {
        super::push_str(&mut bytes, path)?;
    }
    super::push_str(&mut bytes, handoff.acceptance_digest.as_str())?;
    super::push_str(&mut bytes, handoff.verification_profile.as_str())?;
    super::push_str(&mut bytes, handoff.toolchain.as_str())?;
    super::push_str(&mut bytes, handoff.environment.as_str())?;
    let mut evidence: alloc::vec::Vec<&CandidateEvidence> = handoff.evidence.iter().collect();
    evidence.sort_by(|left, right| {
        left.identity
            .cmp(&right.identity)
            .then_with(|| evidence_kind(left.kind).cmp(evidence_kind(right.kind)))
            .then_with(|| evidence_outcome(left.outcome).cmp(evidence_outcome(right.outcome)))
            .then_with(|| left.reference.cmp(&right.reference))
    });
    for item in evidence {
        super::push_str(&mut bytes, item.identity.as_str())?;
        super::push_str(&mut bytes, evidence_kind(item.kind))?;
        super::push_str(&mut bytes, evidence_outcome(item.outcome))?;
        super::push_external(&mut bytes, Some(&item.reference))?;
    }
    crate::content_identity(&bytes)
}

fn safe_relative(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains('\\')
        && !path.chars().any(char::is_control)
        && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

fn under_path(path: &str, permitted: &str) -> bool {
    path == permitted
        || path
            .strip_prefix(permitted)
            .is_some_and(|suffix| suffix.starts_with('/'))
}

fn evidence_kind(kind: EvidenceKind) -> &'static str {
    match kind {
        EvidenceKind::Check => "check",
        EvidenceKind::Artifact => "artifact",
        EvidenceKind::Reproducer => "reproducer",
    }
}

fn evidence_outcome(outcome: EvidenceOutcome) -> &'static str {
    match outcome {
        EvidenceOutcome::Passed => "passed",
        EvidenceOutcome::Failed => "failed",
        EvidenceOutcome::Unknown => "unknown",
        EvidenceOutcome::Unavailable => "unavailable",
    }
}

fn valid_hex(identity: &crate::types::ContentId) -> bool {
    identity.as_str().len() == 64
        && identity
            .as_str()
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
}

fn refusal(code: &str, field: &str, message: &str) -> crate::types::Diagnostic {
    crate::types::Diagnostic::new(code, field, message)
}
