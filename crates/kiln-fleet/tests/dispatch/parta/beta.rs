fn check_move_refusals(
    fleet: &crate::setup::Fleet,
    store: &mut kiln_implementer::Implementer,
    request: &kiln_fleet_core::placement::MoveRequest,
) -> crate::fixture::TestResult {
    let mut invalid = request.clone();
    invalid.fence += 1;
    assert!(
        kiln_fleet::dispatch::placement::preview_move(
            &fleet.service,
            store,
            invalid,
            crate::fixture::now(),
        )
        .err()
        .ok_or("stale fence accepted")?
        .starts_with("fleet_placement_stale:")
    );
    let mut invalid = request.clone();
    invalid.destination = crate::fixture::COORDINATOR.into();
    assert!(
        kiln_fleet::dispatch::placement::preview_move(
            &fleet.service,
            store,
            invalid,
            crate::fixture::now(),
        )
        .err()
        .ok_or("same host accepted")?
        .starts_with("fleet_placement_source:")
    );
    let mut invalid = request.clone();
    invalid.destination = "unenrolled".into();
    assert!(
        kiln_fleet::dispatch::placement::preview_move(
            &fleet.service,
            store,
            invalid,
            crate::fixture::now(),
        )
        .err()
        .ok_or("unenrolled host accepted")?
        .starts_with("fleet_placement_unavailable:")
    );
    Ok(())
}

#[test]
fn queued_move_refuses_stale_and_unadmitted_requests_and_loses_to_reserved_session()
-> crate::fixture::TestResult {
    let (fleet, request) = crate::scen::move_fixture(false)?;
    let mut store = fleet.service.store.open_coordinator()?;
    assert!(
        kiln_fleet::dispatch::placement::preview_move(
            &fleet.service,
            &mut store,
            request,
            crate::fixture::now(),
        )
        .err()
        .ok_or("move to missing checkout accepted")?
        .starts_with("fleet_placement_unavailable:")
    );

    let (fleet, request) = crate::scen::move_fixture(true)?;
    let mut store = fleet.service.store.open_coordinator()?;
    check_move_refusals(&fleet, &mut store, &request)?;

    let plan = kiln_fleet::dispatch::placement::preview_move(
        &fleet.service,
        &mut store,
        request.clone(),
        crate::fixture::now(),
    )?;
    let mut dispatcher_store = fleet.service.store.open_coordinator()?;
    let bound = dispatcher_store.fleet_bind_reserved_session(
        kiln_fleet_core::Placement {
            attempt: request.attempt.clone(),
            fence: request.fence,
            work: plan.work,
            work_revision: plan.work_revision,
            machine: crate::fixture::COORDINATOR.into(),
            kind: "omp".into(),
        },
        &request.reservation,
        crate::fixture::now(),
    )?;
    assert_eq!(bound.state, kiln_fleet_core::SessionState::Placing);
    let submission = kiln_fleet::dispatch::placement::MoveSubmit {
        plan: plan.identity.clone(),
        attempt: request.attempt.clone(),
        fence: request.fence,
        reservation: request.reservation.clone(),
        destination: request.destination,
    };
    assert!(
        kiln_fleet::dispatch::placement::submit_move(
            &fleet.service,
            &mut store,
            submission,
            crate::fixture::now(),
        )
        .err()
        .ok_or("move won after binding")?
        .starts_with("fleet_placement_source:")
    );
    assert!(
        store
            .fleet_move_status(&plan.identity, crate::fixture::now())?
            .is_none()
    );
    assert_eq!(
        store
            .attempt(&request.attempt)?
            .and_then(|attempt| attempt.dispatch)
            .ok_or("old reservation")?
            .effect_id,
        request.reservation
    );
    Ok(())
}

fn make_move_submit(
    plan: &kiln_fleet_core::placement::MovePlan,
    request: &kiln_fleet_core::placement::MoveRequest,
) -> kiln_fleet::dispatch::placement::MoveSubmit {
    kiln_fleet::dispatch::placement::MoveSubmit {
        plan: plan.identity.clone(),
        attempt: request.attempt.clone(),
        fence: request.fence,
        reservation: request.reservation.clone(),
        destination: request.destination.clone(),
    }
}

#[test]
fn queued_move_round_trip_never_reuses_old_cas_token() -> crate::fixture::TestResult {
    let (fleet, request) = crate::scen::move_fixture(true)?;
    let mut store = fleet.service.store.open_coordinator()?;
    let dispatch = store
        .attempt(&request.attempt)?
        .and_then(|attempt| attempt.dispatch)
        .ok_or("old reservation")?;
    let clock = crate::fixture::now();
    let first = kiln_fleet::dispatch::placement::preview_move(
        &fleet.service,
        &mut store,
        request.clone(),
        clock,
    )?;
    let submission = make_move_submit(&first, &request);
    kiln_fleet::dispatch::placement::submit_move(
        &fleet.service,
        &mut store,
        submission.clone(),
        clock,
    )?;
    let return_request = kiln_fleet_core::placement::MoveRequest {
        attempt: request.attempt.clone(),
        fence: request.fence,
        reservation: first.new_reservation,
        destination: crate::fixture::COORDINATOR.into(),
    };
    let return_plan = kiln_fleet::dispatch::placement::preview_move(
        &fleet.service,
        &mut store,
        return_request.clone(),
        clock,
    )?;
    assert_eq!(dispatch.plan, return_plan.dispatch_plan);
    assert_ne!(dispatch.effect_id, return_plan.new_reservation);
    kiln_fleet::dispatch::placement::submit_move(
        &fleet.service,
        &mut store,
        make_move_submit(&return_plan, &return_request),
        clock,
    )?;
    assert_eq!(
        kiln_fleet::dispatch::placement::submit_move(
            &fleet.service,
            &mut store,
            submission,
            clock
        )?
        .state,
        kiln_implementer::admission::MoveState::Superseded
    );
    let stale_placement = kiln_fleet_core::Placement {
        attempt: request.attempt,
        fence: request.fence,
        work: return_plan.work,
        work_revision: return_plan.work_revision,
        machine: crate::fixture::COORDINATOR.into(),
        kind: "omp".into(),
    };
    assert!(
        store
            .fleet_bind_reserved_session(stale_placement, &dispatch.effect_id, clock)
            .is_err()
    );
    Ok(())
}
