pub fn check_occupancy_and_pane_reads(
    fleet: &mut crate::setup::Fleet,
    attempt_id: &str,
) -> crate::fixture::TestResult {
    let coord = crate::fixture::COORDINATOR;
    let peer = crate::fixture::PEER;
    fleet.dispatcher.tick(crate::fixture::now())?;
    let machines = crate::partb::delta::call_get(fleet, peer, "/v1/machines", None);
    assert_eq!(machines.status, 200);
    let coord_row = machines
        .body
        .get("machines")
        .and_then(serde_json::Value::as_array)
        .and_then(|rows| {
            rows.iter()
                .find(|row| row.get("machine").and_then(serde_json::Value::as_str) == Some(coord))
        })
        .ok_or("missing coordinator machine row")?;
    assert_eq!(
        coord_row.get("health").and_then(serde_json::Value::as_str),
        Some("available")
    );
    assert_eq!(
        coord_row.pointer("/slots/omp"),
        Some(&serde_json::json!({ "used": 1, "capacity": 1, "free": 0 }))
    );
    assert_eq!(
        coord_row
            .pointer("/active_attempts/0/attempt")
            .and_then(serde_json::Value::as_str),
        Some(attempt_id)
    );

    check_pane_reads(fleet, attempt_id)
}

fn check_pane_reads(fleet: &crate::setup::Fleet, attempt_id: &str) -> crate::fixture::TestResult {
    let coord = crate::fixture::COORDINATOR;
    let peer = crate::fixture::PEER;
    let pane_path = format!("/v1/attempts/{attempt_id}/pane");
    let pane = crate::partb::delta::call_get(fleet, peer, &pane_path, Some("lines=2"));
    assert_eq!(pane.status, 200);
    assert_eq!(
        pane.body.get("machine").and_then(serde_json::Value::as_str),
        Some(coord)
    );
    assert_eq!(
        pane.body.get("truncated"),
        Some(&serde_json::Value::Bool(true))
    );
    assert_eq!(
        pane.body.get("lines"),
        Some(&serde_json::json!(["question line 2", "question line 3"]))
    );
    assert_eq!(
        pane.body.get("text"),
        Some(&serde_json::json!("question line 2\nquestion line 3"))
    );
    let full_pane = crate::partb::delta::call_get(fleet, peer, &pane_path, None);
    assert_eq!(full_pane.status, 200);
    assert_eq!(
        full_pane.body.get("truncated"),
        Some(&serde_json::Value::Bool(false))
    );
    assert_eq!(
        full_pane
            .body
            .pointer("/lines/0")
            .and_then(serde_json::Value::as_str),
        Some("blocked> question line 1")
    );

    for bad_query in ["lines=0", "lines=1001", "lines=abc", "unknown=1"] {
        assert_eq!(
            crate::partb::delta::call_get(fleet, peer, &pane_path, Some(bad_query)).status,
            400,
            "{bad_query}"
        );
    }

    std::fs::write(fleet.state.join("pane-offline"), "")?;
    let offline = crate::partb::delta::call_get(fleet, peer, &pane_path, None);
    assert_eq!(offline.status, 503);
    assert_eq!(
        offline.body.get("code").and_then(serde_json::Value::as_str),
        Some("fleet_herdr_unavailable")
    );
    assert_eq!(
        offline.body.pointer("/failure/code"),
        Some(&serde_json::json!("server_not_running"))
    );
    std::fs::remove_file(fleet.state.join("pane-offline"))?;
    Ok(())
}

pub fn check_prompt_steering(
    fleet: &crate::setup::Fleet,
    attempt_id: &str,
) -> crate::fixture::TestResult {
    let coord = crate::fixture::COORDINATOR;
    let prompt_path = format!("/v1/attempts/{attempt_id}/prompt");
    let prompt_resp = crate::partb::delta::call_post(
        fleet,
        coord,
        &prompt_path,
        Some(serde_json::json!({ "text": "Use BLAKE3 for ids", "request_id": "steer-1" })),
    );
    assert_eq!(prompt_resp.status, 200);
    assert_eq!(
        prompt_resp.body.get("prompted"),
        Some(&serde_json::Value::Bool(true))
    );
    assert_eq!(
        std::fs::read_to_string(fleet.state.join("prompt.txt"))?,
        "Use BLAKE3 for ids"
    );

    let prompt_count_before = std::fs::read_to_string(fleet.state.join("prompts.log"))?
        .lines()
        .count();
    let replay = crate::partb::delta::call_post(
        fleet,
        coord,
        &prompt_path,
        Some(serde_json::json!({ "text": "Use BLAKE3 for ids", "request_id": "steer-1" })),
    );
    assert_eq!(replay.status, 200);
    assert_eq!(
        std::fs::read_to_string(fleet.state.join("prompts.log"))?
            .lines()
            .count(),
        prompt_count_before
    );
    let conflict = crate::partb::delta::call_post(
        fleet,
        coord,
        &prompt_path,
        Some(serde_json::json!({ "text": "Different text", "request_id": "steer-1" })),
    );
    assert_eq!(conflict.status, 409);
    Ok(())
}

pub fn check_interrupt_and_cancel(
    fleet: &crate::setup::Fleet,
    attempt_id: &str,
) -> crate::fixture::TestResult {
    let coord = crate::fixture::COORDINATOR;
    let interrupt_resp = crate::partb::delta::call_post(
        fleet,
        coord,
        &format!("/v1/attempts/{attempt_id}/interrupt"),
        Some(serde_json::json!({ "reason": "stop runaway loop", "request_id": "int-1" })),
    );
    assert_eq!(interrupt_resp.status, 200);
    assert_eq!(
        interrupt_resp.body.get("interrupted"),
        Some(&serde_json::Value::Bool(true))
    );
    assert_eq!(
        std::fs::read_to_string(fleet.state.join("keys.log"))?.trim(),
        "ctrl+c"
    );

    let cancelled = crate::partb::delta::call_post(
        fleet,
        coord,
        &format!("/v1/attempts/{attempt_id}/cancel"),
        Some(serde_json::json!({ "reason": "operator cancel" })),
    );
    assert_eq!(cancelled.status, 200);
    for (method, suffix, body) in [
        ("GET", "pane", None),
        (
            "POST",
            "prompt",
            Some(serde_json::json!({ "text": "hello" })),
        ),
        (
            "POST",
            "interrupt",
            Some(serde_json::json!({ "reason": "stop" })),
        ),
    ] {
        let path = format!("/v1/attempts/{attempt_id}/{suffix}");
        let resp = if method == "GET" {
            crate::partb::delta::call_get(fleet, coord, &path, None)
        } else {
            crate::partb::delta::call_post(fleet, coord, &path, body)
        };
        assert_eq!(resp.status, 409, "{method} {suffix}");
    }
    Ok(())
}
