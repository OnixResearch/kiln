//! Root binding, parent-to-child derivation, and intent lineage binding tests.

use alloc::string::ToString;

fn admit_with(
    request: crate::guard::leases::RootGrantRequest,
    world: &super::harness::World,
    budget: Option<&crate::guard::leases::GrantBudget>,
) -> core::result::Result<crate::guard::leases::AdmittedGrant, crate::guard::leases::LineageError> {
    crate::guard::leases::admit_root(
        request,
        &crate::guard::leases::RootFacts {
            current: world.current(),
            budget,
        },
    )
}

fn all_ops() -> alloc::collections::BTreeSet<kiln_ci_core::authority_types::ProtectedOperation> {
    kiln_ci_core::authority_types::ProtectedOperation::ALL
        .into_iter()
        .collect()
}

#[test]
// r[verify kiln.attempt.grant_lineage.root] r[verify kiln.attempt.grant_lineage.root.scenario.refused]
fn a_root_binds_the_admitted_ceiling_to_the_current_attempt() {
    let root = super::harness::root();
    assert_eq!(root.validate(), Ok(()));
    assert_eq!(
        root.schema,
        crate::guard::leases::ATTEMPT_AUTHORITY_BINDING_SCHEMA
    );
    assert_eq!(root.lineage(), super::harness::lineage());
    assert_eq!((root.parent.clone(), root.depth), (None, 0));
    assert_eq!(root.revocation_generation, super::harness::REVOCATION);
    let world = super::harness::World::new();
    assert_eq!(
        crate::guard::leases::check_current(&root, &[], &world.current()),
        Ok(())
    );
    let budget = super::harness::root_budget();
    let mut foreign_terms = super::harness::root_terms(all_ops());
    foreign_terms.project = "other".to_string();
    foreign_terms.work = None;
    let mut project_wide = super::harness::root_request(all_ops());
    project_wide.ceiling =
        crate::guard::leases::AuthorityCeiling::new(super::harness::GENERATION, foreign_terms)
            .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        super::harness::refusal(admit_with(project_wide, &world, Some(&budget))),
        Some(crate::guard::leases::LineageRefusal::ForeignLineage),
        "a project-wide ceiling from another project cannot bind this attempt"
    );
    let mut own_terms = super::harness::root_terms(all_ops());
    own_terms.work = None;
    let mut own_project = super::harness::root_request(all_ops());
    own_project.ceiling =
        crate::guard::leases::AuthorityCeiling::new(super::harness::GENERATION, own_terms)
            .unwrap_or_else(|_| unreachable!());
    assert!(
        admit_with(own_project, &world, Some(&budget)).is_ok(),
        "a project-wide ceiling for the work's own project binds"
    );
    let mut forged = super::harness::root_request(all_ops());
    forged.ceiling.max_depth = crate::guard::leases::MAX_GRANT_DEPTH;
    assert!(matches!(
        admit_with(forged, &world, Some(&budget)),
        Err(crate::guard::leases::LineageError::Invalid(_))
    ));
}

#[test]
// r[verify kiln.attempt.grant_lineage.root.scenario.refused]
fn root_admission_refuses_stale_foreign_and_unbound_requests() {
    let world = super::harness::World::new();
    let budget = super::harness::root_budget();
    let mut moved = super::harness::World::new();
    moved.authority_generation = super::harness::GENERATION + 1;
    let mut expired = super::harness::World::new();
    expired.now_s = super::harness::ROOT_NOT_AFTER;
    let mut other_work = super::harness::World::new();
    other_work.attempt.work = super::harness::id('2');
    let mut other_project = super::harness::World::new();
    other_project.attempt.project = "other".to_string();
    let mut other_budget = super::harness::root_budget();
    other_budget.account = super::harness::id('f');
    let cases: [(
        &str,
        crate::guard::leases::LineageRefusal,
        &super::harness::World,
        Option<&crate::guard::leases::GrantBudget>,
    ); 6] = [
        (
            "moved generation",
            crate::guard::leases::LineageRefusal::StaleGeneration,
            &moved,
            Some(&budget),
        ),
        (
            "expired ceiling",
            crate::guard::leases::LineageRefusal::OutlivesParent,
            &expired,
            Some(&budget),
        ),
        (
            "ceiling for other work",
            crate::guard::leases::LineageRefusal::ForeignLineage,
            &other_work,
            Some(&budget),
        ),
        (
            "ceiling for another project",
            crate::guard::leases::LineageRefusal::ForeignLineage,
            &other_project,
            Some(&budget),
        ),
        (
            "no reservation",
            crate::guard::leases::LineageRefusal::BudgetUnbound,
            &world,
            None,
        ),
        (
            "other reservation",
            crate::guard::leases::LineageRefusal::BudgetUnbound,
            &world,
            Some(&other_budget),
        ),
    ];
    for (name, expected, current_world, current_budget) in cases {
        assert_eq!(
            super::harness::refusal(admit_with(
                super::harness::root_request(all_ops()),
                current_world,
                current_budget
            )),
            Some(expected),
            "{name}"
        );
    }
}

#[test]
// r[verify kiln.attempt.grant_lineage.attenuation.scenario.permitted]
fn an_admitted_parent_derives_a_permitted_child_and_grandchild() {
    let case = super::harness::Case::from_root();
    let root = case.parent.clone();
    let child = super::harness::issue(&case, 2);
    assert_eq!(child.validate(), Ok(()));
    assert_eq!(child.parent.as_ref(), Some(&root.identity));
    assert_eq!(child.depth, 1);
    assert_eq!(child.lineage(), root.lineage());
    assert_eq!(child.root_policy_ref, root.root_policy_ref);
    assert_eq!(child.ceiling.generation, root.ceiling.generation);
    assert_eq!(child.holder, super::harness::WORKER);
    assert!(root.ceiling.covers(&child.ceiling));
    assert_eq!(
        crate::guard::leases::check_current(
            &child,
            core::slice::from_ref(&root),
            &case.world.current()
        ),
        Ok(())
    );

    let mut shared = super::harness::Case::from_root();
    shared.request.budget = super::harness::root_budget();
    shared.budget = Some(super::harness::root_budget());
    assert!(shared.run().is_ok(), "shared-parent charging admits");

    let grand_case = super::harness::Case::from_child();
    let grandchild = super::harness::issue(&grand_case, 3);
    assert_eq!(grandchild.depth, 2);
    assert_eq!(grandchild.ceiling.max_depth, 0);
    assert_eq!(
        crate::guard::leases::check_current(
            &grandchild,
            &[root, grand_case.parent.clone()],
            &grand_case.world.current()
        ),
        Ok(())
    );
}

#[test]
// r[verify kiln.attempt.grant_lineage.issuance]
fn an_intent_binds_only_its_exact_attempt_lineage() {
    let grant = super::harness::Case::from_root()
        .run()
        .unwrap_or_else(|_| unreachable!());
    assert!(grant.binds(&super::harness::lineage()));
    type Flip = fn(&mut crate::guard::leases::AttemptLineage);
    let flips: [(&str, Flip); 6] = [
        ("campaign revision", |l| {
            l.campaign_revision = Some(super::harness::id('d'));
        }),
        ("project", |l| l.project = "other".to_string()),
        ("work", |l| l.work = super::harness::id('2')),
        ("work version", |l| l.work_version += 1),
        ("attempt", |l| l.attempt = super::harness::id('f')),
        ("fence", |l| l.fence += 1),
    ];
    for (name, flip) in flips {
        let mut other = super::harness::lineage();
        flip(&mut other);
        assert!(!grant.binds(&other), "{name}");
    }
}
