fn check_remove_eligibility(clock: u64) -> crate::fixture::TestResult {
    let (fleet, request) = crate::scen::move_fixture(true)?;
    let mut store = fleet.service.store.open_coordinator()?;
    let first = kiln_fleet::dispatch::placement::preview_move(
        &fleet.service,
        &mut store,
        request.clone(),
        clock,
    )?;
    kiln_fleet::dispatch::placement::submit_move(
        &fleet.service,
        &mut store,
        kiln_fleet::dispatch::placement::MoveSubmit {
            plan: first.identity,
            attempt: request.attempt.clone(),
            fence: request.fence,
            reservation: request.reservation,
            destination: request.destination,
        },
        clock,
    )?;
    let attempts = crate::scen::move_route(
        &fleet,
        crate::fixture::COORDINATOR,
        "GET",
        "/v1/attempts",
        &serde_json::Value::Null,
    );
    assert_eq!(attempts.status, 200);
    assert_eq!(
        attempts.body.pointer("/attempts/0/queued_move_eligible"),
        Some(&serde_json::Value::Bool(true))
    );
    Ok(())
}

fn check_remove_and_split_ineligibility(clock: u64) -> crate::fixture::TestResult {
    check_remove_eligibility(clock)?;
    let (split_fleet, split_request) = crate::scen::split_fixture("requirements", false)?;
    let mut split_store = split_fleet.service.store.open_coordinator()?;
    let split_plan = kiln_fleet::dispatch::placement::preview(
        &split_fleet.service,
        &mut split_store,
        split_request.clone(),
        clock,
    )?;
    kiln_fleet::dispatch::placement::submit(
        &split_fleet.service,
        &mut split_store,
        kiln_fleet::dispatch::placement::SplitSubmit {
            plan: split_plan.identity,
            units: split_request.units,
        },
        clock,
    )?;
    let split_attempts = crate::scen::move_route(
        &split_fleet,
        crate::fixture::COORDINATOR,
        "GET",
        "/v1/attempts",
        &serde_json::Value::Null,
    );
    assert_eq!(split_attempts.status, 200);
    for row in split_attempts
        .body
        .get("attempts")
        .and_then(serde_json::Value::as_array)
        .ok_or("split attempts array")?
    {
        assert_eq!(
            row.get("queued_move_eligible"),
            Some(&serde_json::Value::Bool(false))
        );
    }
    Ok(())
}

fn check_fair_admission_ineligibility(clock: u64) -> crate::fixture::TestResult {
    let (fair_fleet, _) = crate::scen::move_fixture(true)?;
    let mut fair_store = fair_fleet.service.store.open_coordinator()?;
    let policy = kiln_ci_core::fair_admission::AdmissionPolicy {
        version: 1,
        accounting_basis: kiln_types::ContentId::from_blake3_hex("a".repeat(64))
            .map_err(|error| error.message)?,
        max_items: 8,
        max_bytes: 100_000,
        max_wait_ms: 1_000,
        max_observation_age_ms: 100,
        max_retry_after_ms: 100,
        max_children: 4,
        max_active: 2,
        strategy: kiln_ci_core::operations::FairnessStrategy::DominantShare,
        shares: std::collections::BTreeMap::from([(
            kiln_types::Alias::new("tenant").map_err(|error| error.message)?,
            1,
        )]),
        group_limits: vec![],
        serving: None,
    };
    fair_store.admission_apply(
        kiln_implementer::admission::AdmissionCommand::Configure { policy },
        clock,
    )?;
    drop(fair_store);
    let fair_attempts = crate::scen::move_route(
        &fair_fleet,
        crate::fixture::COORDINATOR,
        "GET",
        "/v1/attempts",
        &serde_json::Value::Null,
    );
    assert_eq!(
        fair_attempts
            .body
            .pointer("/attempts/0/queued_move_eligible"),
        Some(&serde_json::Value::Bool(false))
    );
    Ok(())
}

fn check_bound_session_ineligibility(clock: u64) -> crate::fixture::TestResult {
    let (sess_fleet, sess_request) = crate::scen::move_fixture(true)?;
    let mut sess_store = sess_fleet.service.store.open_coordinator()?;
    let attempt = sess_store
        .attempt(&sess_request.attempt)?
        .ok_or("attempt missing")?;
    sess_store.fleet_bind_reserved_session(
        kiln_fleet_core::Placement {
            attempt: sess_request.attempt,
            fence: sess_request.fence,
            work: attempt.work_identity,
            work_revision: attempt.work_revision,
            machine: crate::fixture::COORDINATOR.into(),
            kind: "omp".into(),
        },
        &sess_request.reservation,
        clock,
    )?;
    drop(sess_store);
    let sess_attempts = crate::scen::move_route(
        &sess_fleet,
        crate::fixture::COORDINATOR,
        "GET",
        "/v1/attempts",
        &serde_json::Value::Null,
    );
    assert_eq!(
        sess_attempts
            .body
            .pointer("/attempts/0/queued_move_eligible"),
        Some(&serde_json::Value::Bool(false))
    );
    Ok(())
}

#[test]
fn queued_move_eligible_matches_admission_for_re_move_and_refused_states()
-> crate::fixture::TestResult {
    let clock = crate::fixture::now();
    check_remove_and_split_ineligibility(clock)?;
    check_fair_admission_ineligibility(clock)?;
    check_bound_session_ineligibility(clock)?;
    Ok(())
}
