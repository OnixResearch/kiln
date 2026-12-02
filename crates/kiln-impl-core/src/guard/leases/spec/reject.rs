//! Negative fixtures covering foreign-lineage, budget, stale-generation, and malformed refusals.

use alloc::string::ToString;

pub(super) fn foreign_lineage_cases() -> [super::denials::RefusalCase; 6] {
    let from_root = super::harness::Case::from_root;
    [
        (
            "other work",
            from_root,
            |c| c.world.attempt.work = super::harness::id('2'),
            crate::guard::leases::LineageRefusal::ForeignLineage,
        ),
        (
            "other version",
            from_root,
            |c| c.world.attempt.work_version = 3,
            crate::guard::leases::LineageRefusal::ForeignLineage,
        ),
        (
            "other attempt",
            from_root,
            |c| c.world.attempt.attempt = super::harness::id('f'),
            crate::guard::leases::LineageRefusal::ForeignLineage,
        ),
        (
            "other campaign",
            from_root,
            |c| c.world.attempt.campaign_revision = None,
            crate::guard::leases::LineageRefusal::ForeignLineage,
        ),
        (
            "holder is not the delegator",
            from_root,
            |c| c.delegator = super::harness::WORKER.to_string(),
            crate::guard::leases::LineageRefusal::ForeignLineage,
        ),
        (
            "copied parent",
            from_root,
            |c| {
                c.parent
                    .ceiling
                    .operations
                    .remove(&kiln_ci_core::authority_types::ProtectedOperation::LifecycleComplete);
            },
            crate::guard::leases::LineageRefusal::ForeignLineage,
        ),
    ]
}

pub(super) fn budget_unbound_cases() -> [super::denials::RefusalCase; 5] {
    let from_root = super::harness::Case::from_root;
    let from_child = super::harness::Case::from_child;
    [
        (
            "missing ancestors",
            from_child,
            |c| c.ancestors.clear(),
            crate::guard::leases::LineageRefusal::ForeignLineage,
        ),
        (
            "child for other work",
            from_root,
            |c| c.request.terms.work = Some(super::harness::id('2')),
            crate::guard::leases::LineageRefusal::ForeignLineage,
        ),
        (
            "no reservation",
            from_root,
            |c| c.budget = None,
            crate::guard::leases::LineageRefusal::BudgetUnbound,
        ),
        (
            "reservation differs from owner",
            from_root,
            |c| c.request.budget.account = super::harness::id('f'),
            crate::guard::leases::LineageRefusal::BudgetUnbound,
        ),
        (
            "unrelated account",
            from_root,
            |c| {
                c.request.budget.parent_budget_identity = super::harness::id('f');
                c.budget = Some(c.request.budget.clone());
            },
            crate::guard::leases::LineageRefusal::BudgetUnbound,
        ),
    ]
}

pub(super) fn stale_generation_cases() -> [super::denials::RefusalCase; 5] {
    let from_root = super::harness::Case::from_root;
    let from_child = super::harness::Case::from_child;
    [
        (
            "moved authority generation",
            from_root,
            |c| c.world.authority_generation = super::harness::GENERATION + 1,
            crate::guard::leases::LineageRefusal::StaleGeneration,
        ),
        (
            "older revocation view",
            from_root,
            |c| c.world.revocation_generation = super::harness::REVOCATION - 1,
            crate::guard::leases::LineageRefusal::StaleGeneration,
        ),
        (
            "revoked parent",
            from_root,
            |c| {
                c.world.revoked.insert(super::harness::proof_ref(1));
            },
            crate::guard::leases::LineageRefusal::StaleGeneration,
        ),
        (
            "revoked root under child",
            from_child,
            |c| {
                c.world.revoked.insert(super::harness::proof_ref(1));
            },
            crate::guard::leases::LineageRefusal::StaleGeneration,
        ),
        (
            "predecessor fence",
            from_root,
            |c| c.world.attempt.fence = 8,
            crate::guard::leases::LineageRefusal::StaleGeneration,
        ),
    ]
}

pub(super) fn fence_and_project_cases() -> [super::denials::RefusalCase; 5] {
    let from_root = super::harness::Case::from_root;
    let from_child = super::harness::Case::from_child;
    [
        (
            "delayed predecessor",
            from_child,
            |c| c.world.attempt.fence = 6,
            crate::guard::leases::LineageRefusal::StaleGeneration,
        ),
        (
            "successor attempt with a new fence",
            from_root,
            |c| {
                c.world.attempt.attempt = super::harness::id('f');
                c.world.attempt.fence = 8;
            },
            crate::guard::leases::LineageRefusal::StaleGeneration,
        ),
        (
            "successor attempt under a child",
            from_child,
            |c| {
                c.world.attempt.attempt = super::harness::id('f');
                c.world.attempt.fence = 8;
            },
            crate::guard::leases::LineageRefusal::StaleGeneration,
        ),
        (
            "other work with a new fence",
            from_root,
            |c| {
                c.world.attempt.work = super::harness::id('2');
                c.world.attempt.attempt = super::harness::id('f');
                c.world.attempt.fence = 8;
            },
            crate::guard::leases::LineageRefusal::ForeignLineage,
        ),
        (
            "attempt in another project",
            from_child,
            |c| c.world.attempt.project = "other".to_string(),
            crate::guard::leases::LineageRefusal::ForeignLineage,
        ),
    ]
}

pub(super) fn assert_malformed_child_requests() {
    let mut malformed = super::harness::Case::from_root();
    malformed.request.holder = " padded".to_string();
    assert!(matches!(
        malformed.run(),
        Err(crate::guard::leases::LineageError::Invalid(_))
    ));
    let mut empty = super::harness::Case::from_root();
    empty.request.terms.operations.clear();
    assert!(matches!(
        empty.run(),
        Err(crate::guard::leases::LineageError::Invalid(_))
    ));
    let mut stale_request = super::harness::Case::from_root();
    stale_request.request.terms.not_after_s = super::harness::NOW;
    assert!(matches!(
        stale_request.run(),
        Err(crate::guard::leases::LineageError::Invalid(_))
    ));
}
