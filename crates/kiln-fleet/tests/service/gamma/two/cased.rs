fn assert_work_admit_denied(
    item: &crate::support::harness::Fixture,
    remote_ip: std::net::IpAddr,
    ro_auth: &str,
) {
    let peer_denied = item.call(
        crate::support::harness::PEER,
        "POST",
        "/v1/work/admit",
        Some(serde_json::json!({
            "repository": crate::support::harness::REPOSITORY,
            "title": "unauth",
            "requested_outcome": "denied",
            "priority": 50,
            "permitted_paths": ["crates/kiln-fleet"],
            "interactive": true,
            "budget_attempts": 2
        })),
    );
    assert_eq!(peer_denied.status, 403);
    let ro_denied = item.service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/work/admit",
            Some(serde_json::json!({
                "repository": crate::support::harness::REPOSITORY,
                "title": "unauth",
                "requested_outcome": "denied"
            })),
            Some(ro_auth),
        ),
    );
    assert_eq!(ro_denied.status, 403);
}

fn assert_work_admit_invalid(
    item: &crate::support::harness::Fixture,
    remote_ip: std::net::IpAddr,
    admin_auth: &str,
) {
    for bad_body in [
        serde_json::json!({
            "repository": "unknown/repo",
            "title": "bad repo",
            "requested_outcome": "x",
            "priority": 50,
            "permitted_paths": [],
            "interactive": true,
            "budget_attempts": 2
        }),
        serde_json::json!({
            "repository": crate::support::harness::REPOSITORY,
            "title": "bad prio",
            "requested_outcome": "x",
            "priority": 256,
            "permitted_paths": [],
            "interactive": true,
            "budget_attempts": 2
        }),
        serde_json::json!({
            "repository": crate::support::harness::REPOSITORY,
            "title": "bad path",
            "requested_outcome": "x",
            "priority": 50,
            "permitted_paths": ["../escape"],
            "interactive": true,
            "budget_attempts": 2
        }),
    ] {
        let resp = item.service.handle(
            remote_ip,
            &crate::support::bearer::authed_request(
                "POST",
                "/v1/work/admit",
                Some(bad_body),
                Some(admin_auth),
            ),
        );
        assert_eq!(resp.status, 400, "{}", resp.body);
    }
}

fn admit_work_item(
    item: &crate::support::harness::Fixture,
    remote_ip: std::net::IpAddr,
    admin_auth: &str,
) -> String {
    let admitted = item.service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/work/admit",
            Some(serde_json::json!({
                "repository": crate::support::harness::REPOSITORY,
                "title": "Fix operator queue",
                "requested_outcome": "Wire actionable controls",
                "priority": 40,
                "permitted_paths": ["crates/kiln-fleet"],
                "interactive": false,
                "budget_attempts": 1
            })),
            Some(admin_auth),
        ),
    );
    assert_eq!(admitted.status, 201, "{}", admitted.body);
    assert_eq!(
        crate::support::harness::text(&admitted.body, "/outcome"),
        "admitted"
    );
    let work_id_1 = crate::support::harness::text(&admitted.body, "/work_id").to_owned();

    let work_list = item.call(
        crate::support::harness::COORDINATOR,
        "GET",
        "/v1/work",
        None,
    );
    assert_eq!(work_list.status, 200);
    assert_eq!(
        crate::support::harness::text(&work_list.body, "/ranked/0/identity"),
        work_id_1.as_str()
    );
    assert_eq!(
        crate::support::harness::text(&work_list.body, "/ranked/0/requested_outcome"),
        "Wire actionable controls"
    );
    assert_eq!(
        work_list.body.pointer("/ranked/0/revision"),
        Some(&serde_json::json!(1))
    );
    assert_eq!(
        work_list.body.pointer("/ranked/0/permitted_paths"),
        Some(&serde_json::json!(["crates/kiln-fleet"]))
    );
    work_id_1
}

fn exhaust_work_item(
    item: &crate::support::harness::Fixture,
) -> crate::support::harness::TestResult {
    let snapshot = item.call(
        crate::support::harness::COORDINATOR,
        "GET",
        "/v1/snapshot?slim=false",
        None,
    );
    assert_eq!(snapshot.status, 200);
    assert_eq!(
        crate::support::harness::text(&snapshot.body, "/work/ranked/0/requested_outcome"),
        "Wire actionable controls"
    );
    assert_eq!(
        snapshot.body.pointer("/work/ranked/0/revision"),
        Some(&serde_json::json!(1))
    );

    {
        let mut implementer = item.service.store.open_coordinator()?;
        let claimed = implementer
            .claim_next(2_000, 10_000)?
            .ok_or("expected claim")?;
        implementer.block(&claimed.identity, claimed.fence, 2_100, "failed")?;
    }
    let exhausted_view = item.call(
        crate::support::harness::COORDINATOR,
        "GET",
        "/v1/work",
        None,
    );
    assert_eq!(
        exhausted_view.body.pointer("/ranked/0/exhausted"),
        Some(&serde_json::json!(true))
    );
    Ok(())
}

#[test]
fn work_queue_operator_endpoints_admit_reprioritize_reset_budget_promote_and_cancel()
-> crate::support::harness::TestResult {
    let item = crate::support::harness::fixture()?;
    let remote_ip: std::net::IpAddr = "203.0.113.42".parse()?;
    let admin_auth = crate::support::bearer::mint_token(
        &item.service,
        "cockpit-admin",
        "cockpit-admin",
        "admin",
    )?;
    let ro_auth =
        crate::support::bearer::mint_token(&item.service, "observer", "observer", "read_only")?;

    assert_work_admit_denied(&item, remote_ip, &ro_auth);
    assert_work_admit_invalid(&item, remote_ip, &admin_auth);
    let work_id_1 = admit_work_item(&item, remote_ip, &admin_auth);
    exhaust_work_item(&item)?;
    super::casee::verify_reset_reprioritize_promote_and_cancel(
        &item,
        remote_ip,
        &admin_auth,
        &work_id_1,
    );
    Ok(())
}
