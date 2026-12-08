pub fn call_get(
    fleet: &crate::setup::Fleet,
    machine: &str,
    path: &str,
    query: Option<&str>,
) -> kiln_fleet::http::Response {
    fleet.service.route(
        machine,
        &kiln_fleet::http::Request {
            method: "GET".to_owned(),
            path: path.to_owned(),
            query: query.map(str::to_owned),
            body: Vec::new(),
            headers: Vec::new(),
            authorization: None,
            if_none_match: None,
        },
        crate::fixture::now(),
    )
}

pub fn call_post(
    fleet: &crate::setup::Fleet,
    machine: &str,
    path: &str,
    body: Option<serde_json::Value>,
) -> kiln_fleet::http::Response {
    fleet.service.route(
        machine,
        &kiln_fleet::http::Request {
            method: "POST".to_owned(),
            path: path.to_owned(),
            query: None,
            body: body
                .map(|value| value.to_string().into_bytes())
                .unwrap_or_default(),
            headers: Vec::new(),
            authorization: None,
            if_none_match: None,
        },
        crate::fixture::now(),
    )
}

fn check_pause_flow(fleet: &mut crate::setup::Fleet) -> crate::fixture::TestResult {
    let coord = crate::fixture::COORDINATOR;
    let peer = crate::fixture::PEER;
    let drain_path = format!("/v1/machines/{coord}/drain");
    let paused = call_post(
        fleet,
        coord,
        "/v1/dispatch/pause",
        Some(serde_json::json!({ "reason": "maintenance window", "request_id": "pause-1" })),
    );
    assert_eq!(paused.status, 200);
    assert_eq!(
        paused.body.get("state").and_then(serde_json::Value::as_str),
        Some("paused")
    );
    assert_eq!(
        paused
            .body
            .get("paused_reason")
            .and_then(serde_json::Value::as_str),
        Some("maintenance window")
    );

    let report = fleet.dispatcher.tick(crate::fixture::now())?;
    assert_eq!(report.free_slots, 0);
    assert!(report.performed.is_empty());

    let status = call_get(fleet, peer, "/v1/dispatch/status", None);
    assert_eq!(status.status, 200);
    assert_eq!(
        status.body.get("state").and_then(serde_json::Value::as_str),
        Some("paused")
    );
    assert_eq!(
        status
            .body
            .pointer("/last_tick/deferral_counts/dispatch is paused: maintenance window"),
        Some(&serde_json::json!(1))
    );
    assert_eq!(
        call_post(fleet, peer, "/v1/dispatch/resume", None).status,
        403
    );
    assert_eq!(
        call_post(
            fleet,
            peer,
            &drain_path,
            Some(serde_json::json!({ "draining": true, "reason": "nope" })),
        )
        .status,
        403
    );
    let resumed = call_post(
        fleet,
        coord,
        "/v1/dispatch/resume",
        Some(serde_json::json!({ "request_id": "resume-1" })),
    );
    assert_eq!(resumed.status, 200);
    assert_eq!(
        resumed
            .body
            .get("state")
            .and_then(serde_json::Value::as_str),
        Some("running")
    );
    Ok(())
}

fn check_drain_and_launch(fleet: &mut crate::setup::Fleet) -> crate::fixture::TestResult<String> {
    let coord = crate::fixture::COORDINATOR;
    let drain_path = format!("/v1/machines/{coord}/drain");
    let drained = call_post(
        fleet,
        coord,
        &drain_path,
        Some(
            serde_json::json!({ "draining": true, "reason": "rebooting host", "request_id": "drain-1" }),
        ),
    );
    assert_eq!(drained.status, 200);
    assert_eq!(
        drained.body.get("draining"),
        Some(&serde_json::Value::Bool(true))
    );
    assert_eq!(
        drained
            .body
            .get("drain_reason")
            .and_then(serde_json::Value::as_str),
        Some("rebooting host")
    );

    let report = fleet.dispatcher.tick(crate::fixture::now())?;
    assert_eq!(report.free_slots, 0);
    assert!(report.performed.is_empty());

    let status = call_get(fleet, coord, "/v1/dispatch/status", None);
    assert_eq!(
        status.body.get("draining_machines"),
        Some(&serde_json::json!([coord]))
    );
    assert_eq!(
        status
            .body
            .pointer("/last_tick/deferral_counts/all available machines are draining"),
        Some(&serde_json::json!(1))
    );

    let undrained = call_post(
        fleet,
        coord,
        &drain_path,
        Some(serde_json::json!({ "draining": false, "request_id": "drain-2" })),
    );
    assert_eq!(undrained.status, 200);
    assert_eq!(
        undrained.body.get("draining"),
        Some(&serde_json::Value::Bool(false))
    );

    fleet.dispatcher.tick(crate::fixture::now())?;
    fleet.dispatcher.tick(crate::fixture::now())?;
    let session = fleet.session()?;
    assert_eq!(session.state, kiln_fleet_core::SessionState::Prompted);
    Ok(session.attempt.as_str().to_owned())
}

#[test]
// r[verify kiln.fleet.live_pane_and_machine_census]
// r[verify kiln.fleet.live_pane_and_machine_census.scenario.pane_read]
fn drain_and_dispatch_pause_prevent_new_dispatches_and_pane_steering_works()
-> crate::fixture::TestResult {
    let mut fleet = crate::setup::fleet(false)?;
    check_pause_flow(&mut fleet)?;
    let attempt_id = check_drain_and_launch(&mut fleet)?;
    crate::partb::epsilon::check_occupancy_and_pane_reads(&mut fleet, &attempt_id)?;
    crate::partb::epsilon::check_prompt_steering(&fleet, &attempt_id)?;
    crate::partb::epsilon::check_interrupt_and_cancel(&fleet, &attempt_id)?;
    Ok(())
}
