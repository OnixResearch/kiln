pub(crate) struct Users {
    pub(crate) remote: std::net::IpAddr,
    pub(crate) alice: String,
    pub(crate) bob: String,
    pub(crate) admin: String,
}

fn post_as(
    service: &kiln_fleet::api::Service,
    ip: std::net::IpAddr,
    path: &str,
    body: serde_json::Value,
    auth: &str,
) -> kiln_fleet::http::Response {
    service.handle(
        ip,
        &crate::support::bearer::authed_request("POST", path, Some(body), Some(auth)),
    )
}

pub(crate) fn check_floor_control(service: &kiln_fleet::api::Service, users: &Users) {
    // 2. Floor control: Alice acquires -> Bob gets 409 on acquire & send -> Bob gets 403 on force -> Admin steals with force.
    let peer = crate::support::harness::PEER;
    let acquire = format!("/v1/machines/{peer}/windows/t5x/control/acquire");

    let acq_alice = post_as(
        service,
        users.remote,
        &acquire,
        serde_json::json!({}),
        &users.alice,
    );
    assert_eq!(acq_alice.status, 200, "{}", acq_alice.body);
    assert_eq!(
        acq_alice.body.get("controller"),
        Some(&serde_json::json!("alice@onix.dev"))
    );
    assert_eq!(acq_alice.body.get("fence"), Some(&serde_json::json!(1)));

    let acq_bob = post_as(
        service,
        users.remote,
        &acquire,
        serde_json::json!({}),
        &users.bob,
    );
    assert_eq!(acq_bob.status, 409, "{}", acq_bob.body);
    assert_eq!(
        acq_bob.body.get("code"),
        Some(&serde_json::json!("fleet_pane_control_conflict"))
    );
    assert_eq!(
        acq_bob.body.get("holder"),
        Some(&serde_json::json!("alice@onix.dev"))
    );

    let send_bob = post_as(
        service,
        users.remote,
        &format!("/v1/machines/{peer}/windows/t5x/send"),
        serde_json::json!({ "text": "echo hi\n" }),
        &users.bob,
    );
    assert_eq!(send_bob.status, 409, "{}", send_bob.body);
    check_force_takeover(service, users, &acquire);
}

fn check_force_takeover(service: &kiln_fleet::api::Service, users: &Users, acquire: &str) {
    let force_bob = post_as(
        service,
        users.remote,
        acquire,
        serde_json::json!({ "force": true }),
        &users.bob,
    );
    assert_eq!(force_bob.status, 403, "{}", force_bob.body);
    assert_eq!(
        force_bob.body.get("code"),
        Some(&serde_json::json!("fleet_pane_force_admin"))
    );

    let force_admin = post_as(
        service,
        users.remote,
        acquire,
        serde_json::json!({ "force": true }),
        &users.admin,
    );
    assert_eq!(force_admin.status, 200, "{}", force_admin.body);
    assert_eq!(
        force_admin.body.get("controller"),
        Some(&serde_json::json!("admin@onix.dev"))
    );
    assert_eq!(force_admin.body.get("fence"), Some(&serde_json::json!(2)));
}

pub(crate) fn check_stream_observer_and_release(service: &kiln_fleet::api::Service, users: &Users) {
    let peer = crate::support::harness::PEER;
    let ctrl = format!("/v1/machines/{peer}/windows/t5x/control");
    let release = format!("{ctrl}/release");

    let stream_resp = service.handle(
        users.remote,
        &crate::support::bearer::authed_request(
            "GET",
            &format!("/v1/machines/{peer}/windows/t5x/stream?history=200&observe=true"),
            None,
            Some(&users.bob),
        ),
    );
    assert_eq!(stream_resp.status, 200);
    assert!(
        stream_resp
            .sse
            .as_deref()
            .is_some_and(|s| s.contains("event: fallback")),
        "{stream_resp:?}"
    );

    let state = service.handle(
        users.remote,
        &crate::support::bearer::authed_request("GET", &ctrl, None, Some(&users.bob)),
    );
    assert_eq!(state.status, 200, "{}", state.body);
    assert_eq!(
        state.body.get("observer_count"),
        Some(&serde_json::json!(1))
    );
    assert_eq!(
        state.body.get("observers"),
        Some(&serde_json::json!(["bob@onix.dev"]))
    );

    // Non-holder release without admin force fails with 409; holder release succeeds.
    let rel_bob = post_as(
        service,
        users.remote,
        &release,
        serde_json::json!({}),
        &users.bob,
    );
    assert_eq!(rel_bob.status, 409, "{}", rel_bob.body);

    let rel_admin = post_as(
        service,
        users.remote,
        &release,
        serde_json::json!({}),
        &users.admin,
    );
    assert_eq!(rel_admin.status, 200, "{}", rel_admin.body);
    assert!(
        rel_admin
            .body
            .get("controller")
            .is_none_or(serde_json::Value::is_null)
    );
}

pub(crate) fn check_presence(
    service: &kiln_fleet::api::Service,
    users: &Users,
) -> crate::support::harness::TestResult {
    // 3. Presence list & heartbeat + invalid empty view -> 400.
    let bad = post_as(
        service,
        users.remote,
        "/v1/presence",
        serde_json::json!({ "view": "   " }),
        &users.alice,
    );
    assert_eq!(bad.status, 400);

    let hb = post_as(
        service,
        users.remote,
        "/v1/presence",
        serde_json::json!({
            "view": "terminals",
            "machine": crate::support::harness::PEER,
            "pane_id": "t5x"
        }),
        &users.alice,
    );
    assert_eq!(hb.status, 200, "{}", hb.body);
    let listed = service.handle(
        users.remote,
        &crate::support::bearer::authed_request("GET", "/v1/presence", None, Some(&users.bob)),
    );
    assert_eq!(listed.status, 200, "{}", listed.body);
    let entries = listed
        .body
        .get("entries")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing presence entries")?;
    for principal in ["alice@onix.dev", "bob@onix.dev"] {
        assert!(
            entries.iter().any(|entry| {
                entry.get("principal") == Some(&serde_json::json!(principal))
                    && entry.get("pane_id") == Some(&serde_json::json!("t5x"))
            }),
            "{entries:?}"
        );
    }
    Ok(())
}
