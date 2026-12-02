//! Shared fixtures for verified-PR delivery tests.

use alloc::string::ToString;

pub(super) fn content(character: char) -> crate::types::ContentId {
    crate::types::ContentId::from_blake3_hex(character.to_string().repeat(64))
        .unwrap_or_else(|_| unreachable!())
}

pub(super) fn work() -> crate::ImplementationWork {
    crate::ImplementationWork {
        schema: crate::IMPLEMENTATION_WORK_SCHEMA.to_string(),
        revision: 1,
        actor: "operator".to_string(),
        repository: "onix/kiln".to_string(),
        project: "kiln".to_string(),
        base: Some(
            crate::types::ExternalRef::new("git", "commit", "base")
                .unwrap_or_else(|_| unreachable!()),
        ),
        title: "Publication work".to_string(),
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
            source: crate::types::ExternalRef::new("github", "issue", "onix/kiln#47")
                .unwrap_or_else(|_| unreachable!()),
            native_id: "onix/kiln#47".to_string(),
            version: content('1'),
        }],
    }
}

pub(super) fn make_attempt(work: &crate::ImplementationWork) -> crate::ImplementationAttempt {
    let handoff = handoff(work);
    let verification = verification(work, &handoff);
    crate::ImplementationAttempt {
        schema: crate::ATTEMPT_SCHEMA.to_string(),
        identity: content('a'),
        canonical_key: content('b'),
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
        workflow: Some(
            crate::types::ExternalRef::new("lattice", "run", "one")
                .unwrap_or_else(|_| unreachable!()),
        ),
        candidate: Some(handoff.candidate.clone()),
        handoff: Some(handoff),
        verification: Some(verification),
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

fn handoff(work: &crate::ImplementationWork) -> crate::CandidateHandoff {
    crate::CandidateHandoff {
        schema: crate::CANDIDATE_HANDOFF_SCHEMA.to_string(),
        work_identity: work.identity().unwrap_or_else(|_| unreachable!()),
        work_revision: work.revision,
        attempt_identity: content('a'),
        fence: 4,
        repository: work.repository.clone(),
        base: work.base.clone(),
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

fn verification(
    work: &crate::ImplementationWork,
    handoff: &crate::CandidateHandoff,
) -> crate::CandidateVerification {
    crate::CandidateVerification {
        schema: crate::VERIFICATION_SCHEMA.to_string(),
        handoff: crate::admit_candidate_handoff(work, &attempt_stub(work, handoff), handoff)
            .unwrap_or_else(|_| unreachable!()),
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

fn attempt_stub(
    work: &crate::ImplementationWork,
    handoff: &crate::CandidateHandoff,
) -> crate::ImplementationAttempt {
    crate::ImplementationAttempt {
        schema: crate::ATTEMPT_SCHEMA.to_string(),
        identity: content('a'),
        canonical_key: content('b'),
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
        workflow: None,
        candidate: Some(handoff.candidate.clone()),
        handoff: Some(handoff.clone()),
        verification: None,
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

pub(super) fn make_plan(
    work: &crate::ImplementationWork,
    attempt: &crate::ImplementationAttempt,
) -> super::super::PublicationPlan {
    let handoff = attempt.handoff.as_ref().unwrap_or_else(|| unreachable!());
    let verification = attempt
        .verification
        .as_ref()
        .unwrap_or_else(|| unreachable!());
    let work_identity = work.identity().unwrap_or_else(|_| unreachable!());
    super::super::PublicationPlan {
        schema: super::super::PUBLICATION_SCHEMA.to_string(),
        work_identity: work_identity.clone(),
        work_revision: work.revision,
        attempt: attempt.identity.clone(),
        fence: attempt.fence,
        handoff: crate::admit_candidate_handoff(work, attempt, handoff)
            .unwrap_or_else(|_| unreachable!()),
        verification: crate::admit_candidate_verification(work, attempt, handoff, verification)
            .unwrap_or_else(|_| unreachable!()),
        repository: work.repository.clone(),
        base: work.base.clone().unwrap_or_else(|| unreachable!()),
        base_branch: "main".to_string(),
        candidate: attempt.candidate.clone().unwrap_or_else(|| unreachable!()),
        tree: handoff.tree.clone(),
        branch: super::super::branch_for(&work_identity, &attempt.identity),
        title: "Implement the work".to_string(),
        body: "Exact verified candidate".to_string(),
    }
}

pub(super) fn make_integration(
    plan: &super::super::PublicationPlan,
    pull_request: &crate::types::ExternalRef,
) -> super::super::IntegrationReceipt {
    let merge_commit = crate::types::ExternalRef::new("git", "commit", &"c".repeat(40))
        .unwrap_or_else(|_| unreachable!());
    super::super::IntegrationReceipt {
        schema: super::super::INTEGRATION_SCHEMA.to_string(),
        work_identity: plan.work_identity.clone(),
        work_revision: plan.work_revision,
        attempt: plan.attempt.clone(),
        fence: plan.fence,
        handoff: plan.handoff.clone(),
        verification: plan.verification.clone(),
        candidate: plan.candidate.clone(),
        pull_request: pull_request.clone(),
        merge_commit: merge_commit.clone(),
        base_ref: plan.base_branch.clone(),
        base_head: merge_commit,
        mapping: super::super::IntegrationMapping {
            expected_base: plan.base.clone(),
            candidate_tree: plan.tree.clone(),
            landed_tree: plan.tree.clone(),
        },
    }
}
