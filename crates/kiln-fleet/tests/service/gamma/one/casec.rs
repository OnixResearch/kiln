fn assert_valid_touched_paths(
    service: &kiln_fleet::api::Service,
    remote_ip: std::net::IpAddr,
    admin_auth: &str,
) {
    let enq_ok = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/merge-train/enqueue",
            Some(serde_json::json!({
                "pr_number": 301,
                "repository": "OnixResearch/kiln",
                "target_branch": "dev",
                "head_sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "author": "alice",
                "actor": "operator:alice",
                "reviewed": true,
                "last_green_ms": 195_000,
                "touched_paths": [
                    "crates/kiln-fleet/src/merge_train.rs",
                    "crates/kiln-fleet/src/api.rs",
                    "crates/kiln-fleet/src/api.rs"
                ]
            })),
            Some(admin_auth),
        ),
    );
    assert_eq!(enq_ok.status, 200, "{}", enq_ok.body);
    assert_eq!(
        enq_ok.body.pointer("/outcome/queue_position"),
        Some(&serde_json::json!(1))
    );
    assert_eq!(
        enq_ok.body.pointer("/status/queue/0/entry/touched_paths"),
        Some(&serde_json::json!([
            "crates/kiln-fleet/src/api.rs",
            "crates/kiln-fleet/src/merge_train.rs"
        ]))
    );
}

fn assert_invalid_touched_paths_rolled_back(
    service: &kiln_fleet::api::Service,
    remote_ip: std::net::IpAddr,
    admin_auth: &str,
    ro_auth: &str,
) {
    let enq_bad = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/merge-train/enqueue",
            Some(serde_json::json!({
                "pr_number": 302,
                "repository": "OnixResearch/kiln",
                "target_branch": "dev",
                "head_sha": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                "author": "bob",
                "actor": "operator:bob",
                "reviewed": true,
                "last_green_ms": 196_000,
                "touched_paths": ["crates/ok.rs", "../etc/passwd"]
            })),
            Some(admin_auth),
        ),
    );
    assert_eq!(enq_bad.status, 400, "{}", enq_bad.body);
    assert_eq!(
        enq_bad.body.get("code"),
        Some(&serde_json::json!("merge_train_invalid_input"))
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
        status
            .body
            .pointer("/queue")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(1)
    );
    assert_eq!(
        status.body.pointer("/queue/0/entry/pr_number"),
        Some(&serde_json::json!(301))
    );
    assert_eq!(
        status.body.pointer("/queue/0/entry/touched_paths"),
        Some(&serde_json::json!([
            "crates/kiln-fleet/src/api.rs",
            "crates/kiln-fleet/src/merge_train.rs"
        ]))
    );
    assert_eq!(
        status.body.pointer("/metrics/enqueued_total"),
        Some(&serde_json::json!(1))
    );
}

#[test]
fn merge_train_enqueue_touched_paths_persists_and_rolls_back_invalid_paths()
-> crate::support::harness::TestResult {
    let directory = tempfile::tempdir()?;
    crate::support::harness::write_enrollment(directory.path())?;
    let document = crate::support::harness::config(
        directory.path(),
        crate::support::harness::fake_tailscale()?,
    );
    let cfg = kiln_fleet::config::FleetConfig::from_json(&serde_json::to_vec(&document)?)?;
    let mut service = kiln_fleet::api::Service::new(cfg)?;
    service.clock = || 200_000;

    let remote_ip: std::net::IpAddr = "203.0.113.42".parse()?;
    let admin_auth =
        crate::support::bearer::mint_token(&service, "merge-admin", "merge-admin", "admin")?;
    let ro_auth =
        crate::support::bearer::mint_token(&service, "merge-ro", "merge-ro", "read_only")?;

    assert_valid_touched_paths(&service, remote_ip, &admin_auth);
    assert_invalid_touched_paths_rolled_back(&service, remote_ip, &admin_auth, &ro_auth);
    Ok(())
}
