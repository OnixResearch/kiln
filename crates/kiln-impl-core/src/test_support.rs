//! Shared test fixtures for `kiln-impl-core` unit and contract suites.

use alloc::string::ToString;

pub(crate) fn content_id(character: char) -> crate::types::ContentId {
    crate::types::ContentId::from_blake3_hex(character.to_string().repeat(64))
        .unwrap_or_else(|_| unreachable!())
}

pub(crate) fn ext_ref(provider: &str, kind: &str, id: &str) -> crate::types::ExternalRef {
    crate::types::ExternalRef::new(provider, kind, id).unwrap_or_else(|_| unreachable!())
}

pub(crate) fn err_code<T>(result: crate::types::CoreResult<T>) -> Option<alloc::string::String> {
    result.err().map(|diagnostic| diagnostic.code)
}

pub(crate) fn expect_refusal_code<T: core::fmt::Debug>(
    result: crate::types::CoreResult<T>,
) -> alloc::string::String {
    match result {
        Ok(value) => unreachable!("expected refusal, got {value:?}"),
        Err(error) => error.code,
    }
}

pub(crate) fn sample_work_with_base(
    title: &str,
    issue: &str,
    permitted_path: &str,
) -> crate::ImplementationWork {
    sample_work(
        title,
        issue,
        permitted_path,
        Some(
            crate::types::ExternalRef::new("git", "commit", "base")
                .unwrap_or_else(|_| unreachable!()),
        ),
    )
}

pub(crate) fn sample_work(
    title: &str,
    issue: &str,
    permitted_path: &str,
    base: Option<crate::types::ExternalRef>,
) -> crate::ImplementationWork {
    crate::ImplementationWork {
        schema: crate::IMPLEMENTATION_WORK_SCHEMA.to_string(),
        revision: 1,
        actor: "operator".to_string(),
        repository: "onix/kiln".to_string(),
        project: "kiln".to_string(),
        base,
        title: title.to_string(),
        requested_outcome: "implement".to_string(),
        acceptance: alloc::vec![crate::AcceptanceObligation {
            id: "accepted".to_string(),
            statement: "verified".to_string(),
        }],
        dependencies: alloc::vec::Vec::new(),
        permitted_paths: alloc::vec![permitted_path.to_string()],
        permitted_effects: alloc::collections::BTreeSet::from(["write_source".to_string()]),
        verification_profile: content_id('9'),
        budget: crate::WorkBudget {
            attempts: 2,
            minutes_per_attempt: 60,
        },
        terminal_policy: crate::TerminalPolicy::VerifiedPullRequest,
        priority: 1,
        aliases: alloc::vec![crate::SourceRef {
            kind: crate::WorkSourceKind::GitHubIssue,
            source: crate::types::ExternalRef::new("github", "issue", issue)
                .unwrap_or_else(|_| unreachable!()),
            native_id: issue.to_string(),
            version: content_id('1'),
        }],
    }
}

pub(crate) fn sample_handoff(
    work: &crate::ImplementationWork,
    attempt_identity: crate::types::ContentId,
    fence: u64,
    candidate: crate::types::ExternalRef,
    tree: crate::types::ExternalRef,
    changed_path: &str,
) -> crate::CandidateHandoff {
    crate::CandidateHandoff {
        schema: crate::CANDIDATE_HANDOFF_SCHEMA.to_string(),
        work_identity: work.identity().unwrap_or_else(|_| unreachable!()),
        work_revision: work.revision,
        attempt_identity,
        fence,
        repository: work.repository.clone(),
        base: work.base.clone(),
        candidate,
        tree,
        changed_paths: alloc::vec![changed_path.to_string()],
        acceptance_digest: crate::acceptance_digest(work).unwrap_or_else(|_| unreachable!()),
        verification_profile: work.verification_profile.clone(),
        toolchain: content_id('7'),
        environment: content_id('8'),
        evidence: alloc::vec![crate::CandidateEvidence {
            identity: content_id('e'),
            kind: crate::EvidenceKind::Check,
            outcome: crate::EvidenceOutcome::Passed,
            reference: crate::types::ExternalRef::new("kiln", "run", "candidate-check")
                .unwrap_or_else(|_| unreachable!()),
        }],
    }
}

pub(crate) fn verified_attempt(
    work: &crate::ImplementationWork,
    handoff: crate::CandidateHandoff,
    workflow: Option<crate::types::ExternalRef>,
    verification: Option<crate::CandidateVerification>,
) -> crate::ImplementationAttempt {
    crate::ImplementationAttempt {
        schema: crate::ATTEMPT_SCHEMA.to_string(),
        identity: content_id('a'),
        canonical_key: content_id('b'),
        work_identity: work.identity().unwrap_or_else(|_| unreachable!()),
        work_revision: work.revision,
        base: work.base.clone(),
        ordinal: 1,
        fence: 4,
        lease_until_ms: 100,
        claimed_at_ms: 10,
        ended_at_ms: Some(20),
        phase: crate::AttemptPhase::Verified,
        dispatch: None,
        dispatch_request_binding: None,
        workflow,
        candidate: Some(handoff.candidate.clone()),
        handoff: Some(handoff),
        verification,
        publication: None,
        metrics: None,
        worker_observation: None,
        verification_outcome: None,
        failure: None,
        cause: None,
        superseded_by: None,
        authority: None,
    }
}

pub(crate) fn executing_attempt(
    work: &crate::ImplementationWork,
) -> (crate::AttemptLedger, crate::ImplementationAttempt) {
    let mut ledger = crate::AttemptLedger::default();
    let attempt = ledger
        .claim(work, 0, crate::DEFAULT_LEASE_MS)
        .unwrap_or_else(|_| unreachable!());
    ledger
        .reserve_dispatch(
            &attempt.identity,
            attempt.fence,
            1,
            &content_id('d'),
            &crate::types::ProviderProfileId::new("lattice").unwrap_or_else(|_| unreachable!()),
        )
        .unwrap_or_else(|_| unreachable!());
    ledger
        .start_execution(
            &attempt.identity,
            attempt.fence,
            2,
            &crate::types::ExternalRef::new("lattice", "run", "one")
                .unwrap_or_else(|_| unreachable!()),
        )
        .unwrap_or_else(|_| unreachable!());
    (ledger, attempt)
}
