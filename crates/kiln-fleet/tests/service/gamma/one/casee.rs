pub(super) fn verify_pause_resume_reorder(
    service: &kiln_fleet::api::Service,
    remote_ip: std::net::IpAddr,
    admin_auth: &str,
) {
    let paused = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/merge-train/pause",
            Some(serde_json::json!({
                "actor": "zulip:britton",
                "reason": "investigating ci flake"
            })),
            Some(admin_auth),
        ),
    );
    assert_eq!(paused.status, 200, "{}", paused.body);
    assert_eq!(
        paused.body.pointer("/status/paused"),
        Some(&serde_json::json!(true))
    );
    assert_eq!(
        paused.body.pointer("/status/paused_by"),
        Some(&serde_json::json!("zulip:britton"))
    );
    assert_eq!(
        paused.body.pointer("/status/paused_reason"),
        Some(&serde_json::json!("investigating ci flake"))
    );

    let resumed = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/merge-train/resume",
            Some(serde_json::json!({ "actor": "zulip:britton" })),
            Some(admin_auth),
        ),
    );
    assert_eq!(resumed.status, 200, "{}", resumed.body);
    assert_eq!(
        resumed.body.pointer("/status/paused"),
        Some(&serde_json::json!(false))
    );
    assert_eq!(
        resumed.body.pointer("/status/paused_by"),
        Some(&serde_json::Value::Null)
    );

    let reordered = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/merge-train/reorder",
            Some(serde_json::json!({
                "pr_number": 102,
                "new_position": 1,
                "actor": "zulip:britton"
            })),
            Some(admin_auth),
        ),
    );
    assert_eq!(reordered.status, 200, "{}", reordered.body);
    assert_eq!(
        reordered.body.pointer("/status/queue/0/entry/pr_number"),
        Some(&serde_json::json!(102))
    );
    assert_eq!(
        reordered.body.pointer("/status/queue/1/entry/pr_number"),
        Some(&serde_json::json!(101))
    );
}

pub(super) fn verify_dequeue_and_pause(
    service: &kiln_fleet::api::Service,
    remote_ip: std::net::IpAddr,
    admin_auth: &str,
) {
    let dequeued = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/merge-train/dequeue",
            Some(serde_json::json!({
                "pr_number": 101,
                "actor": "zulip:britton",
                "reason": "author requested changes"
            })),
            Some(admin_auth),
        ),
    );
    assert_eq!(dequeued.status, 200, "{}", dequeued.body);
    assert_eq!(
        dequeued
            .body
            .pointer("/status/queue")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(1)
    );
    assert_eq!(
        dequeued.body.pointer("/status/queue/0/entry/pr_number"),
        Some(&serde_json::json!(102))
    );

    let pre_restart_pause = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/merge-train/pause",
            Some(serde_json::json!({
                "actor": "zulip:alice",
                "reason": "persist across restart"
            })),
            Some(admin_auth),
        ),
    );
    assert_eq!(pre_restart_pause.status, 200, "{}", pre_restart_pause.body);
}

pub(super) fn verify_reopened_status(
    document: &serde_json::Value,
    remote_ip: std::net::IpAddr,
    ro_auth: &str,
) -> crate::support::harness::TestResult {
    let cfg_reopen = kiln_fleet::config::FleetConfig::from_json(&serde_json::to_vec(document)?)?;
    let mut reopened = kiln_fleet::api::Service::new(cfg_reopen)?;
    reopened.clock = || 105_000;
    let after_reopen = reopened.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "GET",
            "/v1/merge-train/status",
            None,
            Some(ro_auth),
        ),
    );
    assert_eq!(after_reopen.status, 200, "{}", after_reopen.body);
    assert_eq!(
        after_reopen.body.get("paused"),
        Some(&serde_json::json!(true))
    );
    assert_eq!(
        after_reopen.body.get("paused_by"),
        Some(&serde_json::json!("zulip:alice"))
    );
    assert_eq!(
        after_reopen.body.get("paused_reason"),
        Some(&serde_json::json!("persist across restart"))
    );
    assert_eq!(
        after_reopen.body.pointer("/queue/0/position"),
        Some(&serde_json::json!(1))
    );
    assert_eq!(
        after_reopen.body.pointer("/queue/0/entry/pr_number"),
        Some(&serde_json::json!(102))
    );
    assert_eq!(
        after_reopen.body.pointer("/metrics/enqueued_total"),
        Some(&serde_json::json!(2))
    );
    Ok(())
}
