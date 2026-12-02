fn check_read_projects(
    service: &kiln_fleet::api::Service,
    read_auth: &str,
    remote_ip: std::net::IpAddr,
) -> crate::support::harness::TestResult {
    // Read-only token & peer machine can read GET /v1/projects.
    let listed_read = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request("GET", "/v1/projects", None, Some(read_auth)),
    );
    assert_eq!(listed_read.status, 200, "{}", listed_read.body);
    let initial_projects = listed_read
        .body
        .get("projects")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing projects array")?;
    assert_eq!(initial_projects.len(), 2);
    Ok(())
}

fn check_denied_and_invalid_enrolls(
    service: &kiln_fleet::api::Service,
    read_auth: &str,
    remote_ip: std::net::IpAddr,
    dynamic_repo: &std::path::Path,
) {
    // Peer machine and read-only token are refused on POST /v1/projects/enroll.
    let body = serde_json::json!({
        "repository": "onix/dynamic",
        "project": "dynamic",
        "checkout": dynamic_repo,
        "mode": "dispatchable",
    });
    let peer_denied = service.route(
        crate::support::harness::PEER,
        &crate::support::harness::request("POST", "/v1/projects/enroll", Some(body.clone())),
        1_000,
    );
    assert_eq!(peer_denied.status, 403);
    let read_denied = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/projects/enroll",
            Some(body),
            Some(read_auth),
        ),
    );
    assert_eq!(read_denied.status, 403);

    // Negative validation: invalid repo and relative checkout path return 400.
    let bad_repo = service.route(
        crate::support::harness::COORDINATOR,
        &crate::support::harness::request(
            "POST",
            "/v1/projects/enroll",
            Some(serde_json::json!({
                "repository": "../escape",
                "project": "bad",
                "checkout": dynamic_repo,
                "mode": "dispatchable",
            })),
        ),
        1_000,
    );
    assert_eq!(bad_repo.status, 400);
    let rel_checkout = service.route(
        crate::support::harness::COORDINATOR,
        &crate::support::harness::request(
            "POST",
            "/v1/projects/enroll",
            Some(serde_json::json!({
                "repository": "onix/badpath",
                "project": "badpath",
                "checkout": "relative/checkout",
                "mode": "observed",
            })),
        ),
        1_000,
    );
    assert_eq!(rel_checkout.status, 400);
}

fn check_enroll_and_admit(
    service: &kiln_fleet::api::Service,
    admin_auth: &str,
    remote_ip: std::net::IpAddr,
    dynamic_repo: &std::path::Path,
    root: &std::path::Path,
) {
    // Admin Bearer token enrolls a new dispatchable project.
    let enrolled = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/projects/enroll",
            Some(serde_json::json!({
                "repository": "Onix/Dynamic",
                "project": "dynamic",
                "checkout": dynamic_repo,
                "mode": "dispatchable",
            })),
            Some(admin_auth),
        ),
    );
    assert_eq!(enrolled.status, 201, "{}", enrolled.body);
    assert_eq!(
        crate::support::harness::text(&enrolled.body, "/outcome"),
        "enrolled"
    );
    assert_eq!(
        crate::support::harness::text(&enrolled.body, "/project/repository"),
        "onix/dynamic"
    );
    assert_eq!(
        crate::support::harness::text(&enrolled.body, "/project/mode"),
        "dispatchable"
    );
    assert_eq!(
        crate::support::harness::text(&enrolled.body, "/project/source"),
        "dynamic"
    );
    assert_eq!(
        enrolled.body.pointer("/project/cairn_detected"),
        Some(&serde_json::json!(true))
    );
    assert!(root.join("projects-overlay.json").is_file());

    // Immediately admit work for the newly enrolled repository without restarting Service!
    let admitted = service.route(
        crate::support::harness::COORDINATOR,
        &crate::support::harness::request(
            "POST",
            "/v1/work/admit",
            Some(serde_json::json!({
                "repository": "onix/dynamic",
                "title": "Dynamic work item",
                "requested_outcome": "work item admitted for dynamic project",
            })),
        ),
        2_000,
    );
    assert_eq!(admitted.status, 201, "{}", admitted.body);
}

fn check_reload_and_remove(
    cfg: kiln_fleet::config::FleetConfig,
) -> crate::support::harness::TestResult {
    // Reloading Service from disk preserves the dynamic project in projects-overlay.json.
    let reloaded = kiln_fleet::api::Service::new(cfg)?;
    let reloaded_list = reloaded.route(
        crate::support::harness::COORDINATOR,
        &crate::support::harness::request("GET", "/v1/projects", None),
        3_000,
    );
    assert_eq!(reloaded_list.status, 200);
    assert!(
        reloaded_list
            .body
            .get("projects")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|items| {
                items
                    .iter()
                    .any(|p| p.get("repository") == Some(&serde_json::json!("onix/dynamic")))
            })
    );

    // Removing the project with cancel_queued_work=true retires its active WorkLedger entry.
    check_project_removal(&reloaded);
    Ok(())
}

fn check_project_removal(reloaded: &kiln_fleet::api::Service) {
    let removed = reloaded.route(
        crate::support::harness::COORDINATOR,
        &crate::support::harness::request(
            "POST",
            "/v1/projects/remove",
            Some(serde_json::json!({
                "repository": "onix/dynamic",
                "cancel_queued_work": true,
            })),
        ),
        4_000,
    );
    assert_eq!(removed.status, 200, "{}", removed.body);
    assert_eq!(
        crate::support::harness::text(&removed.body, "/outcome"),
        "removed"
    );
    assert_eq!(
        removed.body.get("cancelled_work"),
        Some(&serde_json::json!(1))
    );

    let work_after = reloaded.route(
        crate::support::harness::COORDINATOR,
        &crate::support::harness::request("GET", "/v1/work", None),
        4_500,
    );
    assert_eq!(
        work_after.body.pointer("/total_ranked"),
        Some(&serde_json::json!(0))
    );

    // Removing again returns 404.
    let missing_remove = reloaded.route(
        crate::support::harness::COORDINATOR,
        &crate::support::harness::request(
            "POST",
            "/v1/projects/remove",
            Some(serde_json::json!({
                "repository": "onix/dynamic",
                "cancel_queued_work": false,
            })),
        ),
        5_000,
    );
    assert_eq!(missing_remove.status, 404);
}

#[test]
fn dynamic_project_management_enrolls_persists_admits_work_and_removes()
-> crate::support::harness::TestResult {
    let directory = tempfile::tempdir()?;
    crate::support::harness::write_enrollment(directory.path())?;
    let static_cairn_repo = directory.path().join("static-cairn-repo");
    std::fs::create_dir_all(static_cairn_repo.join(".cairn/changes"))?;

    let mut document = crate::support::harness::config(
        directory.path(),
        crate::support::harness::fake_tailscale()?,
    );
    if let Some(obj) = document.as_object_mut() {
        obj.insert(
            "cairn_roots".to_owned(),
            serde_json::json!({ "onix/observed-static": static_cairn_repo }),
        );
    }
    let cfg = kiln_fleet::config::FleetConfig::from_json(&serde_json::to_vec(&document)?)?;
    let service = kiln_fleet::api::Service::new(cfg.clone())?;

    let admin_auth =
        crate::support::bearer::mint_token(&service, "proj-admin", "britton", "admin")?;
    let read_auth =
        crate::support::bearer::mint_token(&service, "proj-read", "viewer", "read_only")?;
    let remote_ip: std::net::IpAddr = "203.0.113.21".parse()?;

    let dynamic_repo = directory.path().join("dynamic-repo");
    std::fs::create_dir_all(dynamic_repo.join(".cairn"))?;
    check_read_projects(&service, &read_auth, remote_ip)?;
    check_denied_and_invalid_enrolls(&service, &read_auth, remote_ip, &dynamic_repo);
    check_enroll_and_admit(
        &service,
        &admin_auth,
        remote_ip,
        &dynamic_repo,
        directory.path(),
    );

    drop(service);
    check_reload_and_remove(cfg)
}
