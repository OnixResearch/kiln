fn assert_completed_migration(
    pair: &crate::fixture::LivePair,
    plan_id: &kiln_types::ContentId,
    status: &kiln_fleet::guest_move::GuestMoveStatus,
) -> Result<(), String> {
    assert_eq!(
        status.outcome,
        kiln_fleet_core::guest_move::GuestMoveOutcome::Completed
    );
    assert!(status.source_retired);
    for step in &status.steps {
        assert_eq!(
            step.status,
            kiln_fleet_core::guest_move::GuestMoveStepStatus::Observed,
            "step {:?} was not observed",
            step.kind
        );
    }

    assert_eq!(
        pair.src_server.paths()?,
        vec![
            ("PUT".into(), "/api/v1/vm.pause".into()),
            ("PUT".into(), "/api/v1/vm.snapshot".into()),
            ("PUT".into(), "/api/v1/vm.shutdown".into()),
        ]
    );
    assert_eq!(
        pair.dst_server.paths()?,
        vec![
            ("PUT".into(), "/api/v1/vm.restore".into()),
            ("PUT".into(), "/api/v1/vm.resume".into()),
        ]
    );

    let dst_move_dir = pair.dst_snap.join(plan_id.as_str());
    assert!(dst_move_dir.join("config.json").is_file());
    assert!(dst_move_dir.join("state.json").is_file());
    assert!(dst_move_dir.join("memory-ranges").is_file());
    assert!(!pair.src_snap.join(plan_id.as_str()).exists());

    let persisted = kiln_fleet::guest_move::guest_move_status(&pair.service, plan_id)?;
    assert_eq!(
        persisted.outcome,
        kiln_fleet_core::guest_move::GuestMoveOutcome::Completed
    );
    assert!(persisted.source_retired);
    Ok(())
}

#[test]
fn live_ch_provider_executes_full_seven_step_migration_over_unix_sockets() -> Result<(), String> {
    let pair = crate::fixture::setup_live_pair("ok", crate::mockch::RestoreMode::Succeed)?;
    let mut store = pair
        .service
        .store
        .open(&std::collections::BTreeSet::new())?;

    let req = kiln_fleet_core::guest_move::GuestMoveRequest {
        attempt: crate::fixture::id('a')?,
        session: crate::fixture::id('b')?,
        fence: 5,
        placement_version: 1,
        destination: "dst-host".into(),
    };
    let mut provider = crate::fixture::build_provider(&pair, &req)?;
    let plan = kiln_fleet::guest_move::preview_with_provider(
        &pair.service,
        &mut store,
        req.clone(),
        10_000,
        &provider,
    )?;
    let submit = crate::fixture::make_submit(&plan, &req);
    let status = kiln_fleet::guest_move::submit_with_provider(
        &pair.service,
        &mut store,
        submit,
        10_001,
        &mut provider,
    )?;
    assert_completed_migration(&pair, &plan.identity, &status)
}

fn assert_restore_500_rollback(
    pair: &crate::fixture::LivePair,
    plan_id: &kiln_types::ContentId,
    status: &kiln_fleet::guest_move::GuestMoveStatus,
) -> Result<(), String> {
    assert_eq!(
        status.outcome,
        kiln_fleet_core::guest_move::GuestMoveOutcome::RestoreFailedPaused
    );
    assert!(!status.source_retired);

    let restore_idx =
        usize::try_from(kiln_fleet_core::guest_move::GuestMoveStepKind::Restore.index())
            .map_err(|_| "restore step index overflow".to_owned())?;
    let restore_step = status
        .steps
        .get(restore_idx)
        .ok_or_else(|| "missing restore step".to_owned())?;
    assert_eq!(
        restore_step.status,
        kiln_fleet_core::guest_move::GuestMoveStepStatus::Failed
    );
    let diag = restore_step
        .diagnostic
        .as_deref()
        .ok_or_else(|| "missing restore failure diagnostic".to_owned())?;
    assert!(diag.contains("500"), "unexpected diagnostic: {diag}");

    assert_eq!(
        pair.src_server.paths()?,
        vec![
            ("PUT".into(), "/api/v1/vm.pause".into()),
            ("PUT".into(), "/api/v1/vm.snapshot".into()),
            ("PUT".into(), "/api/v1/vm.resume".into()),
        ]
    );
    assert_eq!(
        pair.dst_server.paths()?,
        vec![("PUT".into(), "/api/v1/vm.restore".into())]
    );

    let persisted = kiln_fleet::guest_move::guest_move_status(&pair.service, plan_id)?;
    assert_eq!(
        persisted.outcome,
        kiln_fleet_core::guest_move::GuestMoveOutcome::RestoreFailedPaused
    );
    assert!(!persisted.source_retired);
    Ok(())
}

#[test]
fn live_ch_provider_rolls_back_source_when_destination_restore_returns_500() -> Result<(), String> {
    let pair = crate::fixture::setup_live_pair("500", crate::mockch::RestoreMode::FailWith500)?;
    let mut store = pair
        .service
        .store
        .open(&std::collections::BTreeSet::new())?;

    let req = kiln_fleet_core::guest_move::GuestMoveRequest {
        attempt: crate::fixture::id('c')?,
        session: crate::fixture::id('d')?,
        fence: 9,
        placement_version: 2,
        destination: "dst-host".into(),
    };
    let mut provider = crate::fixture::build_provider(&pair, &req)?;
    let plan = kiln_fleet::guest_move::preview_with_provider(
        &pair.service,
        &mut store,
        req.clone(),
        20_000,
        &provider,
    )?;
    let submit = crate::fixture::make_submit(&plan, &req);
    let status = kiln_fleet::guest_move::submit_with_provider(
        &pair.service,
        &mut store,
        submit,
        20_001,
        &mut provider,
    )?;
    assert_restore_500_rollback(&pair, &plan.identity, &status)
}
