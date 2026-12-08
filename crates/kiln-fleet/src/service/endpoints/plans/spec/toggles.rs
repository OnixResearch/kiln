//! Unit tests for machine pause/resume consistency and Cairn error mapping.

fn get_request(path: &str) -> crate::http::Request {
    crate::http::Request {
        method: "GET".to_owned(),
        path: path.to_owned(),
        query: None,
        body: Vec::new(),
        headers: Vec::new(),
        authorization: None,
        if_none_match: None,
    }
}

fn post_request(path: &str, body: serde_json::Value) -> crate::http::Request {
    crate::http::Request {
        method: "POST".to_owned(),
        path: path.to_owned(),
        query: None,
        body: body.to_string().into_bytes(),
        headers: Vec::new(),
        authorization: None,
        if_none_match: None,
    }
}

fn assert_active_pause_state(service: &crate::gateway::core::Service) {
    let m_active = service.route("britton-desktop", &get_request("/v1/machines"), 1_000);
    assert_eq!(m_active.status, 200);
    let s_active = service.route("britton-desktop", &get_request("/v1/snapshot"), 1_000);
    assert_eq!(s_active.status, 200);
    assert_eq!(m_active.body.pointer("/machines/0/pause"), None);
    assert_eq!(s_active.body.pointer("/machines/machines/0/pause"), None);
    assert_eq!(
        s_active.body.pointer("/scheduling/pauses/britton-desktop"),
        Some(&serde_json::json!("Active"))
    );
}

fn assert_paused_state(service: &crate::gateway::core::Service) {
    let paused = service.route(
        "britton-desktop",
        &post_request(
            "/v1/machines/britton-desktop/pause",
            serde_json::json!({ "reason": "kernel upgrade" }),
        ),
        2_000,
    );
    assert_eq!(paused.status, 200, "{}", paused.body);
    let m_paused = service.route("britton-desktop", &get_request("/v1/machines"), 2_100);
    let s_paused = service.route("britton-desktop", &get_request("/v1/snapshot"), 2_100);
    assert_eq!(
        m_paused.body.pointer("/machines/0/pause/Paused/reason"),
        Some(&serde_json::json!("kernel upgrade"))
    );
    assert_eq!(
        m_paused.body.pointer("/machines/0/pause"),
        s_paused.body.pointer("/scheduling/pauses/britton-desktop")
    );
    assert_eq!(
        s_paused.body.pointer("/machines/machines/0/pause"),
        s_paused.body.pointer("/scheduling/pauses/britton-desktop")
    );
    assert_eq!(
        m_paused.body.pointer("/machines/0/draining"),
        Some(&serde_json::json!(true))
    );
}

fn assert_resumed_state(service: &crate::gateway::core::Service) {
    let resumed = service.route(
        "britton-desktop",
        &post_request("/v1/machines/britton-desktop/resume", serde_json::json!({})),
        3_000,
    );
    assert_eq!(resumed.status, 200, "{}", resumed.body);
    let m_resumed = service.route("britton-desktop", &get_request("/v1/machines"), 3_100);
    let s_resumed = service.route("britton-desktop", &get_request("/v1/snapshot"), 3_100);
    assert_eq!(m_resumed.body.pointer("/machines/0/pause"), None);
    assert_eq!(
        s_resumed.body.pointer("/scheduling/pauses/britton-desktop"),
        Some(&serde_json::json!("Active"))
    );
    assert_eq!(
        m_resumed.body.pointer("/machines/0/draining"),
        Some(&serde_json::json!(false))
    );
}

fn assert_cairn_forbidden_response() {
    let forbidden = crate::gateway::core::diag::mappers::cairn_error_response(
        crate::cairn_lifecycle::CairnError::Forbidden {
            code: "cairn_checkout_readonly",
            message: "checkout is read-only".to_owned(),
        },
    );
    assert_eq!(forbidden.status, 403);
    assert_eq!(
        forbidden.body.get("code"),
        Some(&serde_json::json!("cairn_checkout_readonly"))
    );
    assert_eq!(
        forbidden.body.get("error"),
        Some(&serde_json::json!("checkout is read-only"))
    );
}

#[test]
fn machine_pause_state_is_consistent_across_machines_and_snapshot() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
    let service = super::test_service(dir.path())?;
    assert_active_pause_state(&service);
    assert_paused_state(&service);
    assert_resumed_state(&service);
    assert_cairn_forbidden_response();
    Ok(())
}
