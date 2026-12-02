pub(crate) struct HcActors {
    pub(crate) remote_ip: std::net::IpAddr,
    pub(crate) alice_auth: String,
    pub(crate) bob_auth: String,
    pub(crate) ro_auth: String,
    pub(crate) admin_auth: String,
}

fn get_as(
    service: &kiln_fleet::api::Service,
    ip: std::net::IpAddr,
    path: &str,
    auth: &str,
) -> kiln_fleet::http::Response {
    service.handle(
        ip,
        &crate::support::bearer::authed_request("GET", path, None, Some(auth)),
    )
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

pub(crate) fn check_initial_and_negative_reg(
    service: &kiln_fleet::api::Service,
    actors: &HcActors,
    alice_sock: &str,
) -> crate::support::harness::TestResult<u64> {
    let list0 = get_as(
        service,
        actors.remote_ip,
        "/v1/hc/connections",
        &actors.alice_auth,
    );
    assert_eq!(list0.status, 200, "{}", list0.body);
    let initial_rv = list0
        .body
        .get("rv")
        .and_then(serde_json::Value::as_u64)
        .ok_or("missing rv")?;
    let etag = list0
        .etag
        .as_deref()
        .map(str::to_owned)
        .ok_or("missing ETag")?;
    assert_eq!(
        list0
            .body
            .get("connections")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(1)
    );
    let mut req_304 = crate::support::bearer::authed_request(
        "GET",
        "/v1/hc/connections",
        None,
        Some(&actors.alice_auth),
    );
    req_304.if_none_match = Some(etag);
    assert_eq!(service.handle(actors.remote_ip, &req_304).status, 304);
    check_negative_registrations(service, actors, alice_sock, initial_rv);
    Ok(initial_rv)
}

fn check_negative_registrations(
    service: &kiln_fleet::api::Service,
    actors: &HcActors,
    alice_sock: &str,
    initial_rv: u64,
) {
    let ro_reg = post_as(
        service,
        actors.remote_ip,
        "/v1/hc/connections/register",
        serde_json::json!({ "id": "ro-conn", "label": "RO" }),
        &actors.ro_auth,
    );
    assert_eq!(ro_reg.status, 403, "{}", ro_reg.body);
    let hijack = post_as(
        service,
        actors.remote_ip,
        "/v1/hc/connections/register",
        serde_json::json!({ "id": "bob-hijack", "label": "Hijack", "owner": "bob@onix.dev" }),
        &actors.alice_auth,
    );
    assert_eq!(hijack.status, 403, "{}", hijack.body);
    let reserved = post_as(
        service,
        actors.remote_ip,
        "/v1/hc/connections/register",
        serde_json::json!({ "id": "all", "label": "Override All" }),
        &actors.alice_auth,
    );
    assert_eq!(reserved.status, 400, "{}", reserved.body);
    let bad_cas = post_as(
        service,
        actors.remote_ip,
        "/v1/hc/connections/register",
        serde_json::json!({
            "id": "alice-local",
            "label": "Alice Local",
            "machine": crate::support::harness::COORDINATOR,
            "socket_path": alice_sock,
            "expected_rv": initial_rv + 42
        }),
        &actors.alice_auth,
    );
    assert_eq!(bad_cas.status, 409, "{}", bad_cas.body);
}

pub(crate) fn check_register_and_visibility(
    service: &kiln_fleet::api::Service,
    actors: &HcActors,
    alice_sock: &str,
    initial_rv: u64,
) -> crate::support::harness::TestResult<u64> {
    let reg = post_as(
        service,
        actors.remote_ip,
        "/v1/hc/connections/register",
        serde_json::json!({
            "id": "alice-local",
            "label": "Alice Local",
            "machine": crate::support::harness::COORDINATOR,
            "socket_path": alice_sock,
            "expected_rv": initial_rv
        }),
        &actors.alice_auth,
    );
    assert_eq!(reg.status, 201, "{}", reg.body);
    assert_eq!(reg.body.get("id"), Some(&serde_json::json!("alice-local")));
    assert_eq!(
        reg.body.get("owner"),
        Some(&serde_json::json!("alice@onix.dev"))
    );
    assert_eq!(reg.body.get("source"), Some(&serde_json::json!("dynamic")));

    let alice_list = get_as(
        service,
        actors.remote_ip,
        "/v1/hc/connections",
        &actors.alice_auth,
    );
    assert_eq!(alice_list.status, 200);
    let rv_after = alice_list
        .body
        .get("rv")
        .and_then(serde_json::Value::as_u64)
        .ok_or("missing rv after register")?;
    assert_eq!(rv_after, initial_rv + 1);
    assert_eq!(
        alice_list
            .body
            .get("connections")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(2)
    );
    check_bob_and_admin_visibility(service, actors);
    Ok(rv_after)
}

fn check_bob_and_admin_visibility(service: &kiln_fleet::api::Service, actors: &HcActors) {
    let bob_list = get_as(
        service,
        actors.remote_ip,
        "/v1/hc/connections",
        &actors.bob_auth,
    );
    assert_eq!(bob_list.status, 200);
    assert_eq!(
        bob_list
            .body
            .get("connections")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(1),
        "Bob must not see Alice's private hc connection"
    );

    let admin_list = get_as(
        service,
        actors.remote_ip,
        "/v1/hc/connections",
        &actors.admin_auth,
    );
    assert_eq!(admin_list.status, 200);
    assert_eq!(
        admin_list
            .body
            .get("connections")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(2)
    );
}

pub(crate) fn check_remove_flow(
    service: &kiln_fleet::api::Service,
    actors: &HcActors,
    initial_rv: u64,
    rv_after_reg: u64,
) {
    let rm_all = post_as(
        service,
        actors.remote_ip,
        "/v1/hc/connections/remove",
        serde_json::json!({ "id": "all" }),
        &actors.admin_auth,
    );
    assert_eq!(rm_all.status, 400, "{}", rm_all.body);
    let rm_bob = post_as(
        service,
        actors.remote_ip,
        "/v1/hc/connections/remove",
        serde_json::json!({ "id": "alice-local" }),
        &actors.bob_auth,
    );
    assert_eq!(rm_bob.status, 403, "{}", rm_bob.body);
    let rm_cas = post_as(
        service,
        actors.remote_ip,
        "/v1/hc/connections/remove",
        serde_json::json!({ "id": "alice-local", "expected_rv": initial_rv }),
        &actors.alice_auth,
    );
    assert_eq!(rm_cas.status, 409, "{}", rm_cas.body);
    let rm_ok = post_as(
        service,
        actors.remote_ip,
        "/v1/hc/connections/remove",
        serde_json::json!({ "id": "alice-local", "expected_rv": rv_after_reg }),
        &actors.alice_auth,
    );
    assert_eq!(rm_ok.status, 200, "{}", rm_ok.body);
    let after_rm = get_as(
        service,
        actors.remote_ip,
        "/v1/windows?connection=alice-local",
        &actors.alice_auth,
    );
    assert_eq!(after_rm.status, 404, "{}", after_rm.body);
}
