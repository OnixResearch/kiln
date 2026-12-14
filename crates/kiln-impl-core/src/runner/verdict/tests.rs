use alloc::string::ToString;

use crate::test_support::content_id as content;

fn work() -> crate::ImplementationWork {
    crate::test_support::sample_work("Verification work", "onix/kiln#46", "crates", None)
}

fn handoff(
    work: &crate::ImplementationWork,
    attempt: &crate::ImplementationAttempt,
) -> crate::CandidateHandoff {
    crate::test_support::sample_handoff(
        work,
        attempt.identity.clone(),
        attempt.fence,
        crate::types::ExternalRef::new("git", "commit", "candidate")
            .unwrap_or_else(|_| unreachable!()),
        crate::types::ExternalRef::new("git", "tree", "tree").unwrap_or_else(|_| unreachable!()),
        "crates/src/lib.rs",
    )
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
    let (mut ledger, attempt) = crate::test_support::executing_attempt(work);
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

#[test]
fn artifact_digest_enforces_canonical_lowercase_blake3_hex() -> Result<(), &'static str> {
    assert!(super::hex(&"a".repeat(64)));
    assert!(super::hex(&"0123456789abcdef".repeat(4)));
    assert!(!super::hex(&"A".repeat(64)));
    assert!(!super::hex(&alloc::format!("{}A", "a".repeat(63))));
    assert!(!super::hex(&"a".repeat(63)));
    assert!(!super::hex(&"a".repeat(65)));

    let work = work();
    let mut ledger = crate::AttemptLedger::default();
    let attempt = ledger
        .claim(&work, 0, crate::DEFAULT_LEASE_MS)
        .unwrap_or_else(|_| unreachable!());
    let handoff = handoff(&work, &attempt);
    let handoff_identity = crate::admit_candidate_handoff(&work, &attempt, &handoff)
        .unwrap_or_else(|_| unreachable!());
    let mut uppercase_digest = make_receipt(&work, &handoff, &handoff_identity);
    uppercase_digest
        .run
        .checks
        .first_mut()
        .ok_or("verification check missing")?
        .artifact_digest = Some("A".repeat(64));
    assert!(
        super::admit_candidate_verification(&work, &attempt, &handoff, &uppercase_digest).is_err()
    );
    Ok(())
}
