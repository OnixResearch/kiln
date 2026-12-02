//! Exhaustive attenuation property tests and resealed-link forgery tests.

use alloc::string::ToString;

/// Every operation subset as a parent ceiling against every subset as a child:
/// a child is admitted exactly when it holds one role and no operation outside
/// its parent.
#[test]
// r[verify kiln.attempt.grant_lineage.attenuation.scenario.property]
fn no_admitted_child_covers_an_operation_its_parent_lacks() {
    let subsets: alloc::vec::Vec<
        alloc::collections::BTreeSet<kiln_ci_core::authority_types::ProtectedOperation>,
    > = (1_u16..(1 << kiln_ci_core::authority_types::ProtectedOperation::ALL.len()))
        .map(|mask| {
            kiln_ci_core::authority_types::ProtectedOperation::ALL
                .iter()
                .enumerate()
                .filter(|(bit, _)| mask & (1 << bit) != 0)
                .map(|(_, operation)| *operation)
                .collect()
        })
        .collect();
    let mut admitted = 0_usize;
    for parent_operations in &subsets {
        let mut case = super::harness::Case::from_root();
        case.parent = super::harness::root_with(parent_operations.clone());
        for child_operations in &subsets {
            case.request.terms.operations = child_operations.clone();
            let roles: alloc::collections::BTreeSet<crate::guard::leases::GrantRole> =
                child_operations
                    .iter()
                    .map(|op| crate::guard::leases::GrantRole::of(*op))
                    .collect();
            let is_permitted = roles.len() == 1 && child_operations.is_subset(parent_operations);
            match case.run() {
                Ok(grant) => {
                    assert!(
                        is_permitted,
                        "{parent_operations:?} -> {child_operations:?}"
                    );
                    assert!(case.parent.ceiling.covers(&grant.ceiling));
                    admitted += 1;
                }
                Err(crate::guard::leases::LineageError::Refused(
                    crate::guard::leases::LineageRefusal::WidenOperation
                    | crate::guard::leases::LineageRefusal::RoleEscalation,
                )) => assert!(
                    !is_permitted,
                    "{parent_operations:?} -> {child_operations:?}"
                ),
                Err(other) => unreachable!("{other:?}"),
            }
        }
    }
    assert!(admitted > 0);
}

fn check_dimension_parent(
    parent: &crate::guard::leases::AttemptAuthorityBinding,
    is_project_wide: bool,
) -> usize {
    let lifetimes = [
        super::harness::CHILD_NOT_AFTER,
        super::harness::ROOT_NOT_AFTER,
        super::harness::ROOT_NOT_AFTER + 1,
    ];
    let route_sets = [
        super::harness::routes(&[]),
        super::harness::routes(&[super::harness::SOURCE_VIEW]),
        super::harness::routes(&[super::harness::SOURCE_VIEW, super::harness::CAIRN_CONTEXT]),
        super::harness::routes(&[super::harness::SOURCE_VIEW, "secret-view"]),
    ];
    let works = [Some(super::harness::id('1')), None];
    let projects = ["kiln", "other"];
    let audiences = [super::harness::AUDIENCE, "did:web:other"];
    let mut admitted = 0_usize;
    for not_after_s in lifetimes {
        for max_depth in 0..=crate::guard::leases::MAX_GRANT_DEPTH {
            for (route_index, disclosure_routes) in route_sets.iter().enumerate() {
                for work in &works {
                    for project in projects {
                        for audience in audiences {
                            let mut case = super::harness::Case::from_root();
                            case.parent = parent.clone();
                            case.request.terms = crate::guard::leases::CeilingTerms {
                                audience: audience.to_string(),
                                project: project.to_string(),
                                work: work.clone(),
                                operations: super::harness::operations(&super::harness::CODING),
                                not_after_s,
                                max_depth,
                                disclosure_routes: disclosure_routes.clone(),
                            };
                            let is_expected = audience == super::harness::AUDIENCE
                                && project == "kiln"
                                && (is_project_wide || work.is_some())
                                && route_index <= 2
                                && not_after_s <= super::harness::ROOT_NOT_AFTER
                                && max_depth < super::harness::ROOT_DEPTH;
                            let result = case.run();
                            assert_eq!(
                                result.is_ok(),
                                is_expected,
                                "{is_project_wide} {audience} {project} {work:?} {route_index} {not_after_s} {max_depth}"
                            );
                            if let Ok(grant) = result {
                                assert!(case.parent.ceiling.covers(&grant.ceiling));
                                admitted += 1;
                            }
                        }
                    }
                }
            }
        }
    }
    admitted
}

/// Every combination of lifetime, depth, route, work, project and audience
/// under a work-scoped and a project-wide parent. An explicit oracle, written
/// independently of `covers`, decides which children admit; every admitted
/// child is also covered by its parent.
#[test]
// r[verify kiln.attempt.grant_lineage.attenuation.scenario.property]
fn no_admitted_child_exceeds_its_parent_in_any_dimension() {
    let mut project_wide_terms = super::harness::root_terms(
        kiln_ci_core::authority_types::ProtectedOperation::ALL
            .into_iter()
            .collect(),
    );
    project_wide_terms.work = None;
    let parents = [
        (super::harness::root(), false),
        (super::harness::root_from(project_wide_terms), true),
    ];
    for (parent, is_project_wide) in parents {
        let admitted = check_dimension_parent(&parent, is_project_wide);
        // Two lifetimes, two depths and three route sets admit; a project-wide
        // parent also admits the project-wide child.
        let works_admitted = if is_project_wide { 2 } else { 1 };
        assert_eq!(admitted, 2 * 2 * 3 * works_admitted);
    }
}

/// Rebuild a binding's ceiling and binding identities after an edit, so the
/// link recomputes and only the lineage rules can refuse it.
fn reseal(
    mut binding: crate::guard::leases::AttemptAuthorityBinding,
) -> crate::guard::leases::AttemptAuthorityBinding {
    binding.ceiling.identity =
        crate::types::ContentId::from_blake3_hex(binding.ceiling.view().digest_hex())
            .unwrap_or_else(|_| unreachable!());
    binding.identity = crate::types::ContentId::from_blake3_hex(
        binding.fields().binding_digest_hex(&binding.grant_ref),
    )
    .unwrap_or_else(|_| unreachable!());
    binding
}

fn assert_sibling_root_is_foreign(
    root: &crate::guard::leases::AttemptAuthorityBinding,
    child: &crate::guard::leases::AttemptAuthorityBinding,
    world: &super::harness::World,
) {
    // A sibling root R2 differs from R1 only in its proof reference, so every
    // other link rule passes; only the parent identity tells them apart.
    let sibling_root = crate::guard::leases::admit_root(
        super::harness::root_request(
            kiln_ci_core::authority_types::ProtectedOperation::ALL
                .into_iter()
                .collect(),
        ),
        &crate::guard::leases::RootFacts {
            current: world.current(),
            budget: Some(&super::harness::root_budget()),
        },
    )
    .ok()
    .and_then(|grant| grant.issue(super::harness::proof_ref(9)).ok())
    .unwrap_or_else(|| unreachable!());
    assert_ne!(sibling_root.identity, root.identity);
    assert_eq!(
        crate::guard::leases::check_current(&sibling_root, &[], &world.current()),
        Ok(())
    );
    assert_eq!(
        crate::guard::leases::check_current(
            child,
            core::slice::from_ref(&sibling_root),
            &world.current()
        ),
        Err(crate::guard::leases::LineageRefusal::ForeignLineage),
        "a child of R1 presented under R2 is foreign"
    );
}

#[test]
// r[verify kiln.attempt.grant_lineage.foreign] r[verify kiln.attempt.grant_lineage.foreign.scenario.refused]
fn check_current_refuses_every_recomputing_link_that_breaks_lineage() {
    let case = super::harness::Case::from_root();
    let root = case.parent.clone();
    let child = super::harness::issue(&case, 2);
    let world = super::harness::World::new();
    let ancestors = core::slice::from_ref(&root);
    assert_eq!(
        crate::guard::leases::check_current(&child, ancestors, &world.current()),
        Ok(())
    );

    type Edit = fn(&mut crate::guard::leases::AttemptAuthorityBinding);
    let edits: [(&str, Edit); 7] = [
        ("other parent identity", |b| {
            b.parent = Some(super::harness::id('9'));
        }),
        ("wider lifetime", |b| {
            b.ceiling.not_after_s = super::harness::ROOT_NOT_AFTER + 1;
        }),
        ("wider route", |b| {
            b.ceiling
                .disclosure_routes
                .insert("secret-view".to_string());
        }),
        ("depth 2 under the root", |b| b.depth = 2),
        ("other root policy", |b| {
            b.root_policy_ref = "policy:other".to_string();
        }),
        ("mixed roles", |b| {
            b.ceiling
                .operations
                .insert(kiln_ci_core::authority_types::ProtectedOperation::VerificationAdmit);
        }),
        ("unrelated budget", |b| {
            b.budget.parent_budget_identity = super::harness::id('f');
        }),
    ];
    for (name, edit) in edits {
        let mut forged = child.clone();
        edit(&mut forged);
        let forged = reseal(forged);
        assert_eq!(forged.validate(), Ok(()), "{name}: the link recomputes");
        assert_eq!(
            crate::guard::leases::check_current(&forged, ancestors, &world.current()),
            Err(crate::guard::leases::LineageRefusal::ForeignLineage),
            "{name}"
        );
    }
    assert_sibling_root_is_foreign(&root, &child, &world);
}
