#[test]
fn cairn_sync_and_slurm_dag_bridge_enforce_operator_role() {
    let viewer = crate::access::Principal {
        id: "viewer:v".into(),
        label: "Viewer".into(),
        role: crate::engine::Role::Viewer,
        agent: None,
    };
    let operator = crate::access::Principal {
        id: "local:operator".into(),
        label: "Operator".into(),
        role: crate::engine::Role::Operator,
        agent: None,
    };
    let sync_req = super::one::parse(
        b"POST /api/fleet/projects/sync-cairns HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{}",
    )
    .unwrap_or_else(|_| unreachable!());
    let dag_raw = b"POST /api/fleet/slurm/cairn-dag/launch HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: 34\r\n\r\n{\"repository\":\"onixresearch/kiln\"}";
    let dag_req = crate::server::wire::framing::read_request(
        &mut std::io::Cursor::new(dag_raw.as_slice()),
        1024,
        1024,
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        crate::server::dispatch::bridge::fleet_bridge_call(&sync_req, false, None, &viewer).err(),
        Some((403, "fleet_operator"))
    );
    assert_eq!(
        crate::server::dispatch::bridge::fleet_bridge_call(&dag_req, false, None, &viewer).err(),
        Some((403, "fleet_operator"))
    );
    assert_eq!(
        crate::server::dispatch::bridge::fleet_bridge_call(&sync_req, false, None, &operator)
            .map(|r| r.status),
        Ok(503)
    );
    assert_eq!(
        crate::server::dispatch::bridge::fleet_bridge_call(&dag_req, false, None, &operator)
            .map(|r| r.status),
        Ok(503)
    );
}

#[test]
fn default_strict_csp_head_response_and_bearer_filter_work() {
    let default_resp = crate::engine::ApiResponse {
        status: 200,
        content_type: "text/plain; charset=utf-8",
        body: b"ok".to_vec(),
        download_name: None,
        headers: Vec::new(),
    };
    let mut default_wire = Vec::new();
    assert!(crate::server::wire::framing::write_response(&mut default_wire, default_resp).is_ok());
    let default_head = String::from_utf8_lossy(&default_wire);
    assert!(
        default_head.contains("form-action 'none'"),
        "{default_head}"
    );

    let head_resp = crate::engine::ApiResponse {
        status: 200,
        content_type: "application/json",
        body: b"{\"status\":\"ok\"}".to_vec(),
        download_name: None,
        headers: Vec::new(),
    };
    let mut head_wire = Vec::new();
    assert!(
        crate::server::wire::framing::write_response_with_body(&mut head_wire, head_resp, false)
            .is_ok()
    );
    let head_text = String::from_utf8_lossy(&head_wire);
    assert!(head_text.contains("Content-Length: 15\r\n"), "{head_text}");
    assert!(head_text.ends_with("\r\n\r\n"), "{head_text}");
    assert!(!head_text.contains("{\"status\":\"ok\"}"), "{head_text}");

    assert!(crate::server::dispatch::bridge::is_fleet_api_bearer(
        "Bearer kiln_abc123"
    ));
    assert!(crate::server::dispatch::bridge::is_fleet_api_bearer(
        "bearer kiln_test"
    ));
    assert!(!crate::server::dispatch::bridge::is_fleet_api_bearer(
        &format!("Bearer {}", "a".repeat(64))
    ));
    assert!(!crate::server::dispatch::bridge::is_fleet_api_bearer(
        "Basic dXNlcjpwYXNz"
    ));
    assert!(!crate::server::dispatch::bridge::is_fleet_api_bearer(""));
}
