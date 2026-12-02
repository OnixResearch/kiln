fn assert_initial_attempt_and_capabilities(
    fleet: &crate::setup::Fleet,
    request: &kiln_fleet_core::placement::MoveRequest,
) {
    let attempts = crate::scen::move_route(
        fleet,
        crate::fixture::COORDINATOR,
        "GET",
        "/v1/attempts",
        &serde_json::Value::Null,
    );
    assert_eq!(
        attempts.body.pointer("/attempts/0/reservation"),
        Some(&serde_json::json!(request.reservation))
    );
    assert_eq!(
        attempts.body.pointer("/attempts/0/queued_move_eligible"),
        Some(&serde_json::Value::Bool(true))
    );
    let capabilities = crate::scen::move_route(
        fleet,
        crate::fixture::COORDINATOR,
        "GET",
        "/v1/placement/capabilities",
        &serde_json::Value::Null,
    );
    assert_eq!(
        capabilities.body.get("move"),
        Some(&serde_json::Value::Bool(true))
    );
    assert_eq!(
        capabilities.body.get("active_move"),
        Some(&serde_json::Value::Bool(false))
    );
}

fn preview_and_submit_move(
    fleet: &crate::setup::Fleet,
    store: &mut kiln_implementer::Implementer,
    request: &kiln_fleet_core::placement::MoveRequest,
) -> crate::fixture::TestResult<(
    kiln_fleet_core::placement::MovePlan,
    String,
    serde_json::Value,
)> {
    assert_initial_attempt_and_capabilities(fleet, request);
    let body = serde_json::to_value(request)?;
    assert_eq!(
        crate::scen::move_route(
            fleet,
            crate::fixture::PEER,
            "POST",
            "/v1/placement/move/plan",
            &body,
        )
        .status,
        403
    );
    let preview = crate::scen::move_route(
        fleet,
        crate::fixture::COORDINATOR,
        "POST",
        "/v1/placement/move/plan",
        &body,
    );
    assert_eq!(preview.status, 200, "{}", preview.body);
    let plan: kiln_fleet_core::placement::MovePlan = serde_json::from_value(
        preview
            .body
            .get("plan")
            .cloned()
            .ok_or("missing preview plan")?,
    )?;
    assert_eq!(plan.source, crate::fixture::COORDINATOR);
    assert_eq!(plan.request, *request);
    let status_path = format!("/v1/placement/move/{}", plan.identity.as_str());
    assert_eq!(
        crate::scen::move_route(
            fleet,
            crate::fixture::COORDINATOR,
            "GET",
            &status_path,
            &serde_json::Value::Null,
        )
        .status,
        404
    );
    let before = store.attempt(&request.attempt)?.ok_or("queued attempt")?;
    assert_eq!(
        before.dispatch.as_ref().ok_or("old reservation")?.effect_id,
        request.reservation
    );
    let mut submission = body;
    submission
        .as_object_mut()
        .ok_or("submission must be object")?
        .insert("plan".into(), serde_json::json!(plan.identity));
    Ok((plan, status_path, submission))
}

fn assert_stale_cas_bindings(
    store: &mut kiln_implementer::Implementer,
    request: &kiln_fleet_core::placement::MoveRequest,
    plan: &kiln_fleet_core::placement::MovePlan,
    after: &kiln_impl_core::ImplementationAttempt,
) -> crate::fixture::TestResult {
    assert!(
        store
            .fleet_state()?
            .sessions
            .for_attempt(&request.attempt)
            .is_none()
    );
    let stale_placement = kiln_fleet_core::Placement {
        attempt: request.attempt.clone(),
        fence: request.fence,
        work: after.work_identity.clone(),
        work_revision: after.work_revision,
        machine: crate::fixture::COORDINATOR.into(),
        kind: "omp".into(),
    };
    assert!(
        store
            .fleet_bind_reserved_session(
                stale_placement.clone(),
                &request.reservation,
                crate::fixture::now(),
            )
            .is_err()
    );
    assert!(
        store
            .fleet_bind_reserved_session(
                stale_placement,
                &plan.new_reservation,
                crate::fixture::now(),
            )
            .is_err()
    );
    Ok(())
}

fn verify_move_submission_and_stale_cas(
    fleet: &crate::setup::Fleet,
    store: &mut kiln_implementer::Implementer,
    request: &kiln_fleet_core::placement::MoveRequest,
    plan: &kiln_fleet_core::placement::MovePlan,
    submission: &serde_json::Value,
) -> crate::fixture::TestResult {
    let before = store.attempt(&request.attempt)?.ok_or("queued attempt")?;
    let peer_state = fleet.state.join(crate::fixture::PEER);
    std::fs::write(peer_state.join("agent"), "kiln-000000000000\n")?;
    let unavailable = crate::scen::move_route(
        fleet,
        crate::fixture::COORDINATOR,
        "POST",
        "/v1/placement/move",
        submission,
    );
    assert_eq!(unavailable.status, 409, "{}", unavailable.body);
    assert_eq!(store.attempt(&request.attempt)?, Some(before.clone()));
    std::fs::remove_file(peer_state.join("agent"))?;
    let accepted = crate::scen::move_route(
        fleet,
        crate::fixture::COORDINATOR,
        "POST",
        "/v1/placement/move",
        submission,
    );
    assert_eq!(accepted.status, 202, "{}", accepted.body);
    assert_eq!(
        accepted.body.pointer("/placement/state"),
        Some(&serde_json::json!("requested"))
    );
    let after = store.attempt(&request.attempt)?.ok_or("rebound attempt")?;
    let new = after.dispatch.as_ref().ok_or("new reservation")?;
    assert_eq!(new.effect_id, plan.new_reservation);
    assert_eq!(new.plan, plan.dispatch_plan);
    let mut expected = before;
    expected.dispatch = after.dispatch.clone();
    assert_eq!(
        after, expected,
        "only the reservation changes on the attempt"
    );
    assert_stale_cas_bindings(store, request, plan, &after)
}

#[test]
// r[verify kiln.sdlc.queued_workload_move.scenario.operator]
fn queued_move_replaces_automatic_reservation_and_launches_once_on_selected_host()
-> crate::fixture::TestResult {
    let (mut fleet, request) = crate::scen::move_fixture(true)?;
    let mut store = fleet.service.store.open_coordinator()?;
    let (plan, status_path, submission) = preview_and_submit_move(&fleet, &mut store, &request)?;
    verify_move_submission_and_stale_cas(&fleet, &mut store, &request, &plan, &submission)?;
    super::zeta::verify_move_reconcile(
        &mut fleet,
        &mut store,
        &request,
        &status_path,
        &submission,
    )?;
    super::zeta::verify_move_observe(&mut fleet, &status_path)?;
    Ok(())
}
