pub(crate) fn post_coord(
    service: &kiln_fleet::api::Service,
    path: &str,
    body: serde_json::Value,
    at_ms: u64,
) -> kiln_fleet::http::Response {
    service.route(
        crate::support::harness::COORDINATOR,
        &crate::support::harness::request("POST", path, Some(body)),
        at_ms,
    )
}

pub(crate) fn check_create_and_read_gates(
    service: &kiln_fleet::api::Service,
    admin_auth: &str,
    read_auth: &str,
    remote_ip: std::net::IpAddr,
) {
    let created = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/cairn/create",
            Some(serde_json::json!({
                "repository": "onix/cairn-app",
                "change_id": "add-router",
                "request": "Add typed HTTP router",
                "domain": "fleet",
            })),
            Some(admin_auth),
        ),
    );
    assert_eq!(created.status, 201, "{}", created.body);
    assert_eq!(
        crate::support::harness::text(&created.body, "/outcome"),
        "created"
    );
    assert_eq!(
        crate::support::harness::text(&created.body, "/change/stage"),
        "proposal"
    );

    let list_read = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "GET",
            "/v1/cairn/changes?repository=onix/cairn-app",
            None,
            Some(read_auth),
        ),
    );
    assert_eq!(list_read.status, 200, "{}", list_read.body);
    assert_eq!(
        list_read
            .body
            .get("changes")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(1)
    );
    let forbidden = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/cairn/artifact",
            Some(serde_json::json!({
                "repository": "onix/cairn-app",
                "change_id": "add-router",
                "artifact": "design",
                "content": "forbidden",
            })),
            Some(read_auth),
        ),
    );
    assert_eq!(forbidden.status, 403);
}

pub(crate) fn check_gate_fail_and_artifacts(service: &kiln_fleet::api::Service) {
    let gate_fail = post_coord(
        service,
        "/v1/cairn/promote",
        serde_json::json!({
            "repository": "onix/cairn-app",
            "change_id": "add-router",
            "priority": 75,
            "interactive": true,
            "permitted_paths": ["crates/kiln-fleet"],
            "budget_attempts": 2,
        }),
        2_000,
    );
    assert_eq!(gate_fail.status, 400, "{}", gate_fail.body);
    assert_eq!(
        crate::support::harness::text(&gate_fail.body, "/code"),
        "cairn_gates_failed"
    );

    let design_up = post_coord(
        service,
        "/v1/cairn/artifact",
        serde_json::json!({
            "repository": "onix/cairn-app",
            "change_id": "add-router",
            "artifact": "design",
            "content": "# Design\nPure router core.",
        }),
        2_100,
    );
    assert_eq!(design_up.status, 200);
    assert_eq!(
        crate::support::harness::text(&design_up.body, "/change/stage"),
        "design"
    );

    let tasks_up = post_coord(
        service,
        "/v1/cairn/artifact",
        serde_json::json!({
            "repository": "onix/cairn-app",
            "change_id": "add-router",
            "artifact": "tasks",
            "content": "- [x] Design\n- [ ] Implement router\n",
        }),
        2_200,
    );
    assert_eq!(tasks_up.status, 200);
    assert_eq!(
        crate::support::harness::text(&tasks_up.body, "/change/stage"),
        "ready"
    );
    assert_eq!(
        tasks_up.body.pointer("/change/task_done"),
        Some(&serde_json::json!(1))
    );
    assert_eq!(
        tasks_up.body.pointer("/change/task_total"),
        Some(&serde_json::json!(2))
    );
}

pub(crate) fn check_validate_detail_and_deps(
    service: &kiln_fleet::api::Service,
    read_auth: &str,
    remote_ip: std::net::IpAddr,
) {
    let validated = post_coord(
        service,
        "/v1/cairn/validate",
        serde_json::json!({ "repository": "onix/cairn-app", "change_id": "add-router" }),
        2_300,
    );
    assert_eq!(validated.status, 200);
    assert_eq!(validated.body.get("passed"), Some(&serde_json::json!(true)));

    let detail = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "GET",
            "/v1/cairn/detail?repository=onix/cairn-app&change=add-router",
            None,
            Some(read_auth),
        ),
    );
    assert_eq!(detail.status, 200, "{}", detail.body);
    assert_eq!(
        detail
            .body
            .get("task_items")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(2)
    );
    check_cairn_deps(service);
}

fn check_cairn_deps(service: &kiln_fleet::api::Service) {
    let base_created = post_coord(
        service,
        "/v1/cairn/create",
        serde_json::json!({
            "repository": "onix/cairn-app",
            "change_id": "base-core",
            "request": "Base core",
        }),
        2_400,
    );
    assert_eq!(base_created.status, 201);
    let dep_add = post_coord(
        service,
        "/v1/cairn/depend",
        serde_json::json!({
            "repository": "onix/cairn-app",
            "change_id": "add-router",
            "dependency": "base-core",
            "action": "add",
        }),
        2_500,
    );
    assert_eq!(dep_add.status, 200, "{}", dep_add.body);
    assert_eq!(
        dep_add.body.get("depends_on"),
        Some(&serde_json::json!(["base-core"]))
    );

    let dep_cycle = post_coord(
        service,
        "/v1/cairn/depend",
        serde_json::json!({
            "repository": "onix/cairn-app",
            "change_id": "base-core",
            "dependency": "add-router",
            "action": "add",
        }),
        2_600,
    );
    assert_eq!(dep_cycle.status, 409);
}
