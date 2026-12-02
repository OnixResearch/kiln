//! Child concurrency cap and redacted explanation tests.

use alloc::string::ToString;

fn concurrency_root(
    attempt: &crate::guard::leases::AttemptLineage,
    revoked: &alloc::collections::BTreeSet<
        [u8; kiln_ci_core::authority_types::AUTHORITY_DIGEST_BYTES],
    >,
) -> crate::guard::leases::AttemptAuthorityBinding {
    let root_budget = crate::guard::leases::GrantBudget {
        parent_budget_identity: super::super::harness::id('a'),
        account: super::super::harness::id('b'),
    };
    crate::guard::leases::admit_root(
        crate::guard::leases::RootGrantRequest {
            ceiling: crate::guard::leases::AuthorityCeiling::new(
                1,
                crate::guard::leases::CeilingTerms {
                    audience: "did:web:kiln".to_string(),
                    project: "kiln".to_string(),
                    work: Some(attempt.work.clone()),
                    operations: alloc::collections::BTreeSet::from([
                        kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
                    ]),
                    not_after_s: 1_000,
                    max_depth: 2,
                    disclosure_routes: alloc::collections::BTreeSet::new(),
                },
            )
            .unwrap_or_else(|_| unreachable!()),
            root_policy_ref: "policy:kiln".to_string(),
            holder: "did:key:coordinator".to_string(),
            incarnation: None,
            budget: root_budget.clone(),
        },
        &crate::guard::leases::RootFacts {
            current: crate::guard::leases::CurrentFacts {
                now_s: 100,
                authority_generation: 1,
                revocation_generation: 0,
                revoked,
                attempt,
            },
            budget: Some(&root_budget),
        },
    )
    .unwrap_or_else(|_| unreachable!())
    .issue([1; kiln_ci_core::authority_types::AUTHORITY_DIGEST_BYTES])
    .unwrap_or_else(|_| unreachable!())
}

fn child_dispatch_request(
    work: &crate::types::ContentId,
    budget: &crate::guard::leases::GrantBudget,
) -> crate::guard::leases::ChildGrantRequest {
    crate::guard::leases::ChildGrantRequest {
        terms: crate::guard::leases::CeilingTerms {
            audience: "did:web:kiln".to_string(),
            project: "kiln".to_string(),
            work: Some(work.clone()),
            operations: alloc::collections::BTreeSet::from([
                kiln_ci_core::authority_types::ProtectedOperation::Dispatch,
            ]),
            not_after_s: 900,
            max_depth: 0,
            disclosure_routes: alloc::collections::BTreeSet::new(),
        },
        holder: "did:key:worker".to_string(),
        incarnation: None,
        budget: budget.clone(),
    }
}

fn claimed_lineage() -> crate::guard::leases::AttemptLineage {
    let mut attempts = crate::AttemptLedger::default();
    let work = super::sample_work();
    let claimed = attempts
        .claim(&work, 0, crate::DEFAULT_LEASE_MS)
        .unwrap_or_else(|_| unreachable!());
    crate::guard::leases::AttemptLineage {
        campaign_revision: None,
        project: work.project,
        work: claimed.work_identity,
        work_version: claimed.work_revision,
        attempt: claimed.identity,
        fence: claimed.fence,
    }
}

#[test]
fn child_concurrency_enforces_cap_including_unknown_slots() {
    let attempt = claimed_lineage();
    let revoked = alloc::collections::BTreeSet::new();
    let root = concurrency_root(&attempt, &revoked);
    let child_budget = crate::guard::leases::GrantBudget {
        parent_budget_identity: super::super::harness::id('b'),
        account: super::super::harness::id('c'),
    };
    let limit =
        crate::guard::leases::ChildConcurrencyLimit::new(2).unwrap_or_else(|_| unreachable!());
    let facts = crate::guard::leases::DelegationFacts {
        current: crate::guard::leases::CurrentFacts {
            now_s: 100,
            authority_generation: 1,
            revocation_generation: 0,
            revoked: &revoked,
            attempt: &attempt,
        },
        delegator: "did:key:coordinator",
        delegate_permitted: true,
        ancestors: &[],
        budget: Some(&child_budget),
    };
    let refused = crate::guard::leases::admit_child_with_concurrency(
        &root,
        child_dispatch_request(&attempt.work, &child_budget),
        &facts,
        crate::guard::leases::ChildConcurrencyState {
            active_children: 1,
            pending_children: 0,
            unknown_children: 1,
        },
        limit,
    );
    assert_eq!(
        refused,
        Err(crate::guard::leases::ChildGrantError::ConcurrencyFull)
    );
    assert!(
        crate::guard::leases::admit_child_with_concurrency(
            &root,
            child_dispatch_request(&attempt.work, &child_budget),
            &facts,
            crate::guard::leases::ChildConcurrencyState {
                active_children: 1,
                pending_children: 0,
                unknown_children: 0,
            },
            limit,
        )
        .is_ok()
    );
    assert!(crate::guard::leases::ChildConcurrencyLimit::new(0).is_err());
    assert!(
        crate::guard::leases::ChildConcurrencyLimit::new(
            crate::guard::leases::MAX_CONCURRENT_CHILDREN_PER_PARENT + 1
        )
        .is_err()
    );
}

#[test]
fn redacted_grant_explanation_rejects_paths_spaces_and_tokens() {
    let valid = crate::guard::leases::RedactedGrantExplanation {
        schema: crate::guard::leases::GRANT_ISSUANCE_EXPLANATION_SCHEMA.to_string(),
        work_version: super::super::harness::id('1'),
        attempt: Some(super::super::harness::id('2')),
        fence: Some(1),
        intent: Some(super::super::harness::id('3')),
        parent_binding: None,
        grant_ref_digest: Some(crate::guard::leases::format_grant_ref_digest(
            &[0xab; kiln_ci_core::authority_types::AUTHORITY_DIGEST_BYTES],
        )),
        depth: Some(1),
        role: Some(crate::guard::leases::GrantRole::Coding),
        authority_generation: 1,
        revocation_generation: 2,
        phase: crate::guard::leases::GrantLifecyclePhase::Revoked,
        denial_reason: Some("stale_generation".to_string()),
        active_children: 0,
        pending_children: 0,
        unknown_children: 1,
        max_concurrent_children: 4,
    };
    assert!(valid.validate().is_ok());

    for bad in [
        "/home/brittonr/secrets/coordinator.seed",
        "https://secret.example/token=xyz",
        "bearer eyJhbGciOiJFZERTQSJ9.secret",
        "../private/repo",
        "space in reason",
    ] {
        let mut invalid = valid.clone();
        invalid.denial_reason = Some(bad.to_string());
        assert!(invalid.validate().is_err(), "must reject {bad}");
    }

    let sanitized = crate::guard::leases::sanitize_redacted_denial_code(
        "authority: credential-denied (/tmp/secret.ucan)",
    );
    assert_eq!(sanitized, "credential-denied");
    assert!(!sanitized.contains("/tmp"));
    assert!(!sanitized.contains("secret.ucan"));
}
