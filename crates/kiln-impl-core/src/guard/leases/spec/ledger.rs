//! Attempt binding integration tests.

use alloc::string::ToString;

mod quota;

fn sample_work() -> crate::ImplementationWork {
    crate::ImplementationWork {
        schema: crate::IMPLEMENTATION_WORK_SCHEMA.to_string(),
        revision: 1,
        actor: "operator".to_string(),
        repository: "onix/kiln".to_string(),
        project: "kiln".to_string(),
        base: None,
        title: "Grant lineage work".to_string(),
        requested_outcome: "implement".to_string(),
        acceptance: alloc::vec![crate::AcceptanceObligation {
            id: "accepted".to_string(),
            statement: "verified".to_string(),
        }],
        dependencies: alloc::vec::Vec::new(),
        permitted_paths: alloc::vec!["crates".to_string()],
        permitted_effects: alloc::collections::BTreeSet::from(["write_source".to_string()]),
        verification_profile: super::harness::id('9'),
        budget: crate::WorkBudget {
            attempts: 2,
            minutes_per_attempt: 60,
        },
        terminal_policy: crate::TerminalPolicy::VerifiedPullRequest,
        priority: 1,
        aliases: alloc::vec![crate::SourceRef {
            kind: crate::WorkSourceKind::GitHubIssue,
            source: crate::types::ExternalRef::new("github", "issue", "onix/kiln#70")
                .unwrap_or_else(|_| unreachable!()),
            native_id: "onix/kiln#70".to_string(),
            version: super::harness::id('1'),
        }],
    }
}

fn attempt_root(
    ledger: &crate::AttemptLedger,
    attempt: &crate::types::ContentId,
    proof: u8,
) -> crate::guard::leases::AttemptAuthorityBinding {
    let claimed = ledger.get(attempt).unwrap_or_else(|| unreachable!());
    let mut world = super::harness::World::new();
    world.attempt = crate::guard::leases::AttemptLineage {
        campaign_revision: None,
        project: "kiln".to_string(),
        work: claimed.work_identity.clone(),
        work_version: claimed.work_revision,
        attempt: claimed.identity.clone(),
        fence: claimed.fence,
    };
    let mut terms = super::harness::root_terms(super::harness::operations(&super::harness::CODING));
    terms.work = Some(claimed.work_identity.clone());
    let budget = super::harness::root_budget();
    crate::guard::leases::admit_root(
        crate::guard::leases::RootGrantRequest {
            ceiling: crate::guard::leases::AuthorityCeiling::new(super::harness::GENERATION, terms)
                .unwrap_or_else(|_| unreachable!()),
            root_policy_ref: super::harness::POLICY.to_string(),
            holder: super::harness::COORDINATOR.to_string(),
            incarnation: None,
            budget: budget.clone(),
        },
        &crate::guard::leases::RootFacts {
            current: world.current(),
            budget: Some(&budget),
        },
    )
    .ok()
    .and_then(|grant| grant.issue(super::harness::proof_ref(proof)).ok())
    .unwrap_or_else(|| unreachable!())
}

fn error_code(result: crate::types::CoreResult<()>) -> Option<alloc::string::String> {
    result.err().map(|diagnostic| diagnostic.code)
}

#[test]
// r[verify kiln.attempt.grant_lineage.attempt] r[verify kiln.attempt.grant_lineage.attempt.scenario.bound]
fn the_attempt_retains_one_exact_binding_and_round_trips_without_one() {
    let work = sample_work();
    let mut ledger = crate::AttemptLedger::default();
    let attempt = ledger
        .claim(&work, 0, crate::DEFAULT_LEASE_MS)
        .unwrap_or_else(|_| unreachable!());
    let before = serde_json::to_string(&ledger).unwrap_or_else(|_| unreachable!());
    assert!(
        !before.contains("\"authority\""),
        "an unbound attempt serializes unchanged"
    );
    let reloaded: crate::AttemptLedger =
        serde_json::from_str(&before).unwrap_or_else(|_| unreachable!());
    assert_eq!(
        serde_json::to_string(&reloaded).unwrap_or_else(|_| unreachable!()),
        before
    );

    let at = 1;
    let binding = attempt_root(&ledger, &attempt.identity, 1);
    let alternative = attempt_root(&ledger, &attempt.identity, 7);
    let mut tampered = binding.clone();
    tampered.fence += 1;
    assert_eq!(
        error_code(ledger.bind_authority(&attempt.identity, tampered, at)),
        Some("authority_binding_identity".to_string()),
        "a binding that does not recompute is refused"
    );
    assert_eq!(
        error_code(ledger.bind_authority(&attempt.identity, binding.clone(), at)),
        None
    );
    assert_eq!(ledger.authority(&attempt.identity), Some(&binding));
    assert_eq!(
        error_code(ledger.bind_authority(&attempt.identity, binding.clone(), at)),
        None,
        "the same binding is idempotent"
    );
    assert_eq!(
        error_code(ledger.bind_authority(&attempt.identity, alternative, at)),
        Some("implementation_authority_rebind".to_string()),
        "an alternative proof cannot replace the bound grant"
    );

    let restored: crate::AttemptLedger =
        serde_json::from_str(&serde_json::to_string(&ledger).unwrap_or_else(|_| unreachable!()))
            .unwrap_or_else(|_| unreachable!());
    assert_eq!(restored.authority(&attempt.identity), Some(&binding));
}

#[test]
// r[verify kiln.attempt.grant_lineage.attempt] r[verify kiln.attempt.grant_lineage.attempt.scenario.bound]
fn attempt_binding_refuses_foreign_expired_cancelled_and_replaced_fences() {
    let work = sample_work();
    let mut ledger = crate::AttemptLedger::default();
    let attempt = ledger
        .claim(&work, 0, crate::DEFAULT_LEASE_MS)
        .unwrap_or_else(|_| unreachable!());
    let at = 1;
    let binding = attempt_root(&ledger, &attempt.identity, 1);

    let mut other_work = work.clone();
    other_work.title = "Other grant lineage work".to_string();
    if let Some(alias) = other_work.aliases.first_mut() {
        alias.source = crate::types::ExternalRef::new("github", "issue", "onix/kiln#71")
            .unwrap_or_else(|_| unreachable!());
        alias.native_id = "onix/kiln#71".to_string();
    }
    let other = ledger
        .claim(&other_work, 0, crate::DEFAULT_LEASE_MS)
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        error_code(ledger.bind_authority(&other.identity, binding, at)),
        Some("implementation_authority_lineage".to_string()),
        "a binding for another attempt cannot bind this one"
    );

    let other_binding = attempt_root(&ledger, &other.identity, 2);
    assert_eq!(
        error_code(ledger.bind_authority(
            &other.identity,
            other_binding.clone(),
            crate::DEFAULT_LEASE_MS
        )),
        Some("implementation_lease_expired".to_string()),
        "a lease-expired attempt binds nothing"
    );
    ledger
        .cancel(&other.identity, other.fence, 1, "operator")
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        error_code(ledger.bind_authority(&other.identity, other_binding, at)),
        Some("implementation_authority_inactive".to_string())
    );

    let short_lease = 10;
    let mut replaced = crate::AttemptLedger::default();
    let first = replaced
        .claim(&work, 0, short_lease)
        .unwrap_or_else(|_| unreachable!());
    let first_binding = attempt_root(&replaced, &first.identity, 3);
    let second = replaced
        .claim(&work, short_lease + 1, crate::DEFAULT_LEASE_MS)
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        replaced.get(&first.identity).map(|item| item.phase),
        Some(crate::AttemptPhase::Claimed)
    );
    assert_ne!(first.identity, second.identity);
    assert_eq!(
        error_code(replaced.bind_authority(&first.identity, first_binding, at)),
        Some("implementation_fence_stale".to_string()),
        "a replaced attempt binds nothing"
    );
}
