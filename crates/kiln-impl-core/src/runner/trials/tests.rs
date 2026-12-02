mod durability;
mod isolation;
mod races;
mod telemetry;

use alloc::string::ToString;

pub(super) fn content(character: char) -> crate::types::ContentId {
    crate::types::ContentId::from_blake3_hex(character.to_string().repeat(64))
        .unwrap_or_else(|_| unreachable!())
}

pub(super) fn plan() -> crate::types::ContentId {
    content('d')
}

pub(super) fn provider() -> crate::types::ProviderProfileId {
    crate::types::ProviderProfileId::new("lattice-implementation")
        .unwrap_or_else(|_| unreachable!())
}

pub(super) fn work() -> crate::ImplementationWork {
    crate::ImplementationWork {
        schema: crate::IMPLEMENTATION_WORK_SCHEMA.to_string(),
        revision: 1,
        actor: "operator".to_string(),
        repository: "onix/kiln".to_string(),
        project: "kiln".to_string(),
        base: None,
        title: "Attempt work".to_string(),
        requested_outcome: "implement".to_string(),
        acceptance: alloc::vec![crate::AcceptanceObligation {
            id: "accepted".to_string(),
            statement: "verified".to_string(),
        }],
        dependencies: alloc::vec::Vec::new(),
        permitted_paths: alloc::vec!["crates".to_string()],
        permitted_effects: alloc::collections::BTreeSet::from(["write_source".to_string()]),
        verification_profile: content('9'),
        budget: crate::WorkBudget {
            attempts: 2,
            minutes_per_attempt: 60,
        },
        terminal_policy: crate::TerminalPolicy::VerifiedPullRequest,
        priority: 1,
        aliases: alloc::vec![crate::SourceRef {
            kind: crate::WorkSourceKind::GitHubIssue,
            source: crate::types::ExternalRef::new("github", "issue", "onix/kiln#45")
                .unwrap_or_else(|_| unreachable!()),
            native_id: "onix/kiln#45".to_string(),
            version: content('1'),
        }],
    }
}

pub(super) fn reference(kind: &str, id: &str) -> crate::types::ExternalRef {
    crate::types::ExternalRef::new("lattice", kind, id).unwrap_or_else(|_| unreachable!())
}

/// Claim, reserve and acknowledge one attempt executing `run`.
pub(super) fn executing(
    ledger: &mut super::AttemptLedger,
    work: &crate::ImplementationWork,
    now_ms: u64,
    lease_ms: u64,
    run: &str,
) -> super::ImplementationAttempt {
    let attempt = ledger
        .claim(work, now_ms, lease_ms)
        .unwrap_or_else(|_| unreachable!());
    ledger
        .reserve_dispatch(
            &attempt.identity,
            attempt.fence,
            now_ms,
            &plan(),
            &provider(),
        )
        .unwrap_or_else(|_| unreachable!());
    ledger
        .start_execution(
            &attempt.identity,
            attempt.fence,
            now_ms,
            &reference("run", run),
        )
        .unwrap_or_else(|_| unreachable!());
    attempt
}

/// A handoff the attempt would admit while it is current and executing.
pub(super) fn handoff_for(
    work: &crate::ImplementationWork,
    attempt: &super::ImplementationAttempt,
) -> crate::CandidateHandoff {
    crate::CandidateHandoff {
        schema: crate::CANDIDATE_HANDOFF_SCHEMA.to_string(),
        work_identity: attempt.work_identity.clone(),
        work_revision: attempt.work_revision,
        attempt_identity: attempt.identity.clone(),
        fence: attempt.fence,
        repository: work.repository.clone(),
        base: work.base.clone(),
        candidate: reference("commit", "candidate"),
        tree: reference("tree", "tree"),
        changed_paths: alloc::vec!["crates/src/lib.rs".to_string()],
        acceptance_digest: crate::acceptance_digest(work).unwrap_or_else(|_| unreachable!()),
        verification_profile: work.verification_profile.clone(),
        toolchain: content('7'),
        environment: content('8'),
        evidence: alloc::vec![crate::CandidateEvidence {
            identity: content('e'),
            kind: crate::EvidenceKind::Check,
            outcome: crate::EvidenceOutcome::Passed,
            reference: reference("run", "candidate-check"),
        }],
    }
}

/// The ledger as the durable store restores it.
pub(super) fn restored(ledger: &super::AttemptLedger) -> super::AttemptLedger {
    let bytes = serde_json::to_vec(ledger).unwrap_or_else(|_| unreachable!());
    serde_json::from_slice(&bytes).unwrap_or_else(|_| unreachable!())
}

pub(super) fn code<T>(result: crate::types::CoreResult<T>) -> alloc::string::String {
    result.err().map(|error| error.code).unwrap_or_default()
}
