use std::os::unix::fs::PermissionsExt as _;

fn setup_flush_service(
    root: &std::path::Path,
) -> crate::support::harness::TestResult<(
    kiln_fleet::api::Service,
    std::path::PathBuf,
    std::path::PathBuf,
)> {
    crate::support::harness::write_enrollment(root)?;
    let batch_planned_payload = root.join("batch-planned.json");
    let hook_script = root.join("hook-batch-planned.sh");
    std::fs::write(
        &hook_script,
        format!(
            "#!/bin/sh\nset -eu\ntmp='{}.tmp'\ncat > \"$tmp\"\nmv \"$tmp\" '{}'\n",
            batch_planned_payload.display(),
            batch_planned_payload.display(),
        ),
    )?;
    std::fs::set_permissions(&hook_script, std::fs::Permissions::from_mode(0o755))?;

    let mut document =
        crate::support::harness::config(root, crate::support::harness::fake_tailscale()?);
    if let Some(obj) = document.as_object_mut() {
        obj.insert(
            "merge_train_hooks".to_owned(),
            serde_json::json!([{
                "id": "on-batch-planned",
                "events": ["batch_planned"],
                "executable": hook_script,
                "timeout_ms": 5_000,
                "enabled": true
            }]),
        );
    }

    let cfg = kiln_fleet::config::FleetConfig::from_json(&serde_json::to_vec(&document)?)?;
    let fleet_db = cfg.implementer.database.clone();
    let mut service = kiln_fleet::api::Service::new(cfg)?;
    service.clock = || 500_000;
    Ok((service, fleet_db, batch_planned_payload))
}

fn assert_flush_auth_refusals(
    service: &kiln_fleet::api::Service,
    remote_ip: std::net::IpAddr,
    admin_auth: &str,
    ro_auth: &str,
) {
    let unauth_flush = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/merge-train/flush",
            Some(serde_json::json!({})),
            None,
        ),
    );
    assert_eq!(unauth_flush.status, 403, "{}", unauth_flush.body);
    assert_eq!(
        unauth_flush.body.get("code"),
        Some(&serde_json::json!("fleet_peer"))
    );

    let ro_flush = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/merge-train/flush",
            Some(serde_json::json!({})),
            Some(ro_auth),
        ),
    );
    assert_eq!(ro_flush.status, 403, "{}", ro_flush.body);
    assert_eq!(
        ro_flush.body.get("code"),
        Some(&serde_json::json!("fleet_token"))
    );

    let peer_flush = service.route(
        crate::support::harness::PEER,
        &crate::support::harness::request(
            "POST",
            "/v1/merge-train/flush",
            Some(serde_json::json!({})),
        ),
        500_000,
    );
    assert_eq!(peer_flush.status, 403, "{}", peer_flush.body);
    assert_eq!(
        peer_flush.body.get("code"),
        Some(&serde_json::json!("fleet_operator"))
    );

    let wrong_method = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "GET",
            "/v1/merge-train/flush",
            None,
            Some(admin_auth),
        ),
    );
    assert_eq!(wrong_method.status, 405, "{}", wrong_method.body);

    let anon_actor = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/merge-train/flush",
            Some(serde_json::json!({ "actor": "anonymous" })),
            Some(admin_auth),
        ),
    );
    assert_eq!(anon_actor.status, 400, "{}", anon_actor.body);
    assert_eq!(
        anon_actor.body.get("code"),
        Some(&serde_json::json!("merge_train_empty_actor"))
    );
}

fn verify_initial_etags(
    service: &kiln_fleet::api::Service,
    remote_ip: std::net::IpAddr,
    ro_auth: &str,
) -> crate::support::harness::TestResult<(String, String)> {
    let status0 = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "GET",
            "/v1/merge-train/status",
            None,
            Some(ro_auth),
        ),
    );
    assert_eq!(status0.status, 200, "{}", status0.body);
    assert!(
        status0.body.pointer("/policy/max_batch_size").is_some(),
        "expected policy summary: {}",
        status0.body
    );
    assert_eq!(
        status0.body.get("next_batch_preview"),
        Some(&serde_json::Value::Null)
    );
    assert_eq!(
        status0.body.get("recent_events"),
        Some(&serde_json::json!([]))
    );
    let mt_etag0 = status0
        .etag
        .clone()
        .ok_or("missing ETag on GET /v1/merge-train/status")?;

    let mut cond_status0 = crate::support::bearer::authed_request(
        "GET",
        "/v1/merge-train/status",
        None,
        Some(ro_auth),
    );
    cond_status0.if_none_match = Some(mt_etag0.clone());
    let status0_304 = service.handle(remote_ip, &cond_status0);
    assert_eq!(status0_304.status, 304);
    assert_eq!(status0_304.etag.as_deref(), Some(mt_etag0.as_str()));

    let snap0 = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request("GET", "/v1/snapshot", None, Some(ro_auth)),
    );
    assert_eq!(snap0.status, 200, "{}", snap0.body);
    assert!(
        snap0
            .body
            .pointer("/merge_train/policy/max_batch_size")
            .is_some(),
        "snapshot missing /merge_train/policy: {}",
        snap0.body
    );
    assert_eq!(
        snap0.body.pointer("/merge_train/next_batch_preview"),
        Some(&serde_json::Value::Null)
    );
    assert_eq!(
        snap0.body.pointer("/merge_train/recent_events"),
        Some(&serde_json::json!([]))
    );
    let snap_etag0 = snap0.etag.clone().ok_or("missing ETag on /v1/snapshot")?;

    let mut cond_snap0 =
        crate::support::bearer::authed_request("GET", "/v1/snapshot", None, Some(ro_auth));
    cond_snap0.if_none_match = Some(snap_etag0.clone());
    let snap0_304 = service.handle(remote_ip, &cond_snap0);
    assert_eq!(snap0_304.status, 304);
    Ok((mt_etag0, snap_etag0))
}

#[test]
fn merge_train_snapshot_embedding_etag_invalidation_and_flush_positive_and_negative()
-> crate::support::harness::TestResult {
    let directory = tempfile::tempdir()?;
    let (mut service, fleet_db, batch_planned_payload) = setup_flush_service(directory.path())?;
    let remote_ip: std::net::IpAddr = "203.0.113.77".parse()?;
    let admin_auth =
        crate::support::bearer::mint_token(&service, "herdr-zulip", "herdr-zulip", "admin")?;
    let ro_auth =
        crate::support::bearer::mint_token(&service, "observer", "observer", "read_only")?;

    assert_flush_auth_refusals(&service, remote_ip, &admin_auth, &ro_auth);
    let (mt_etag0, snap_etag0) = verify_initial_etags(&service, remote_ip, &ro_auth)?;
    let ctx = super::caseb::FlushCtx {
        remote_ip,
        admin_auth: &admin_auth,
        ro_auth: &ro_auth,
    };
    super::caseb::verify_enqueue_invalidates_etags(&service, &ctx, &mt_etag0, &snap_etag0)?;
    super::casef::verify_flush_and_batch_hook(&mut service, &fleet_db, &batch_planned_payload, &ctx)
}
