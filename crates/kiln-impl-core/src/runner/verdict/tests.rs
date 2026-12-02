use alloc::string::ToString;

fn content(character: char) -> crate::types::ContentId {
    crate::types::ContentId::from_blake3_hex(character.to_string().repeat(64))
        .unwrap_or_else(|_| unreachable!())
}

fn work() -> crate::ImplementationWork {
    crate::ImplementationWork {
        schema: crate::IMPLEMENTATION_WORK_SCHEMA.to_string(),
        revision: 1,
        actor: "operator".to_string(),
        repository: "onix/kiln".to_string(),
        project: "kiln".to_string(),
        base: None,
        title: "Verification work".to_string(),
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
            source: crate::types::ExternalRef::new("github", "issue", "onix/kiln#46")
                .unwrap_or_else(|_| unreachable!()),
            native_id: "onix/kiln#46".to_string(),
            version: content('1'),
        }],
    }
}

fn handoff(
    work: &crate::ImplementationWork,
    attempt: &crate::ImplementationAttempt,
) -> crate::CandidateHandoff {
    crate::CandidateHandoff {
        schema: crate::CANDIDATE_HANDOFF_SCHEMA.to_string(),
        work_identity: work.identity().unwrap_or_else(|_| unreachable!()),
        work_revision: work.revision,
        attempt_identity: attempt.identity.clone(),
        fence: attempt.fence,
        repository: work.repository.clone(),
        base: None,
        candidate: crate::types::ExternalRef::new("git", "commit", "candidate")
            .unwrap_or_else(|_| unreachable!()),
        tree: crate::types::ExternalRef::new("git", "tree", "tree")
            .unwrap_or_else(|_| unreachable!()),
        changed_paths: alloc::vec!["crates/src/lib.rs".to_string()],
        acceptance_digest: crate::acceptance_digest(work).unwrap_or_else(|_| unreachable!()),
        verification_profile: work.verification_profile.clone(),
        toolchain: content('7'),
        environment: content('8'),
        evidence: alloc::vec![crate::CandidateEvidence {
            identity: content('e'),
            kind: crate::EvidenceKind::Check,
            outcome: crate::EvidenceOutcome::Passed,
            reference: crate::types::ExternalRef::new("kiln", "run", "candidate-check")
                .unwrap_or_else(|_| unreachable!()),
        }],
    }
}

fn make_receipt(
    work: &crate::ImplementationWork,
    handoff: &crate::CandidateHandoff,
    handoff_identity: &crate::types::ContentId,
) -> super::CandidateVerification {
    super::CandidateVerification {
        schema: super::VERIFICATION_SCHEMA.to_string(),
        handoff: handoff_identity.clone(),
        work_identity: handoff.work_identity.clone(),
        work_revision: handoff.work_revision,
        attempt: handoff.attempt_identity.clone(),
        fence: handoff.fence,
        candidate: handoff.candidate.clone(),
        tree: handoff.tree.clone(),
        base: handoff.base.clone(),
        verification_profile: work.verification_profile.clone(),
        run: kiln_ci_core::ci_facts::CiFact {
            project: work.project.clone(),
            repository: work.repository.clone(),
            revision: handoff.candidate.native_id.as_str().to_string(),
            run_id: "run-1".to_string(),
            ordinal: 1,
            success: true,
            full_run: true,
            clean: true,
            scope_identity: None,
            terminal: true,
            untrusted: None,
            checks: alloc::vec![kiln_ci_core::ci_facts::CiCheck {
                name: "test".to_string(),
                kind: "test".to_string(),
                outcome: "pass".to_string(),
                artifact_digest: Some("f".repeat(64)),
            }],
        },
    }
}

fn prepare_verifying_attempt(
    work: &crate::ImplementationWork,
) -> (
    crate::AttemptLedger,
    crate::ImplementationAttempt,
    crate::CandidateHandoff,
    crate::types::ContentId,
) {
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
    let handoff = handoff(work, &attempt);
    let handoff_identity = ledger
        .admit_candidate_handoff(work, &attempt.identity, attempt.fence, 3, &handoff)
        .unwrap_or_else(|error| unreachable!("{error:?}"));
    ledger
        .begin_verification(&attempt.identity, attempt.fence, 4)
        .unwrap_or_else(|_| unreachable!());
    (ledger, attempt, handoff, handoff_identity)
}

#[test]
// r[verify kiln.implementation.verification.scenario.admit] r[verify kiln.implementation.verified_claim] r[verify kiln.implementation.verified_claim.scenario.refused]
fn admits_and_retains_canonical_verification_once() {
    let work = work();
    let (mut ledger, attempt, handoff, handoff_identity) = prepare_verifying_attempt(&work);
    let receipt = make_receipt(&work, &handoff, &handoff_identity);
    let identity = ledger
        .record_verification(crate::RecordVerificationInput {
            work: &work,
            identity: &attempt.identity,
            fence: attempt.fence,
            now_ms: 5,
            handoff: &handoff,
            verification: &receipt,
        })
        .unwrap_or_else(|error| unreachable!("{error:?}"));
    assert_eq!(
        ledger
            .record_verification(crate::RecordVerificationInput {
                work: &work,
                identity: &attempt.identity,
                fence: attempt.fence,
                now_ms: 6,
                handoff: &handoff,
                verification: &receipt,
            })
            .unwrap_or_else(|error| unreachable!("{error:?}")),
        identity
    );
    let stored = ledger
        .get(&attempt.identity)
        .unwrap_or_else(|| unreachable!());
    assert_eq!(stored.phase, crate::AttemptPhase::Verified);
    assert!(stored.verification.is_some());
    assert!(ledger.current(&attempt.canonical_key).is_none());
    let error = ledger
        .claim(&work, 6, crate::DEFAULT_LEASE_MS)
        .err()
        .unwrap_or_else(|| unreachable!());
    assert_eq!(error.code.as_str(), "implementation_already_verified");
    let mut next = work.clone();
    next.revision = work.revision + 1;
    next.aliases
        .first_mut()
        .unwrap_or_else(|| unreachable!())
        .version = content('f');
    let next_claim = ledger.claim(&next, 7, crate::DEFAULT_LEASE_MS);
    assert!(
        next_claim.is_ok(),
        "a new source version remains separately claimable: {next_claim:?}"
    );
}

#[test]
// r[verify kiln.implementation.verification.scenario.refused]
fn refuses_failed_partial_or_mismatched_evidence() -> Result<(), &'static str> {
    let work = work();
    let mut ledger = crate::AttemptLedger::default();
    let attempt = ledger
        .claim(&work, 0, crate::DEFAULT_LEASE_MS)
        .unwrap_or_else(|_| unreachable!());
    let handoff = handoff(&work, &attempt);
    let handoff_identity = crate::admit_candidate_handoff(&work, &attempt, &handoff)
        .unwrap_or_else(|_| unreachable!());
    let mut receipt = make_receipt(&work, &handoff, &handoff_identity);
    receipt.run.success = false;
    assert!(super::admit_candidate_verification(&work, &attempt, &handoff, &receipt).is_err());
    receipt.run.success = true;
    receipt.run.checks.clear();
    assert!(super::admit_candidate_verification(&work, &attempt, &handoff, &receipt).is_err());
    receipt = make_receipt(&work, &handoff, &handoff_identity);
    receipt
        .run
        .checks
        .first_mut()
        .unwrap_or_else(|| unreachable!())
        .outcome = "fail".to_string();
    assert!(super::admit_candidate_verification(&work, &attempt, &handoff, &receipt).is_err());
    let mut wrong = make_receipt(&work, &handoff, &handoff_identity);
    wrong.run.revision = "b".repeat(40);
    assert!(super::admit_candidate_verification(&work, &attempt, &handoff, &wrong).is_err());
    let mut missing_artifact = make_receipt(&work, &handoff, &handoff_identity);
    missing_artifact
        .run
        .checks
        .first_mut()
        .ok_or("verification check missing")?
        .artifact_digest = None;
    assert!(
        super::admit_candidate_verification(&work, &attempt, &handoff, &missing_artifact).is_err()
    );
    let mut duplicate = make_receipt(&work, &handoff, &handoff_identity);
    duplicate.run.checks.push(
        duplicate
            .run
            .checks
            .first()
            .ok_or("verification check missing")?
            .clone(),
    );
    assert!(super::admit_candidate_verification(&work, &attempt, &handoff, &duplicate).is_err());
    Ok(())
}
