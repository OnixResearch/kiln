// r[verify kiln.eco.core.authority.revocation]
#[test]
fn revocation_evaluation_allows_active_and_refuses_revoked_or_stale()
-> Result<(), super::super::AdmissionRejection> {
    let snapshot = super::test_snapshot(9, &["compromised-operator", "retired-laptop"])?;
    let active_req = super::super::OperatorRevocationInput {
        actor: alloc::string::String::from("britton-desktop"),
        source_id: alloc::string::String::from("primary"),
        minimum_generation: 9,
        current_time_secs: 1_700_001_000,
        snapshot: Some(snapshot),
    };
    assert_eq!(
        super::super::evaluate_operator_revocation(&active_req, 42),
        Ok(())
    );

    let revoked_req = super::super::OperatorRevocationInput {
        actor: alloc::string::String::from("compromised-operator"),
        ..active_req.clone()
    };
    assert!(matches!(
        super::super::evaluate_operator_revocation(&revoked_req, 42),
        Err(super::super::AdmissionRejection {
            ref code,
            http_status: 403,
            ..
        }) if code == "fleet_operator_revoked"
    ));

    let stale_gen_req = super::super::OperatorRevocationInput {
        minimum_generation: 10,
        ..active_req.clone()
    };
    assert!(matches!(
        super::super::evaluate_operator_revocation(&stale_gen_req, 42),
        Err(super::super::AdmissionRejection {
            ref code,
            http_status: 503,
            ..
        }) if code == "fleet_revocation_view_untrusted"
    ));

    let expired_req = super::super::OperatorRevocationInput {
        current_time_secs: 1_700_003_601,
        ..active_req
    };
    assert!(matches!(
        super::super::evaluate_operator_revocation(&expired_req, 42),
        Err(super::super::AdmissionRejection {
            ref code,
            http_status: 503,
            ..
        }) if code == "fleet_revocation_view_untrusted"
    ));
    Ok(())
}

// r[verify kiln.eco.core.authority.revocation]
#[test]
fn revocation_evaluation_refuses_partial_unauthenticated_and_missing_views()
-> Result<(), super::super::AdmissionRejection> {
    let base_req = super::super::OperatorRevocationInput {
        actor: alloc::string::String::from("britton-desktop"),
        source_id: alloc::string::String::from("primary"),
        minimum_generation: 9,
        current_time_secs: 1_700_001_000,
        snapshot: None,
    };

    let partial_snapshot =
        super::super::admit_revocation_snapshot(&super::super::RevocationSnapshotInput {
            source_id: "primary",
            generation: 9,
            observed_at_secs: 1_700_000_100,
            effective_from_secs: 1_700_000_000,
            expires_at_secs: 1_700_003_600,
            completeness: revocation_view_core::CompletenessObservation::Partial,
            authenticity: revocation_view_core::AuthenticityObservation::Verified,
            revoked_actors: &[],
            max_entries: 64,
            current_rv: 42,
        })?;
    let partial_req = super::super::OperatorRevocationInput {
        snapshot: Some(partial_snapshot),
        ..base_req.clone()
    };
    assert!(matches!(
        super::super::evaluate_operator_revocation(&partial_req, 42),
        Err(super::super::AdmissionRejection {
            ref code,
            http_status: 503,
            ..
        }) if code == "fleet_revocation_view_untrusted"
    ));

    let unauth_snapshot =
        super::super::admit_revocation_snapshot(&super::super::RevocationSnapshotInput {
            source_id: "primary",
            generation: 9,
            observed_at_secs: 1_700_000_100,
            effective_from_secs: 1_700_000_000,
            expires_at_secs: 1_700_003_600,
            completeness: revocation_view_core::CompletenessObservation::Complete,
            authenticity: revocation_view_core::AuthenticityObservation::Rejected,
            revoked_actors: &[],
            max_entries: 64,
            current_rv: 42,
        })?;
    let unauth_req = super::super::OperatorRevocationInput {
        snapshot: Some(unauth_snapshot),
        ..base_req.clone()
    };
    assert!(matches!(
        super::super::evaluate_operator_revocation(&unauth_req, 42),
        Err(super::super::AdmissionRejection {
            ref code,
            http_status: 403,
            ..
        }) if code == "fleet_revocation_view_untrusted"
    ));

    assert!(matches!(
        super::super::evaluate_operator_revocation(&base_req, 42),
        Err(super::super::AdmissionRejection {
            ref code,
            http_status: 503,
            ..
        }) if code == "fleet_revocation_unavailable"
    ));
    Ok(())
}

fn install_gen9_snapshot() -> Result<
    (
        revocation_view_core::RevocationSnapshot,
        revocation_view_core::StoredSnapshot,
    ),
    super::super::AdmissionRejection,
> {
    let gen9 = super::test_snapshot(9, &["revoked-op"])?;
    let installed = super::super::plan_revocation_watermark_update(
        gen9.clone(),
        revocation_view_core::SnapshotObservation::Empty,
        42,
    )?;
    let stored_gen9 = match installed {
        super::super::RevocationWatermarkDecision::Install(cmd) => {
            assert_eq!(cmd.expected_version(), None);
            cmd.replacement().clone()
        }
        other => {
            assert_eq!(alloc::format!("{other:?}"), "Install");
            return Err(super::super::reject_bad_input("install", 42));
        }
    };
    Ok((gen9, stored_gen9))
}

// r[verify kiln.eco.core.authority.revocation]
#[test]
fn revocation_watermark_rejects_regression_and_conflicts_and_advances_monotonically()
-> Result<(), super::super::AdmissionRejection> {
    let (gen9, stored_gen9) = install_gen9_snapshot()?;
    assert_eq!(
        super::super::plan_revocation_watermark_update(
            gen9,
            revocation_view_core::SnapshotObservation::Present(stored_gen9.clone()),
            42
        )?,
        super::super::RevocationWatermarkDecision::ExactDuplicate
    );

    let gen7 = super::test_snapshot(7, &[])?;
    assert!(matches!(
        super::super::plan_revocation_watermark_update(
            gen7,
            revocation_view_core::SnapshotObservation::Present(stored_gen9.clone()),
            42
        ),
        Err(super::super::AdmissionRejection {
            ref code,
            http_status: 409,
            ..
        }) if code == "fleet_revocation_watermark_stale"
    ));

    let gen9_conflict = super::test_snapshot(9, &["other-op"])?;
    assert!(matches!(
        super::super::plan_revocation_watermark_update(
            gen9_conflict,
            revocation_view_core::SnapshotObservation::Present(stored_gen9.clone()),
            42
        ),
        Err(super::super::AdmissionRejection {
            ref code,
            http_status: 409,
            ..
        }) if code == "fleet_revocation_generation_conflict"
    ));

    let gen10 = super::test_snapshot(10, &["revoked-op", "second-op"])?;
    assert!(matches!(
        super::super::plan_revocation_watermark_update(
            gen10.clone(),
            revocation_view_core::SnapshotObservation::Unavailable,
            42
        ),
        Err(super::super::AdmissionRejection {
            ref code,
            http_status: 503,
            ..
        }) if code == "fleet_revocation_state_unavailable"
    ));

    let advanced = super::super::plan_revocation_watermark_update(
        gen10,
        revocation_view_core::SnapshotObservation::Present(stored_gen9.clone()),
        42,
    )?;
    match advanced {
        super::super::RevocationWatermarkDecision::Advance(cmd) => {
            assert_eq!(cmd.expected_version(), Some(stored_gen9.version()));
            let expected = revocation_view_core::SourceGeneration::new(10)
                .map_err(|e| super::super::views::map_revocation_admission_error(e, 42))?;
            assert_eq!(cmd.replacement().snapshot().generation(), expected);
        }
        other => {
            assert_eq!(alloc::format!("{other:?}"), "Advance");
            return Err(super::super::reject_bad_input("advance", 42));
        }
    }
    Ok(())
}
