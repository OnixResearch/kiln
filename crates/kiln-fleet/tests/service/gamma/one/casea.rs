fn open_merge_train_service(
    root: &std::path::Path,
    clock_fn: fn() -> u64,
) -> crate::support::harness::TestResult<(kiln_fleet::api::Service, serde_json::Value)> {
    crate::support::harness::write_enrollment(root)?;
    let document =
        crate::support::harness::config(root, crate::support::harness::fake_tailscale()?);
    let cfg = kiln_fleet::config::FleetConfig::from_json(&serde_json::to_vec(&document)?)?;
    let mut service = kiln_fleet::api::Service::new(cfg)?;
    service.clock = clock_fn;
    Ok((service, document))
}

fn verify_initial_and_enqueue(
    service: &kiln_fleet::api::Service,
    remote_ip: std::net::IpAddr,
    admin_auth: &str,
    ro_auth: &str,
) {
    let initial = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "GET",
            "/v1/merge-train/status",
            None,
            Some(ro_auth),
        ),
    );
    assert_eq!(initial.status, 200, "{}", initial.body);
    assert_eq!(initial.body.get("paused"), Some(&serde_json::json!(false)));
    assert_eq!(
        initial.body.get("target_branch"),
        Some(&serde_json::json!("dev"))
    );
    assert_eq!(initial.body.get("queue"), Some(&serde_json::json!([])));
    assert_eq!(
        initial.body.pointer("/metrics/enqueued_total"),
        Some(&serde_json::json!(0))
    );

    let enq1 = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/merge-train/enqueue",
            Some(serde_json::json!({
                "pr_number": 101,
                "repository": "OnixResearch/kiln",
                "target_branch": "dev",
                "head_sha": "1111111111111111111111111111111111111111",
                "change_id": "kzvqplma",
                "author": "alice",
                "actor": "zulip:britton",
                "reviewed": true,
                "last_green_ms": 95_000
            })),
            Some(admin_auth),
        ),
    );
    assert_eq!(enq1.status, 200, "{}", enq1.body);
    assert_eq!(
        enq1.body.get("actor"),
        Some(&serde_json::json!("zulip:britton"))
    );
    assert_eq!(
        enq1.body.get("authenticated_as"),
        Some(&serde_json::json!("token:herdr-zulip"))
    );
    assert_eq!(
        enq1.body.pointer("/outcome/queue_position"),
        Some(&serde_json::json!(1))
    );
}

fn enqueue_second_and_check_status(
    service: &kiln_fleet::api::Service,
    remote_ip: std::net::IpAddr,
    admin_auth: &str,
    ro_auth: &str,
) {
    let enq2 = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/merge-train/enqueue",
            Some(serde_json::json!({
                "pr_number": 102,
                "repository": "OnixResearch/kiln",
                "target_branch": "dev",
                "head_sha": "2222222222222222222222222222222222222222",
                "author": "bob",
                "actor": "zulip:britton",
                "reviewed": true,
                "last_green_ms": 96_000
            })),
            Some(admin_auth),
        ),
    );
    assert_eq!(enq2.status, 200, "{}", enq2.body);
    assert_eq!(
        enq2.body.pointer("/outcome/queue_position"),
        Some(&serde_json::json!(2))
    );

    let status = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "GET",
            "/v1/merge-train/status",
            None,
            Some(ro_auth),
        ),
    );
    assert_eq!(status.status, 200, "{}", status.body);
    assert_eq!(
        status.body.pointer("/queue/0/position"),
        Some(&serde_json::json!(1))
    );
    assert_eq!(
        status.body.pointer("/queue/0/entry/pr_number"),
        Some(&serde_json::json!(101))
    );
    assert_eq!(
        status.body.pointer("/queue/1/position"),
        Some(&serde_json::json!(2))
    );
    assert_eq!(
        status.body.pointer("/queue/1/entry/pr_number"),
        Some(&serde_json::json!(102))
    );
    assert_eq!(
        status.body.pointer("/metrics/enqueued_total"),
        Some(&serde_json::json!(2))
    );
}

#[test]
fn merge_train_authenticated_lifecycle_and_persistence_across_reopen()
-> crate::support::harness::TestResult {
    let directory = tempfile::tempdir()?;
    let (service, document) = open_merge_train_service(directory.path(), || 100_000)?;
    let remote_ip: std::net::IpAddr = "203.0.113.42".parse()?;
    let admin_auth =
        crate::support::bearer::mint_token(&service, "herdr-zulip", "herdr-zulip", "admin")?;
    let ro_auth =
        crate::support::bearer::mint_token(&service, "observer", "observer", "read_only")?;

    verify_initial_and_enqueue(&service, remote_ip, &admin_auth, &ro_auth);
    enqueue_second_and_check_status(&service, remote_ip, &admin_auth, &ro_auth);
    super::casee::verify_pause_resume_reorder(&service, remote_ip, &admin_auth);
    super::casee::verify_dequeue_and_pause(&service, remote_ip, &admin_auth);
    drop(service);
    super::casee::verify_reopened_status(&document, remote_ip, &ro_auth)
}
