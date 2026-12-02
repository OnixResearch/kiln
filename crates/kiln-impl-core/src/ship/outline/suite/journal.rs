//! Opt-in work ledger eligibility integration tests for plan review.

use alloc::string::ToString;

fn alias(native_id: &str) -> crate::SourceRef {
    crate::SourceRef {
        kind: crate::WorkSourceKind::GitHubIssue,
        source: crate::types::ExternalRef::new("github", "issue", native_id)
            .unwrap_or_else(|_| unreachable!()),
        native_id: native_id.to_string(),
        version: super::fixtures::content('1'),
    }
}

fn make_work(outcome: &str, revision: u64) -> crate::ImplementationWork {
    crate::ImplementationWork {
        schema: crate::IMPLEMENTATION_WORK_SCHEMA.to_string(),
        revision,
        actor: "operator".to_string(),
        repository: super::fixtures::REPOSITORY.to_string(),
        project: "kiln".to_string(),
        base: None,
        title: "Review the plan first".to_string(),
        requested_outcome: outcome.to_string(),
        acceptance: alloc::vec![crate::AcceptanceObligation {
            id: "accepted".to_string(),
            statement: "the reviewed plan is implemented".to_string(),
        }],
        dependencies: alloc::vec::Vec::new(),
        permitted_paths: alloc::vec!["crates/kiln-core".to_string()],
        permitted_effects: alloc::collections::BTreeSet::from(["write_source".to_string()]),
        verification_profile: super::fixtures::content('9'),
        budget: crate::WorkBudget {
            attempts: 2,
            minutes_per_attempt: 60,
        },
        terminal_policy: crate::TerminalPolicy::VerifiedPullRequest,
        priority: 10,
        aliases: alloc::vec![alias("93")],
    }
}

fn make_ledger(work: &crate::ImplementationWork) -> crate::WorkLedger {
    let mut ledger = crate::WorkLedger::default();
    let enrollment = crate::Enrollment {
        repositories: alloc::collections::BTreeSet::from([super::fixtures::REPOSITORY.to_string()]),
        actors: alloc::collections::BTreeSet::from(["operator".to_string()]),
    };
    ledger
        .admit(work, None, &enrollment)
        .unwrap_or_else(|error| unreachable!("{error:?}"));
    ledger
}

fn make_policy(repository: &str) -> super::super::PlanReviewCommand {
    super::super::PlanReviewCommand::Configure {
        policy: Some(super::super::PlanReviewPolicy {
            schema: super::super::PLAN_REVIEW_POLICY_SCHEMA.to_string(),
            repositories: alloc::collections::BTreeSet::from([repository.to_string()]),
            reviewers: super::fixtures::reviewers(),
        }),
    }
}

fn eligibility(
    ledger: &crate::WorkLedger,
    work: &crate::ImplementationWork,
) -> Option<crate::Eligibility> {
    ledger.eligibility_of(&work.canonical_key().unwrap_or_else(|_| unreachable!()))
}

// r[verify kiln.implementation.plan_review.scenario.default]
#[test]
fn admission_and_the_stored_ledger_are_unchanged_without_a_selecting_policy() {
    let current = make_work("Implement plan review", 1);
    let mut ledger = make_ledger(&current);
    let stored = serde_json::to_string(&ledger).unwrap_or_else(|_| unreachable!());
    assert!(!stored.contains("\"plan_review\""), "{stored}");
    assert!(!stored.contains("\"plan_threads\""), "{stored}");
    assert_eq!(
        eligibility(&ledger, &current),
        Some(crate::Eligibility::Ready)
    );
    let identity = current.identity().unwrap_or_else(|_| unreachable!());
    let proposal = super::super::PlanReviewCommand::Propose {
        plan: super::fixtures::make_plan(&identity, 1, None, &super::fixtures::FIRST),
    };
    assert_eq!(
        super::fixtures::code(ledger.apply_plan_review(&proposal)),
        "implementation_plan_review_disabled"
    );
    ledger
        .apply_plan_review(&make_policy("onix/other"))
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        eligibility(&ledger, &current),
        Some(crate::Eligibility::Ready)
    );
    assert_eq!(ledger.ranked().len(), 1);
    assert_eq!(
        super::fixtures::code(ledger.apply_plan_review(&proposal)),
        "implementation_plan_work"
    );
    ledger
        .apply_plan_review(&super::super::PlanReviewCommand::Configure { policy: None })
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        serde_json::to_string(&ledger).unwrap_or_else(|_| unreachable!()),
        stored
    );
    let mut invalid = make_policy(super::fixtures::REPOSITORY);
    if let super::super::PlanReviewCommand::Configure {
        policy: Some(policy),
    } = &mut invalid
    {
        policy.reviewers.clear();
    }
    assert_eq!(
        super::fixtures::code(ledger.apply_plan_review(&invalid)),
        "implementation_plan_policy"
    );
}

fn assert_new_work_version_reblocks(
    ledger: &mut crate::WorkLedger,
    previous_identity: &crate::types::ContentId,
    blocked: &Option<crate::Eligibility>,
) {
    let next = make_work("Implement plan review with feedback", 2);
    let enrollment = crate::Enrollment {
        repositories: alloc::collections::BTreeSet::from([super::fixtures::REPOSITORY.to_string()]),
        actors: alloc::collections::BTreeSet::from(["operator".to_string()]),
    };
    ledger
        .admit(&next, None, &enrollment)
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(&eligibility(ledger, &next), blocked);
    assert_eq!(
        super::fixtures::code(ledger.apply_plan_review(
            &super::super::PlanReviewCommand::Propose {
                plan: super::fixtures::make_plan(
                    previous_identity,
                    2,
                    None,
                    &super::fixtures::FIRST,
                ),
            }
        )),
        "implementation_plan_work"
    );
}

// r[verify kiln.implementation.plan_review] r[verify kiln.implementation.plan_review.scenario.blocked]
#[test]
fn selected_work_waits_for_an_accepted_plan_of_its_exact_version() {
    let current = make_work("Implement plan review", 1);
    let identity = current.identity().unwrap_or_else(|_| unreachable!());
    let mut ledger = make_ledger(&current);
    ledger
        .apply_plan_review(&make_policy(super::fixtures::REPOSITORY))
        .unwrap_or_else(|_| unreachable!());
    let blocked = Some(crate::Eligibility::Blocked {
        reasons: alloc::vec![crate::BlockReason::PlanNotAccepted],
    });
    assert_eq!(eligibility(&ledger, &current), blocked);
    assert!(ledger.ranked().is_empty());
    let first = super::fixtures::make_plan(&identity, 1, None, &super::fixtures::FIRST);
    let pinned =
        match ledger.apply_plan_review(&super::super::PlanReviewCommand::Propose { plan: first }) {
            Ok(super::super::PlanReviewResult::Proposed { plan }) => plan,
            other => unreachable!("{other:?}"),
        };
    assert_eq!(eligibility(&ledger, &current), blocked);
    let mut by_author = super::fixtures::decision(&pinned, super::super::PlanVerdict::Accepted);
    by_author.reviewer = super::fixtures::AUTHOR.to_string();
    let before = ledger.clone();
    assert_eq!(
        super::fixtures::code(
            ledger.apply_plan_review(&super::super::PlanReviewCommand::Decide {
                work: identity.clone(),
                decision: by_author,
            })
        ),
        "implementation_plan_reviewer"
    );
    assert_eq!(ledger, before);
    assert_eq!(
        ledger.apply_plan_review(&super::super::PlanReviewCommand::Decide {
            work: identity.clone(),
            decision: super::fixtures::decision(&pinned, super::super::PlanVerdict::Accepted),
        }),
        Ok(super::super::PlanReviewResult::Reviewed {
            gate: super::super::PlanGate::Accepted {
                plan: pinned.clone()
            },
        })
    );
    assert_eq!(
        eligibility(&ledger, &current),
        Some(crate::Eligibility::Ready)
    );
    assert_eq!(ledger.ranked().len(), 1);
    assert_eq!(
        ledger
            .plan_feedback(&identity)
            .map(|feedback| feedback.gate),
        Ok(super::super::PlanGate::Accepted { plan: pinned })
    );
    // A new version of the same work needs its own accepted plan.
    assert_new_work_version_reblocks(&mut ledger, &identity, &blocked);
}
