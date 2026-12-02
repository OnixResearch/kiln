//! Operator-only authorization and fail-closed default route tests.

fn assert_fail_closed_preview_and_submit(service: &crate::api::Service) -> Result<(), String> {
    let req_body = serde_json::to_vec(&kiln_fleet_core::guest_move::GuestMoveRequest {
        attempt: super::id('a'),
        session: super::id('b'),
        fence: 1,
        placement_version: 1,
        destination: "peer-a".into(),
    })
    .map_err(|e| e.to_string())?;
    let preview_res = super::send_route(
        service,
        "coord",
        "POST",
        "/v1/placement/guest-move/plan",
        &req_body,
    );
    assert_eq!(preview_res.status, 409);
    assert!(
        preview_res
            .body
            .to_string()
            .contains("guest_move_unsupported"),
        "{}",
        preview_res.body
    );

    let submit_body = serde_json::to_vec(&kiln_fleet_core::guest_move::GuestMoveSubmit {
        plan: super::id('c'),
        attempt: super::id('a'),
        session: super::id('b'),
        fence: 1,
        placement_version: 1,
        destination: "peer-a".into(),
    })
    .map_err(|e| e.to_string())?;
    let submit_res = super::send_route(
        service,
        "coord",
        "POST",
        "/v1/placement/guest-move",
        &submit_body,
    );
    assert_eq!(submit_res.status, 409);
    assert!(
        submit_res
            .body
            .to_string()
            .contains("guest_move_unsupported"),
        "{}",
        submit_res.body
    );

    let missing_res = super::send_route(
        service,
        "coord",
        "GET",
        &format!("/v1/placement/guest-move/{}", super::id('c').as_str()),
        b"",
    );
    assert_eq!(missing_res.status, 404);
    Ok(())
}

// r[verify kiln.sdlc.guest_move]
#[test]
fn fleet_routes_enforce_operator_only_and_fail_closed_by_default() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let service = super::make_service(dir.path())?;

    for (method, path) in [
        ("GET", "/v1/placement/guest-move"),
        ("POST", "/v1/placement/guest-move/plan"),
        ("POST", "/v1/placement/guest-move"),
        (
            "GET",
            &format!("/v1/placement/guest-move/{}", super::id('a').as_str()),
        ),
    ] {
        let res = super::send_route(&service, "peer-a", method, path, b"{}");
        assert_eq!(res.status, 403, "{method} {path}");
    }

    let overview_res = super::send_route(&service, "coord", "GET", "/v1/placement/guest-move", b"");
    assert_eq!(overview_res.status, 200);
    assert_eq!(
        overview_res.body.get("available"),
        Some(&serde_json::json!(false))
    );
    assert_eq!(
        overview_res.body.get("ordered_steps"),
        Some(&serde_json::json!([
            "pause",
            "checkpoint",
            "transfer",
            "restore",
            "reconnect",
            "retire_source"
        ]))
    );

    assert_fail_closed_preview_and_submit(&service)
}
