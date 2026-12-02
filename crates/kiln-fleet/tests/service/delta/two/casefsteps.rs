pub(crate) fn admit_two_items(
    service: &kiln_fleet::api::Service,
    remote_ip: std::net::IpAddr,
    alice_auth: &str,
    bob_auth: &str,
) -> String {
    // 1. Admit two work items under different tenants & owners.
    let w1 = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/work/admit",
            Some(serde_json::json!({
                "repository": "onix/kiln",
                "title": "alpha task",
                "requested_outcome": "ship alpha",
                "priority": 40,
                "tenant": "team-alpha"
            })),
            Some(alice_auth),
        ),
    );
    assert_eq!(w1.status, 201, "{}", w1.body);
    let w1_id = crate::support::harness::text(&w1.body, "/work_id").to_owned();

    let w2 = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/work/admit",
            Some(serde_json::json!({
                "repository": "onix/kiln",
                "title": "beta task",
                "requested_outcome": "ship beta",
                "priority": 60,
                "tenant": "team-beta"
            })),
            Some(bob_auth),
        ),
    );
    assert_eq!(w2.status, 201, "{}", w2.body);
    w1_id
}

pub(crate) fn check_work_filters_and_etags(
    service: &kiln_fleet::api::Service,
    loopback: std::net::IpAddr,
    remote_ip: std::net::IpAddr,
    alice_auth: &str,
) -> crate::support::harness::TestResult {
    // 2. Scoped filters on GET /v1/work (?tenant=, ?owner=, ?mine=true, ?repo=).
    let alpha_only = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "GET",
            "/v1/work?tenant=team-alpha",
            None,
            Some(alice_auth),
        ),
    );
    assert_eq!(alpha_only.status, 200, "{}", alpha_only.body);
    assert_eq!(
        alpha_only.body.get("total_ranked"),
        Some(&serde_json::json!(1))
    );
    assert_eq!(
        alpha_only.body.pointer("/ranked/0/tenant"),
        Some(&serde_json::json!("team-alpha"))
    );

    let mine_alice = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "GET",
            "/v1/work?mine=true",
            None,
            Some(alice_auth),
        ),
    );
    assert_eq!(mine_alice.status, 200, "{}", mine_alice.body);
    assert_eq!(
        mine_alice.body.get("total_ranked"),
        Some(&serde_json::json!(1))
    );
    assert_eq!(
        mine_alice.body.pointer("/ranked/0/owner"),
        Some(&serde_json::json!("alice@onix.dev"))
    );

    // 3. ETag / 304 Not Modified on /v1/snapshot, /v1/work, /v1/projects, /v1/cairn/changes.
    for path in [
        "/v1/snapshot",
        "/v1/work",
        "/v1/projects",
        "/v1/cairn/changes",
    ] {
        let first = service.handle(
            loopback,
            &crate::support::harness::request("GET", path, None),
        );
        assert_eq!(first.status, 200, "{path}: {}", first.body);
        let etag = first
            .etag
            .as_deref()
            .map(str::to_owned)
            .ok_or_else(|| format!("missing ETag for {path}"))?;
        let mut conditional = crate::support::harness::request("GET", path, None);
        conditional.if_none_match = Some(etag);
        let second = service.handle(loopback, &conditional);
        assert_eq!(second.status, 304, "expected 304 for {path}");
    }
    Ok(())
}

pub(crate) fn check_rv_cas(
    service: &kiln_fleet::api::Service,
    loopback: std::net::IpAddr,
    remote_ip: std::net::IpAddr,
    alice_auth: &str,
    w1_id: &str,
) -> crate::support::harness::TestResult {
    // 4. CAS 409 on POST /v1/work/{id}/priority and POST /v1/projects/enroll.
    let snap = service.handle(
        loopback,
        &crate::support::harness::request("GET", "/v1/snapshot", None),
    );
    let current_rv = snap
        .body
        .get("head_rv")
        .and_then(serde_json::Value::as_u64)
        .ok_or("missing head_rv")?;

    let stale_prio = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            &format!("/v1/work/{w1_id}/priority"),
            Some(serde_json::json!({ "priority": 80, "expected_rv": current_rv + 99 })),
            Some(alice_auth),
        ),
    );
    assert_eq!(stale_prio.status, 409, "{}", stale_prio.body);
    assert_eq!(
        stale_prio.body.get("code"),
        Some(&serde_json::json!("fleet_cas_conflict"))
    );
    assert_eq!(
        stale_prio.body.get("current_rv"),
        Some(&serde_json::json!(current_rv))
    );

    let ok_prio = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            &format!("/v1/work/{w1_id}/priority"),
            Some(serde_json::json!({ "priority": 80, "expected_rv": current_rv })),
            Some(alice_auth),
        ),
    );
    assert_eq!(ok_prio.status, 200, "{}", ok_prio.body);

    let stale_enroll = service.handle(
        loopback,
        &crate::support::harness::request(
            "POST",
            "/v1/projects/enroll",
            Some(serde_json::json!({
                "repository": "onix/cas-test",
                "mode": "observed",
                "expected_rv": current_rv + 77
            })),
        ),
    );
    assert_eq!(stale_enroll.status, 409, "{}", stale_enroll.body);
    assert_eq!(
        stale_enroll.body.get("code"),
        Some(&serde_json::json!("fleet_cas_conflict"))
    );
    Ok(())
}
