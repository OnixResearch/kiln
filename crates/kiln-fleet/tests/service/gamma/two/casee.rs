fn verify_work_reset_and_promote(
    item: &crate::support::harness::Fixture,
    remote_ip: std::net::IpAddr,
    admin_auth: &str,
    work_id_1: &str,
) -> String {
    let reset = item.service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            &format!("/v1/work/{work_id_1}/reset-budget"),
            Some(serde_json::json!({ "add_attempts": 2 })),
            Some(admin_auth),
        ),
    );
    assert_eq!(reset.status, 200, "{}", reset.body);
    assert_eq!(
        reset.body.get("budget_attempts"),
        Some(&serde_json::json!(3))
    );
    let work_id_2 = crate::support::harness::text(&reset.body, "/new_work_id").to_owned();

    let reprio = item.service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            &format!("/v1/work/{work_id_2}/priority"),
            Some(serde_json::json!({ "priority": 90 })),
            Some(admin_auth),
        ),
    );
    assert_eq!(reprio.status, 200, "{}", reprio.body);
    assert_eq!(reprio.body.get("priority"), Some(&serde_json::json!(90)));
    let work_id_3 = crate::support::harness::text(&reprio.body, "/new_work_id").to_owned();

    let promoted = item.service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            &format!("/v1/work/{work_id_3}/promote-fleet"),
            Some(serde_json::json!({
                "interactive": true,
                "permitted_paths": ["crates/kiln-fleet", "crates/kiln-implementer"]
            })),
            Some(admin_auth),
        ),
    );
    assert_eq!(promoted.status, 200, "{}", promoted.body);
    assert_eq!(
        promoted.body.get("interactive"),
        Some(&serde_json::json!(true))
    );
    crate::support::harness::text(&promoted.body, "/new_work_id").to_owned()
}

pub(super) fn verify_reset_reprioritize_promote_and_cancel(
    item: &crate::support::harness::Fixture,
    remote_ip: std::net::IpAddr,
    admin_auth: &str,
    work_id_1: &str,
) {
    let work_id_4 = verify_work_reset_and_promote(item, remote_ip, admin_auth, work_id_1);
    let updated_work = item.call(
        crate::support::harness::COORDINATOR,
        "GET",
        "/v1/work",
        None,
    );
    assert_eq!(
        updated_work.body.pointer("/ranked/0/exhausted"),
        Some(&serde_json::json!(false))
    );
    assert_eq!(
        updated_work.body.pointer("/ranked/0/priority"),
        Some(&serde_json::json!(90))
    );
    assert_eq!(
        updated_work.body.pointer("/ranked/0/interactive"),
        Some(&serde_json::json!(true))
    );
    assert_eq!(
        updated_work.body.pointer("/ranked/0/revision"),
        Some(&serde_json::json!(4))
    );

    let bad_cancel = item.call(
        crate::support::harness::COORDINATOR,
        "POST",
        &format!("/v1/work/{work_id_4}/cancel"),
        Some(serde_json::json!({ "reason": "   " })),
    );
    assert_eq!(bad_cancel.status, 400, "{}", bad_cancel.body);

    let cancelled = item.service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            &format!("/v1/work/{work_id_4}/cancel"),
            Some(serde_json::json!({ "reason": "superseded by operator" })),
            Some(admin_auth),
        ),
    );
    assert_eq!(cancelled.status, 200, "{}", cancelled.body);
    assert_eq!(
        crate::support::harness::text(&cancelled.body, "/outcome"),
        "cancelled"
    );

    let after_cancel = item.call(
        crate::support::harness::COORDINATOR,
        "GET",
        "/v1/work",
        None,
    );
    assert_eq!(
        after_cancel.body.pointer("/total_ranked"),
        Some(&serde_json::json!(0))
    );

    let repeat_cancel = item.call(
        crate::support::harness::COORDINATOR,
        "POST",
        &format!("/v1/work/{work_id_4}/cancel"),
        Some(serde_json::json!({ "reason": "twice" })),
    );
    assert_eq!(repeat_cancel.status, 404, "{}", repeat_cancel.body);
    assert_eq!(
        crate::support::harness::text(&repeat_cancel.body, "/code"),
        "fleet_work_not_found"
    );
}
