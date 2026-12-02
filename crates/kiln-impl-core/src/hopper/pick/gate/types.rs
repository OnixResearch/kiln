//! Canonical check observations, authoritative verdicts, and producer evidence mapping.

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckState {
    Passed,
    Failed,
    Skipped,
    Unknown,
    Interrupted,
}

/// One canonical check observation of one exact native predicate revision.
/// It discharges every obligation node naming that predicate, and failures
/// return to those same obligation identifiers.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CanonicalCheckObservation {
    pub check: crate::types::ContentId,
    pub predicate: alloc::string::String,
    pub requirement_id: alloc::string::String,
    pub revision: crate::types::ContentId,
    pub subject: crate::types::ContentId,
    pub context: crate::types::ContentId,
    pub policy: crate::types::ContentId,
    pub candidate: crate::types::ContentId,
    pub state: CheckState,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthoritativeVerdict {
    Passed,
    Failed,
    Unknown,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthoritativeCompletion {
    pub subject: crate::types::ContentId,
    pub policy: crate::types::ContentId,
    pub candidate: crate::types::ContentId,
    pub verdict: AuthoritativeVerdict,
}

#[derive(
    Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum GapReason {
    ObligationsNotExported,
    /// The producer predicate changed under the same binding, such as a
    /// different selected alternative.
    ChangedSelection,
    SelectionMissing,
    ProducerNotDelivered,
    ProducerRemaining,
    MissingCheck,
    SkippedCheck,
    UnknownCheck,
    InterruptedCheck,
    FailedCheck,
    StaleSubject,
    StaleContext,
    StalePolicy,
    StaleCandidate,
    AuthoritativeMissing,
    AuthoritativeFailed,
    AuthoritativeUnknown,
}

/// A remaining condition with the existing operation owner that resolves it.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObligationGap {
    pub obligation: alloc::string::String,
    pub reason: GapReason,
    pub owner: alloc::string::String,
    pub condition: Option<crate::types::ContentId>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum ObligationCompletion {
    Complete {
        contract: crate::types::ContentId,
        snapshot: crate::types::ContentId,
        report: crate::types::ContentId,
        checks: alloc::vec::Vec<crate::types::ContentId>,
    },
    Incomplete {
        contract: crate::types::ContentId,
        gaps: alloc::vec::Vec<ObligationGap>,
    },
}

impl ObligationCompletion {
    #[must_use]
    pub const fn complete(&self) -> bool {
        matches!(self, Self::Complete { .. })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceObservationState {
    Satisfied,
    Unsatisfied,
    Unknown,
}

/// Producer-facing evidence derived from the same canonical checks, so the
/// producer evaluates exactly the evidence Kiln later cross-checks.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObligationEvidenceObservation {
    pub predicate: alloc::string::String,
    pub requirement_id: alloc::string::String,
    pub revision: crate::types::ContentId,
    pub subject: crate::types::ContentId,
    pub context: crate::types::ContentId,
    pub policy: crate::types::ContentId,
    pub observation: crate::types::ContentId,
    pub state: EvidenceObservationState,
}

/// Only checks bound to the contract's subject, context, policy and candidate
/// become producer evidence; skipped, unknown and interrupted checks stay
/// unknown rather than satisfied.
#[must_use]
pub fn evidence_observations(
    contract: &super::super::pact::AttemptSnapshotContract,
    candidate: &crate::types::ContentId,
    checks: &[CanonicalCheckObservation],
) -> alloc::vec::Vec<ObligationEvidenceObservation> {
    let bound = &contract.snapshot;
    checks
        .iter()
        .filter(|check| {
            check.subject == bound.cohort.verification_subject
                && check.context == bound.cohort.context
                && check.policy == bound.policy
                && &check.candidate == candidate
        })
        .map(|check| ObligationEvidenceObservation {
            predicate: check.predicate.clone(),
            requirement_id: check.requirement_id.clone(),
            revision: check.revision.clone(),
            subject: check.subject.clone(),
            context: check.context.clone(),
            policy: check.policy.clone(),
            observation: check.check.clone(),
            state: match check.state {
                CheckState::Passed => EvidenceObservationState::Satisfied,
                CheckState::Failed => EvidenceObservationState::Unsatisfied,
                CheckState::Skipped | CheckState::Unknown | CheckState::Interrupted => {
                    EvidenceObservationState::Unknown
                }
            },
        })
        .collect()
}
