//! Negative fixtures covering resource, operation, audience, lifetime, depth, and role refusals.

use alloc::string::ToString;

pub(super) type Change = fn(&mut super::harness::Case);
/// Name, base case, one-input change and the refusal it must produce.
pub(super) type RefusalCase = (
    &'static str,
    fn() -> super::harness::Case,
    Change,
    crate::guard::leases::LineageRefusal,
);

fn resource_and_audience_cases() -> [RefusalCase; 5] {
    let from_root = super::harness::Case::from_root;
    let from_child = super::harness::Case::from_child;
    [
        (
            "other project",
            from_root,
            |c| c.request.terms.project = "other".to_string(),
            crate::guard::leases::LineageRefusal::WidenResource,
        ),
        (
            "project-wide work",
            from_root,
            |c| c.request.terms.work = None,
            crate::guard::leases::LineageRefusal::WidenResource,
        ),
        (
            "new disclosure route",
            from_root,
            |c| {
                c.request
                    .terms
                    .disclosure_routes
                    .insert("secret-view".to_string());
            },
            crate::guard::leases::LineageRefusal::WidenResource,
        ),
        (
            "extra operation",
            from_child,
            |c| {
                c.request
                    .terms
                    .operations
                    .insert(kiln_ci_core::authority_types::ProtectedOperation::AttemptCancel);
            },
            crate::guard::leases::LineageRefusal::WidenOperation,
        ),
        (
            "other audience",
            from_root,
            |c| c.request.terms.audience = "did:web:other".to_string(),
            crate::guard::leases::LineageRefusal::WidenAudience,
        ),
    ]
}

fn lifetime_and_depth_cases() -> [RefusalCase; 5] {
    let from_root = super::harness::Case::from_root;
    let from_child = super::harness::Case::from_child;
    [
        (
            "outlives parent",
            from_root,
            |c| c.request.terms.not_after_s = super::harness::ROOT_NOT_AFTER + 1,
            crate::guard::leases::LineageRefusal::OutlivesParent,
        ),
        (
            "expired parent",
            from_child,
            |c| c.world.now_s = super::harness::CHILD_NOT_AFTER,
            crate::guard::leases::LineageRefusal::OutlivesParent,
        ),
        (
            "expired root",
            from_child,
            |c| c.world.now_s = super::harness::ROOT_NOT_AFTER,
            crate::guard::leases::LineageRefusal::OutlivesParent,
        ),
        (
            "equal depth",
            from_root,
            |c| c.request.terms.max_depth = super::harness::ROOT_DEPTH,
            crate::guard::leases::LineageRefusal::DepthExceeded,
        ),
        (
            "chain over bound",
            from_root,
            |c| {
                c.ancestors =
                    alloc::vec![super::harness::root(); crate::guard::leases::MAX_GRANT_LINEAGE];
            },
            crate::guard::leases::LineageRefusal::DepthExceeded,
        ),
    ]
}

fn delegation_cases() -> [RefusalCase; 4] {
    let from_root = super::harness::Case::from_root;
    let from_child = super::harness::Case::from_child;
    [
        (
            "no delegate permission",
            from_root,
            |c| c.delegate_permitted = false,
            crate::guard::leases::LineageRefusal::DelegationNotPermitted,
        ),
        (
            "leaf parent",
            from_child,
            |c| {
                let leaf = super::harness::issue(c, 3);
                c.ancestors.push(c.parent.clone());
                c.parent = leaf;
                c.delegator = super::harness::HELPER.to_string();
            },
            crate::guard::leases::LineageRefusal::DelegationNotPermitted,
        ),
        (
            "coding to verification",
            from_child,
            |c| {
                c.request.terms.operations = super::harness::operations(&[
                    kiln_ci_core::authority_types::ProtectedOperation::VerificationAdmit,
                ]);
            },
            crate::guard::leases::LineageRefusal::RoleEscalation,
        ),
        (
            "coding to publication",
            from_child,
            |c| {
                c.request.terms.operations = super::harness::operations(&[
                    kiln_ci_core::authority_types::ProtectedOperation::PublicationPublish,
                ]);
            },
            crate::guard::leases::LineageRefusal::RoleEscalation,
        ),
    ]
}

fn role_escalation_cases() -> [RefusalCase; 3] {
    let from_root = super::harness::Case::from_root;
    let from_child = super::harness::Case::from_child;
    [
        (
            "coding to lifecycle",
            from_child,
            |c| {
                c.request.terms.operations = super::harness::operations(&[
                    kiln_ci_core::authority_types::ProtectedOperation::LifecycleComplete,
                ]);
            },
            crate::guard::leases::LineageRefusal::RoleEscalation,
        ),
        (
            "mixed roles",
            from_root,
            |c| {
                c.request
                    .terms
                    .operations
                    .insert(kiln_ci_core::authority_types::ProtectedOperation::IntegrationLand);
            },
            crate::guard::leases::LineageRefusal::RoleEscalation,
        ),
        (
            "verification to publication",
            from_root,
            |c| {
                c.request.terms.operations = super::harness::operations(&[
                    kiln_ci_core::authority_types::ProtectedOperation::VerificationAdmit,
                ]);
                let verifier = super::harness::issue(c, 4);
                c.ancestors = alloc::vec![c.parent.clone()];
                c.parent = verifier;
                c.delegator = super::harness::WORKER.to_string();
                c.request.terms.operations = super::harness::operations(&[
                    kiln_ci_core::authority_types::ProtectedOperation::PublicationPublish,
                ]);
                c.request.terms.max_depth = 0;
            },
            crate::guard::leases::LineageRefusal::RoleEscalation,
        ),
    ]
}

#[test]
// r[verify kiln.attempt.grant_lineage.attenuation] r[verify kiln.attempt.grant_lineage.attenuation.scenario.refused] r[verify kiln.attempt.grant_lineage.foreign.scenario.refused] r[verify kiln.attempt.grant_lineage.budget.scenario.refused]
fn every_lineage_refusal_has_a_negative_fixture() {
    let mut covered = alloc::collections::BTreeSet::new();
    let groups: [&[RefusalCase]; 8] = [
        &resource_and_audience_cases(),
        &lifetime_and_depth_cases(),
        &delegation_cases(),
        &role_escalation_cases(),
        &super::reject::foreign_lineage_cases(),
        &super::reject::budget_unbound_cases(),
        &super::reject::stale_generation_cases(),
        &super::reject::fence_and_project_cases(),
    ];
    for group in groups {
        for (name, base, change, expected) in group {
            let admitted = base();
            assert!(admitted.run().is_ok(), "{name}: base case admits");
            let mut case = base();
            change(&mut case);
            assert_eq!(
                super::harness::refusal(case.run()),
                Some(*expected),
                "{name}"
            );
            covered.insert(expected.as_str());
        }
    }
    let all: alloc::collections::BTreeSet<&str> = crate::guard::leases::LineageRefusal::ALL
        .iter()
        .map(|item| item.as_str())
        .collect();
    assert_eq!(covered, all, "every refusal variant has a negative fixture");
    super::reject::assert_malformed_child_requests();
}
