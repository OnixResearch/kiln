pub(crate) struct Addrs {
    pub(crate) loopback: std::net::IpAddr,
    pub(crate) remote: std::net::IpAddr,
}

pub(crate) fn check_whoami_roles(
    service: &kiln_fleet::api::Service,
    addrs: &Addrs,
    writer_auth: &str,
    ro_auth: &str,
) {
    // 1. GET /v1/whoami reflects role & capabilities accurately.
    let who_admin = service.handle(
        addrs.loopback,
        &crate::support::harness::request("GET", "/v1/whoami", None),
    );
    assert_eq!(who_admin.status, 200, "{}", who_admin.body);
    assert_eq!(
        who_admin.body.get("role"),
        Some(&serde_json::json!("admin"))
    );
    assert_eq!(
        who_admin.body.get("is_admin"),
        Some(&serde_json::json!(true))
    );
    assert_eq!(
        who_admin.body.get("can_manage_projects"),
        Some(&serde_json::json!(true))
    );

    let who_writer = service.handle(
        addrs.remote,
        &crate::support::bearer::authed_request("GET", "/v1/whoami", None, Some(writer_auth)),
    );
    assert_eq!(who_writer.status, 200, "{}", who_writer.body);
    assert_eq!(
        who_writer.body.get("principal"),
        Some(&serde_json::json!("alice@onix.dev"))
    );
    assert_eq!(
        who_writer.body.get("role"),
        Some(&serde_json::json!("repo_writer"))
    );
    assert_eq!(
        who_writer.body.get("can_mutate_work"),
        Some(&serde_json::json!(true))
    );
    assert_eq!(
        who_writer.body.get("can_write_cairn"),
        Some(&serde_json::json!(true))
    );
    assert_eq!(
        who_writer.body.get("can_control_panes"),
        Some(&serde_json::json!(true))
    );
    assert_eq!(
        who_writer.body.get("can_manage_projects"),
        Some(&serde_json::json!(false))
    );
    assert_eq!(
        who_writer.body.get("is_admin"),
        Some(&serde_json::json!(false))
    );

    check_ro_and_bad_token(service, addrs, ro_auth);
}

fn check_ro_and_bad_token(service: &kiln_fleet::api::Service, addrs: &Addrs, ro_auth: &str) {
    let who_ro = service.handle(
        addrs.remote,
        &crate::support::bearer::authed_request("GET", "/v1/whoami", None, Some(ro_auth)),
    );
    assert_eq!(who_ro.status, 200);
    assert_eq!(
        who_ro.body.get("role"),
        Some(&serde_json::json!("read_only"))
    );
    assert_eq!(
        who_ro.body.get("can_mutate_work"),
        Some(&serde_json::json!(false))
    );
    assert_eq!(
        who_ro.body.get("can_write_cairn"),
        Some(&serde_json::json!(false))
    );
    assert_eq!(
        who_ro.body.get("can_control_panes"),
        Some(&serde_json::json!(false))
    );

    // 2. Invalid Bearer token returns 401 Unauthorized (even from loopback!).
    let bad_tok = service.handle(
        addrs.loopback,
        &crate::support::bearer::authed_request(
            "GET",
            "/v1/whoami",
            None,
            Some("Bearer kiln_not_a_real_token_1234567890"),
        ),
    );
    assert_eq!(bad_tok.status, 401, "{}", bad_tok.body);
}

pub(crate) fn check_writer_rbac(
    service: &kiln_fleet::api::Service,
    remote: std::net::IpAddr,
    writer_auth: &str,
) {
    // 3. RepoWriter scoped to onix/kiln CAN admit in onix/kiln, CANNOT admit in onix/other or enroll.
    let admit_ok = service.handle(
        remote,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/work/admit",
            Some(serde_json::json!({
                "repository": "onix/kiln",
                "title": "scoped work",
                "requested_outcome": "allowed for alice",
                "tenant": "team-alpha"
            })),
            Some(writer_auth),
        ),
    );
    assert_eq!(admit_ok.status, 201, "{}", admit_ok.body);
    assert_eq!(
        admit_ok.body.get("owner"),
        Some(&serde_json::json!("alice@onix.dev"))
    );
    assert_eq!(
        admit_ok.body.get("tenant"),
        Some(&serde_json::json!("team-alpha"))
    );

    let admit_other = service.handle(
        remote,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/work/admit",
            Some(serde_json::json!({
                "repository": "onix/other",
                "title": "cross-repo work",
                "requested_outcome": "must fail"
            })),
            Some(writer_auth),
        ),
    );
    assert_eq!(admit_other.status, 403, "{}", admit_other.body);

    let enroll_denied = service.handle(
        remote,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/projects/enroll",
            Some(serde_json::json!({ "repository": "onix/third", "mode": "observed" })),
            Some(writer_auth),
        ),
    );
    assert_eq!(enroll_denied.status, 403, "{}", enroll_denied.body);
}
