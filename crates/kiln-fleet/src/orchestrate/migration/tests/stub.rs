//! End-to-end guest-move state machine and fault-path unit tests with mock provider.

fn assert_refusal_cases(
    service: &crate::api::Service,
    store: &mut kiln_implementer::Implementer,
    req: &kiln_fleet_core::guest_move::GuestMoveRequest,
) -> Result<(), String> {
    for (mut provider, expected) in [
        (
            super::fixture::MockFleetProvider {
                non_guest: true,
                ..Default::default()
            },
            "guest_move_non_guest",
        ),
        (
            super::fixture::MockFleetProvider {
                non_running: true,
                ..Default::default()
            },
            "guest_move_not_running",
        ),
        (
            super::fixture::MockFleetProvider {
                stale_fence: true,
                ..Default::default()
            },
            "guest_move_stale",
        ),
        (
            super::fixture::MockFleetProvider {
                incompatible_dst: true,
                ..Default::default()
            },
            "guest_move_incompatible_destination",
        ),
    ] {
        let err =
            super::super::preview_with_provider(service, store, req.clone(), 1_000, &provider)
                .err()
                .ok_or("expected refusal")?;
        assert!(err.contains(expected), "{err}");
        let _ = &mut provider;
    }
    Ok(())
}

fn assert_failed_restore_leaves_source_unretired(
    req: &kiln_fleet_core::guest_move::GuestMoveRequest,
) -> Result<(), String> {
    let dir2 = tempfile::tempdir().map_err(|e| e.to_string())?;
    let service2 = super::make_service(dir2.path())?;
    let mut store2 = service2.store.open(&Default::default())?;
    let mut fail_restore_provider = super::fixture::MockFleetProvider {
        fail_restore: true,
        ..Default::default()
    };
    let plan2 = super::super::preview_with_provider(
        &service2,
        &mut store2,
        req.clone(),
        2_000,
        &fail_restore_provider,
    )?;
    let res2 = super::super::submit_with_provider(
        &service2,
        &mut store2,
        kiln_fleet_core::guest_move::GuestMoveSubmit {
            plan: plan2.identity,
            attempt: req.attempt.clone(),
            session: req.session.clone(),
            fence: req.fence,
            placement_version: req.placement_version,
            destination: req.destination.clone(),
        },
        2_001,
        &mut fail_restore_provider,
    )?;
    assert_eq!(
        res2.outcome,
        kiln_fleet_core::guest_move::GuestMoveOutcome::RestoreFailedPaused
    );
    assert!(!res2.source_retired);
    Ok(())
}

// r[verify kiln.sdlc.guest_move.scenario.restored]
// r[verify kiln.sdlc.guest_move.scenario.uncertain]
#[test]
fn mock_provider_exercises_completed_move_and_all_fault_paths() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let service = super::make_service(dir.path())?;
    let mut store = service.store.open(&Default::default())?;
    let req = kiln_fleet_core::guest_move::GuestMoveRequest {
        attempt: super::id('a'),
        session: super::id('b'),
        fence: 3,
        placement_version: 1,
        destination: "peer-a".into(),
    };

    assert_refusal_cases(&service, &mut store, &req)?;

    let mut provider = super::fixture::MockFleetProvider::default();
    let plan =
        super::super::preview_with_provider(&service, &mut store, req.clone(), 1_000, &provider)?;
    let submit_req = kiln_fleet_core::guest_move::GuestMoveSubmit {
        plan: plan.identity.clone(),
        attempt: req.attempt.clone(),
        session: req.session.clone(),
        fence: req.fence,
        placement_version: req.placement_version,
        destination: req.destination.clone(),
    };
    let status_val = super::super::submit_with_provider(
        &service,
        &mut store,
        submit_req.clone(),
        1_001,
        &mut provider,
    )?;
    assert_eq!(
        status_val.outcome,
        kiln_fleet_core::guest_move::GuestMoveOutcome::Completed
    );
    assert!(status_val.source_retired);
    let read_back = super::super::guest_move_status(&service, &plan.identity)?;
    assert_eq!(
        read_back.outcome,
        kiln_fleet_core::guest_move::GuestMoveOutcome::Completed
    );

    let http_status = super::send_route(
        &service,
        "coord",
        "GET",
        &format!("/v1/placement/guest-move/{}", plan.identity.as_str()),
        b"",
    );
    assert_eq!(http_status.status, 200);

    let mut bad_submit = submit_req;
    bad_submit.destination = "other-host".into();
    let err =
        super::super::submit_with_provider(&service, &mut store, bad_submit, 1_002, &mut provider)
            .err()
            .ok_or("expected changed plan rejection")?;
    assert!(err.starts_with("fleet_placement_changed:"));

    assert_failed_restore_leaves_source_unretired(&req)?;
    let _ = (
        kiln_fleet_core::FleetAgent {
            tool: "t".into(),
            host: "h".into(),
            session: "s".into(),
        },
        kiln_types::ExternalRef::new("local", "x", "y").map_err(|e| format!("{e:?}"))?,
    );
    Ok(())
}
