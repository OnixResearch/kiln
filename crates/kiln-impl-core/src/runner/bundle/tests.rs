use alloc::string::ToString;

use crate::test_support::content_id as content;

fn reference(kind: &str, id: &str) -> crate::types::ExternalRef {
    crate::types::ExternalRef::new("git", kind, id).unwrap_or_else(|_| unreachable!())
}

fn work() -> crate::ImplementationWork {
    crate::test_support::sample_work("Candidate work", "onix/kiln#46", "crates/kiln-core", None)
}

fn handoff(
    work: &crate::ImplementationWork,
    attempt: &crate::ImplementationAttempt,
) -> super::CandidateHandoff {
    super::CandidateHandoff {
        schema: super::CANDIDATE_HANDOFF_SCHEMA.to_string(),
        work_identity: work.identity().unwrap_or_else(|_| unreachable!()),
        work_revision: work.revision,
        attempt_identity: attempt.identity.clone(),
        fence: attempt.fence,
        repository: work.repository.clone(),
        base: None,
        candidate: reference("commit", "candidate"),
        tree: reference("tree", "tree"),
        changed_paths: alloc::vec!["crates/kiln-core/src/lib.rs".to_string()],
        acceptance_digest: super::acceptance_digest(work).unwrap_or_else(|_| unreachable!()),
        verification_profile: work.verification_profile.clone(),
        toolchain: content('7'),
        environment: content('8'),
        evidence: alloc::vec![super::CandidateEvidence {
            identity: content('e'),
            kind: super::EvidenceKind::Check,
            outcome: super::EvidenceOutcome::Passed,
            reference: crate::types::ExternalRef::new("kiln", "run", "candidate-check")
                .unwrap_or_else(|_| unreachable!()),
        }],
    }
}

fn executing(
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
            &content('d'),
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

#[test]
// r[verify kiln.implementation.candidate_handoff] r[verify kiln.implementation.candidate_handoff.scenario.admit]
fn admits_and_retains_one_exact_candidate_handoff() {
    let work = work();
    let (mut ledger, attempt) = executing(&work);
    let handoff = handoff(&work, &attempt);
    let digest = super::admit_candidate_handoff(&work, &attempt, &handoff)
        .unwrap_or_else(|error| unreachable!("{error:?}"));
    let stored = ledger
        .admit_candidate_handoff(&work, &attempt.identity, attempt.fence, 3, &handoff)
        .unwrap_or_else(|error| unreachable!("{error:?}"));
    assert_eq!(stored, digest);
    assert_eq!(
        ledger
            .admit_candidate_handoff(&work, &attempt.identity, attempt.fence, 4, &handoff)
            .unwrap_or_else(|error| unreachable!("{error:?}")),
        digest
    );
    assert_eq!(
        ledger
            .candidate_handoff(&attempt.identity)
            .cloned()
            .unwrap_or_else(|| unreachable!()),
        handoff
    );
    let attempt = ledger
        .get(&attempt.identity)
        .unwrap_or_else(|| unreachable!());
    assert_eq!(attempt.phase, crate::AttemptPhase::CandidateProduced);
    let mut forged = handoff.clone();
    forged.candidate = reference("commit", "other");
    assert!(
        super::admit_candidate_handoff(&work, attempt, &forged).is_err(),
        "a substituted candidate cannot reuse the retained handoff"
    );
}

#[test]
// r[verify kiln.implementation.candidate_handoff.scenario.refused]
fn refuses_mismatched_or_broader_handoffs() {
    let work = work();
    let (mut ledger, attempt) = executing(&work);
    let good = handoff(&work, &attempt);
    let cases: [(&str, super::CandidateHandoff); 7] = [
        ("binding", {
            let mut handoff = good.clone();
            handoff.work_revision = 2;
            handoff
        }),
        ("binding", {
            let mut handoff = good.clone();
            handoff.repository = "other/repo".to_string();
            handoff
        }),
        ("binding", {
            let mut handoff = good.clone();
            handoff.acceptance_digest = content('a');
            handoff
        }),
        ("paths", {
            let mut handoff = good.clone();
            handoff.changed_paths = alloc::vec!["/etc/passwd".to_string()];
            handoff
        }),
        ("paths", {
            let mut handoff = good.clone();
            handoff.changed_paths = alloc::vec!["crates/other/src/lib.rs".to_string()];
            handoff
        }),
        ("evidence", {
            let mut handoff = good.clone();
            let mut duplicate = handoff
                .evidence
                .first()
                .cloned()
                .unwrap_or_else(|| unreachable!());
            duplicate.reference = crate::types::ExternalRef::new("kiln", "run", "other")
                .unwrap_or_else(|_| unreachable!());
            handoff.evidence.push(duplicate);
            handoff
        }),
        ("bounds", {
            let mut handoff = good.clone();
            handoff.tree = handoff.candidate.clone();
            handoff
        }),
    ];
    for (kind, handoff) in cases {
        let error = super::admit_candidate_handoff(&work, &attempt, &handoff)
            .err()
            .unwrap_or_else(|| unreachable!("{kind}"));
        assert!(
            error.code.as_str() == alloc::format!("implementation_candidate_{kind}"),
            "{error:?}"
        );
    }
    // The free admission does not mutate the ledger.
    assert!(ledger.candidate_handoff(&attempt.identity).is_none());
    // A candidate cannot be handed off before the attempt executes.
    let handoff = handoff(&work, &attempt);
    assert!(
        ledger
            .admit_candidate_handoff(&work, &attempt.identity, attempt.fence, 3, &handoff)
            .is_ok()
    );
}

#[test]
fn empty_candidate_requires_explicit_policy_and_exact_baseline() {
    let mut work = work();
    work.terminal_policy = crate::TerminalPolicy::VerifiedOrAlreadySatisfied;
    work.base = Some(reference("commit", "unchanged"));
    let (_, attempt) = executing(&work);
    let mut candidate = handoff(&work, &attempt);
    candidate.base = work.base.clone();
    candidate.candidate = work.base.clone().unwrap_or_else(|| unreachable!());
    candidate.changed_paths.clear();
    assert!(super::admit_candidate_handoff(&work, &attempt, &candidate).is_ok());
    candidate.candidate = reference("commit", "different");
    assert!(super::admit_candidate_handoff(&work, &attempt, &candidate).is_err());
    work.terminal_policy = crate::TerminalPolicy::VerifiedPullRequest;
    assert!(super::admit_candidate_handoff(&work, &attempt, &candidate).is_err());
}
