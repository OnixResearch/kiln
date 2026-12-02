//! Unit tests for protected-operation coverage and entry-point tables.

#[test]
// r[verify kiln.implementation.authority.coverage.scenario.complete]
fn coverage_is_complete_closed_and_unique() {
    assert_eq!(
        crate::guard::authz::COVERAGE.len(),
        kiln_ci_core::authority_types::ProtectedOperation::ALL.len()
    );
    crate::guard::authz::validate_coverage(&crate::guard::authz::COVERAGE)
        .unwrap_or_else(|error| unreachable!("{error:?}"));
    for (position, operation) in kiln_ci_core::authority_types::ProtectedOperation::ALL
        .iter()
        .enumerate()
    {
        let entry = crate::guard::authz::coverage(*operation);
        assert_eq!(entry.operation, *operation);
        assert_eq!(entry.basalt_operation, operation.basalt_operation());
        assert_eq!(entry.candidate_bound, operation.requires_candidate());
        assert!(!entry.owner_path.is_empty());
        assert_eq!(
            crate::guard::authz::COVERAGE
                .get(position)
                .map(|entry| entry.operation),
            Some(*operation)
        );
    }
    assert_eq!(
        crate::guard::authz::COVERAGE
            .iter()
            .map(|entry| entry.basalt_operation)
            .collect::<alloc::vec::Vec<_>>(),
        alloc::vec![
            "claim-acquire",
            "claim-renew",
            "dispatch",
            "candidate-submit",
            "verification-admit",
            "attempt-cancel",
            "publication-publish",
            "integration-land",
            "lifecycle-complete",
        ]
    );
}

#[test]
// r[verify kiln.implementation.authority.coverage.scenario.unmapped]
fn unmapped_protected_path_denies() {
    assert!(
        crate::guard::authz::coverage_for_path("crates/kiln-implementer/src/unknown.rs").is_none()
    );
    assert_eq!(
        crate::guard::authz::coverage_for_path("crates/kiln-implementer/src/admission.rs")
            .map(|entry| entry.operation),
        Some(kiln_ci_core::authority_types::ProtectedOperation::ClaimAcquire)
    );
}

#[test]
fn inconsistent_coverage_is_rejected() {
    let mut duplicate = crate::guard::authz::COVERAGE;
    duplicate[1].operation = kiln_ci_core::authority_types::ProtectedOperation::ClaimAcquire;
    assert_eq!(
        crate::guard::authz::validate_coverage(&duplicate)
            .err()
            .map(|error| error.code),
        Some("authority_coverage_duplicate".into())
    );
    let mut candidate = crate::guard::authz::COVERAGE;
    candidate[0].candidate_bound = true;
    assert_eq!(
        crate::guard::authz::validate_coverage(&candidate)
            .err()
            .map(|error| error.code),
        Some("authority_coverage_candidate".into())
    );
    let mut effect = crate::guard::authz::COVERAGE;
    effect[3].effect = crate::guard::authz::AuthorityEffect::Publication;
    assert_eq!(
        crate::guard::authz::validate_coverage(&effect)
            .err()
            .map(|error| error.code),
        Some("authority_coverage_effect".into())
    );
    assert_eq!(
        crate::guard::authz::validate_coverage(&[])
            .err()
            .map(|error| error.code),
        Some("authority_coverage_incomplete".into())
    );
}

#[test]
// r[verify kiln.implementation.authority.coverage.entry_points]
fn reviewed_entry_points_cover_every_operation_owner() {
    crate::guard::authz::validate_entry_points(crate::guard::authz::ENTRY_POINTS)
        .unwrap_or_else(|error| unreachable!("{error:?}"));
    for operation in kiln_ci_core::authority_types::ProtectedOperation::ALL {
        assert!(
            crate::guard::authz::ENTRY_POINTS
                .iter()
                .any(|entry| entry.class == crate::guard::authz::EntryClass::Protected(operation)),
            "{operation:?}"
        );
    }
    let first = crate::guard::authz::ENTRY_POINTS
        .first()
        .copied()
        .unwrap_or_else(|| unreachable!("reviewed table is non-empty"));
    let mut duplicate = crate::guard::authz::ENTRY_POINTS.to_vec();
    duplicate.push(first);
    assert_eq!(
        crate::guard::authz::validate_entry_points(&duplicate)
            .err()
            .map(|error| error.code),
        Some("authority_entry_point_duplicate".into())
    );
    let unowned: alloc::vec::Vec<_> = crate::guard::authz::ENTRY_POINTS
        .iter()
        .copied()
        .filter(|entry| {
            entry.class
                != crate::guard::authz::EntryClass::Protected(
                    kiln_ci_core::authority_types::ProtectedOperation::ClaimRenew,
                )
        })
        .collect();
    assert_eq!(
        crate::guard::authz::validate_entry_points(&unowned)
            .err()
            .map(|error| error.code),
        Some("authority_entry_point_unowned".into())
    );
    let mut unnamed = crate::guard::authz::ENTRY_POINTS.to_vec();
    if let Some(entry) = unnamed.first_mut() {
        entry.item = " open";
    }
    assert_eq!(
        crate::guard::authz::validate_entry_points(&unnamed)
            .err()
            .map(|error| error.code),
        Some("authority_entry_point_name".into())
    );
    assert_eq!(
        crate::guard::authz::validate_entry_points(&[])
            .err()
            .map(|error| error.code),
        Some("authority_entry_points_bound".into())
    );
}
