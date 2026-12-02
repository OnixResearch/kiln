//! Shared fixtures for stacked publication tests.

use alloc::string::ToString;

pub(super) const BASE: char = '1';
pub(super) const LOWER: char = 'a';
pub(super) const LOWER_TREE: char = 'b';
pub(super) const TOP: char = 'c';
pub(super) const TOP_TREE: char = 'd';

fn reference(kind: &str, character: char) -> crate::types::ExternalRef {
    crate::types::ExternalRef::new("git", kind, &character.to_string().repeat(40))
        .unwrap_or_else(|_| unreachable!())
}

pub(super) fn commit(character: char) -> crate::types::ExternalRef {
    reference("commit", character)
}

pub(super) fn tree(character: char) -> crate::types::ExternalRef {
    reference("tree", character)
}

pub(super) fn content(character: char) -> crate::types::ContentId {
    crate::types::ContentId::from_blake3_hex(character.to_string().repeat(64))
        .unwrap_or_else(|_| unreachable!())
}

pub(super) fn github(kind: &str, number: u64) -> crate::types::ExternalRef {
    crate::types::ExternalRef::new("github", kind, &alloc::format!("onix/kiln#{number}"))
        .unwrap_or_else(|_| unreachable!())
}

pub(super) fn code(
    result: crate::types::CoreResult<crate::types::ContentId>,
) -> Option<alloc::string::String> {
    result.err().map(|diagnostic| diagnostic.code)
}

fn work() -> crate::ImplementationWork {
    crate::ImplementationWork {
        schema: crate::IMPLEMENTATION_WORK_SCHEMA.to_string(),
        revision: 1,
        actor: "operator".to_string(),
        repository: "onix/kiln".to_string(),
        project: "kiln".to_string(),
        base: Some(commit(BASE)),
        title: "Stacked work".to_string(),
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
            source: crate::types::ExternalRef::new("github", "issue", "onix/kiln#89")
                .unwrap_or_else(|_| unreachable!()),
            native_id: "onix/kiln#89".to_string(),
            version: content('1'),
        }],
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
        candidate: commit(TOP),
        tree: tree(TOP_TREE),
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

fn run(work: &crate::ImplementationWork, revision: char) -> kiln_ci_core::ci_facts::CiFact {
    kiln_ci_core::ci_facts::CiFact {
        project: work.project.clone(),
        repository: work.repository.clone(),
        revision: revision.to_string().repeat(40),
        run_id: alloc::format!("run-{revision}"),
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
    }
}

fn attempt(
    work: &crate::ImplementationWork,
    verification: Option<crate::CandidateVerification>,
) -> crate::ImplementationAttempt {
    let handoff = handoff(work);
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

pub(super) struct Fixture {
    pub(super) work: crate::ImplementationWork,
    pub(super) attempt: crate::ImplementationAttempt,
    pub(super) handoff: crate::CandidateHandoff,
    pub(super) verification: crate::CandidateVerification,
    pub(super) lower: alloc::vec::Vec<super::super::LayerVerification>,
    pub(super) plan: super::super::StackPlan,
}

impl Fixture {
    pub(super) fn new() -> Self {
        let work = work();
        let handoff = handoff(&work);
        let handoff_identity =
            crate::admit_candidate_handoff(&work, &attempt(&work, None), &handoff)
                .unwrap_or_else(|_| unreachable!());
        let verification = make_verification(&work, &handoff, &handoff_identity);
        let attempt = attempt(&work, Some(verification.clone()));
        let lower = make_lower(&work, &handoff, handoff_identity);
        let plan = make_plan(&work, &attempt, &handoff, &verification, &lower);
        Self {
            work,
            attempt,
            handoff,
            verification,
            lower: alloc::vec![lower],
            plan,
        }
    }

    pub(super) fn admit(&self) -> crate::types::CoreResult<crate::types::ContentId> {
        super::super::admit_stack_plan(super::super::StackPlanInput {
            work: &self.work,
            attempt: &self.attempt,
            handoff: &self.handoff,
            verification: &self.verification,
            layer_verifications: &self.lower,
            plan: &self.plan,
        })
    }

    pub(super) fn publication(&self) -> super::super::StackPublication {
        super::super::StackPublication {
            schema: super::super::STACK_PUBLICATION_SCHEMA.to_string(),
            stack: super::super::stack_identity(&self.plan).unwrap_or_else(|_| unreachable!()),
            provider_stack: github("stack", 42),
            pull_requests: alloc::vec![github("pull_request", 101), github("pull_request", 102)],
        }
    }
}

fn make_verification(
    work: &crate::ImplementationWork,
    handoff: &crate::CandidateHandoff,
    handoff_identity: &crate::types::ContentId,
) -> crate::CandidateVerification {
    crate::CandidateVerification {
        schema: crate::VERIFICATION_SCHEMA.to_string(),
        handoff: handoff_identity.clone(),
        work_identity: handoff.work_identity.clone(),
        work_revision: handoff.work_revision,
        attempt: handoff.attempt_identity.clone(),
        fence: handoff.fence,
        candidate: handoff.candidate.clone(),
        tree: handoff.tree.clone(),
        base: handoff.base.clone(),
        verification_profile: work.verification_profile.clone(),
        run: run(work, TOP),
    }
}

fn make_lower(
    work: &crate::ImplementationWork,
    handoff: &crate::CandidateHandoff,
    handoff_identity: crate::types::ContentId,
) -> super::super::LayerVerification {
    super::super::LayerVerification {
        schema: super::super::LAYER_VERIFICATION_SCHEMA.to_string(),
        handoff: handoff_identity,
        work_identity: handoff.work_identity.clone(),
        work_revision: handoff.work_revision,
        attempt: handoff.attempt_identity.clone(),
        fence: handoff.fence,
        position: 1,
        candidate: commit(LOWER),
        tree: tree(LOWER_TREE),
        parent: commit(BASE),
        verification_profile: work.verification_profile.clone(),
        run: run(work, LOWER),
    }
}

fn make_plan(
    work: &crate::ImplementationWork,
    attempt: &crate::ImplementationAttempt,
    handoff: &crate::CandidateHandoff,
    verification: &crate::CandidateVerification,
    lower: &super::super::LayerVerification,
) -> super::super::StackPlan {
    let lower_identity = super::super::admit_layer_verification(work, attempt, handoff, lower)
        .unwrap_or_else(|error| unreachable!("{error:?}"));
    let top_identity = crate::admit_candidate_verification(work, attempt, handoff, verification)
        .unwrap_or_else(|_| unreachable!());
    let work_identity = work.identity().unwrap_or_else(|_| unreachable!());
    let bottom_branch = super::super::layer_branch(&work_identity, &attempt.identity, 1);
    super::super::StackPlan {
        schema: super::super::STACK_SCHEMA.to_string(),
        work_identity: work_identity.clone(),
        work_revision: work.revision,
        attempt: attempt.identity.clone(),
        fence: attempt.fence,
        handoff: lower.handoff.clone(),
        verification: top_identity.clone(),
        repository: work.repository.clone(),
        base: commit(BASE),
        trunk_branch: "main".to_string(),
        layers: alloc::vec![
            super::super::StackLayerPlan {
                position: 1,
                candidate: commit(LOWER),
                tree: tree(LOWER_TREE),
                parent: commit(BASE),
                verification: lower_identity,
                branch: bottom_branch.clone(),
                base_branch: "main".to_string(),
                title: "Add the shared types".to_string(),
                body: "Bottom layer".to_string(),
            },
            super::super::StackLayerPlan {
                position: 2,
                candidate: commit(TOP),
                tree: tree(TOP_TREE),
                parent: commit(LOWER),
                verification: top_identity,
                branch: super::super::layer_branch(&work_identity, &attempt.identity, 2),
                base_branch: bottom_branch,
                title: "Use the shared types".to_string(),
                body: "Top layer".to_string(),
            },
        ],
    }
}
