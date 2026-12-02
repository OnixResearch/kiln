fn valid_enqueue_body() -> serde_json::Value {
    serde_json::json!({
        "pr_number": 201,
        "repository": "OnixResearch/kiln",
        "target_branch": "dev",
        "head_sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "author": "alice",
        "actor": "zulip:britton",
        "reviewed": true,
        "last_green_ms": 195_000
    })
}

fn assert_unauth_refusals(
    service: &kiln_fleet::api::Service,
    remote_ip: std::net::IpAddr,
    valid_enqueue: &serde_json::Value,
) {
    for (method, path, body) in [
        ("GET", "/v1/merge-train/status", None),
        (
            "POST",
            "/v1/merge-train/enqueue",
            Some(valid_enqueue.clone()),
        ),
        (
            "POST",
            "/v1/merge-train/dequeue",
            Some(serde_json::json!({ "pr_number": 201, "actor": "zulip:britton" })),
        ),
        (
            "POST",
            "/v1/merge-train/pause",
            Some(serde_json::json!({ "actor": "zulip:britton", "reason": "hold" })),
        ),
        (
            "POST",
            "/v1/merge-train/resume",
            Some(serde_json::json!({ "actor": "zulip:britton" })),
        ),
        (
            "POST",
            "/v1/merge-train/reorder",
            Some(
                serde_json::json!({ "pr_number": 201, "new_position": 1, "actor": "zulip:britton" }),
            ),
        ),
    ] {
        let resp = service.handle(
            remote_ip,
            &crate::support::bearer::authed_request(method, path, body, None),
        );
        assert_eq!(resp.status, 403, "unauth {method} {path}: {}", resp.body);
        assert_eq!(
            resp.body.get("code"),
            Some(&serde_json::json!("fleet_peer"))
        );
    }
}

fn assert_readonly_refusals(
    service: &kiln_fleet::api::Service,
    remote_ip: std::net::IpAddr,
    ro_auth: &str,
    valid_enqueue: serde_json::Value,
) {
    for (path, body) in [
        ("/v1/merge-train/enqueue", valid_enqueue),
        (
            "/v1/merge-train/dequeue",
            serde_json::json!({ "pr_number": 201, "actor": "zulip:britton" }),
        ),
        (
            "/v1/merge-train/pause",
            serde_json::json!({ "actor": "zulip:britton", "reason": "hold" }),
        ),
        (
            "/v1/merge-train/resume",
            serde_json::json!({ "actor": "zulip:britton" }),
        ),
        (
            "/v1/merge-train/reorder",
            serde_json::json!({ "pr_number": 201, "new_position": 1, "actor": "zulip:britton" }),
        ),
    ] {
        let resp = service.handle(
            remote_ip,
            &crate::support::bearer::authed_request("POST", path, Some(body), Some(ro_auth)),
        );
        assert_eq!(resp.status, 403, "read_only POST {path}: {}", resp.body);
        assert_eq!(
            resp.body.get("code"),
            Some(&serde_json::json!("fleet_token"))
        );
    }
}

fn assert_peer_and_method_refusals(
    service: &kiln_fleet::api::Service,
    remote_ip: std::net::IpAddr,
    admin_auth: &str,
) {
    let peer_pause = service.route(
        crate::support::harness::PEER,
        &crate::support::harness::request(
            "POST",
            "/v1/merge-train/pause",
            Some(serde_json::json!({ "actor": "zulip:britton", "reason": "hold" })),
        ),
        200_000,
    );
    assert_eq!(peer_pause.status, 403, "{}", peer_pause.body);
    assert_eq!(
        peer_pause.body.get("code"),
        Some(&serde_json::json!("fleet_operator"))
    );
    assert_eq!(
        service
            .handle(
                remote_ip,
                &crate::support::bearer::authed_request(
                    "POST",
                    "/v1/merge-train/status",
                    Some(serde_json::json!({})),
                    Some(admin_auth),
                ),
            )
            .status,
        405
    );
    assert_eq!(
        service
            .handle(
                remote_ip,
                &crate::support::bearer::authed_request(
                    "GET",
                    "/v1/merge-train/pause",
                    None,
                    Some(admin_auth),
                ),
            )
            .status,
        405
    );
}

#[test]
fn merge_train_refuses_unauth_readonly_main_target_missing_actor_and_bad_reorder()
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

    let remote_ip: std::net::IpAddr = "203.0.113.99".parse()?;
    let admin_auth =
        crate::support::bearer::mint_token(&service, "herdr-zulip", "herdr-zulip", "admin")?;
    let ro_auth =
        crate::support::bearer::mint_token(&service, "observer", "observer", "read_only")?;
    let valid_enqueue = valid_enqueue_body();

    assert_unauth_refusals(&service, remote_ip, &valid_enqueue);
    assert_readonly_refusals(&service, remote_ip, &ro_auth, valid_enqueue.clone());
    assert_peer_and_method_refusals(&service, remote_ip, &admin_auth);
    super::casef::assert_forbidden_targets_and_actors(&service, remote_ip, &admin_auth);
    super::casef::assert_reorder_duplicate_and_unknown_dequeue(
        &service,
        remote_ip,
        &admin_auth,
        valid_enqueue,
    );
    Ok(())
}
