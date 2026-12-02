fn check_promote_and_observed(service: &kiln_fleet::api::Service) {
    // Promote into WorkLedger succeeds (201) and appears in GET /v1/work.
    let promoted = super::casebsteps::post_coord(
        service,
        "/v1/cairn/promote",
        serde_json::json!({
            "repository": "onix/cairn-app",
            "change_id": "add-router",
            "priority": 80,
            "interactive": true,
            "permitted_paths": ["crates/kiln-fleet"],
            "budget_attempts": 2,
        }),
        2_700,
    );
    assert_eq!(promoted.status, 201, "{}", promoted.body);
    assert_eq!(
        crate::support::harness::text(&promoted.body, "/outcome"),
        "promoted"
    );

    let work_list = service.route(
        crate::support::harness::COORDINATOR,
        &crate::support::harness::request("GET", "/v1/work", None),
        2_800,
    );
    assert_eq!(
        work_list.body.pointer("/total_ranked"),
        Some(&serde_json::json!(1))
    );

    // Observed project cannot promote.
    let obs_created = super::casebsteps::post_coord(
        service,
        "/v1/cairn/create",
        serde_json::json!({
            "repository": "onix/cairn-obs",
            "change_id": "obs-change",
            "request": "Observed only",
        }),
        2_850,
    );
    assert_eq!(obs_created.status, 201);
    let obs_promote = super::casebsteps::post_coord(
        service,
        "/v1/cairn/promote",
        serde_json::json!({
            "repository": "onix/cairn-obs",
            "change_id": "obs-change",
            "priority": 50,
            "interactive": true,
            "permitted_paths": [],
            "budget_attempts": 2,
        }),
        2_900,
    );
    assert_eq!(obs_promote.status, 400);
    assert_eq!(
        crate::support::harness::text(&obs_promote.body, "/code"),
        "cairn_project_observed"
    );
}

fn check_archive_flow(service: &kiln_fleet::api::Service) {
    // Archive add-router retires its promoted WorkLedger item and moves it to .cairn/archive/.
    let archived = super::casebsteps::post_coord(
        service,
        "/v1/cairn/archive",
        serde_json::json!({
            "repository": "onix/cairn-app",
            "change_id": "add-router",
            "reason": "shipped",
        }),
        3_000,
    );
    assert_eq!(archived.status, 200, "{}", archived.body);
    assert_eq!(
        crate::support::harness::text(&archived.body, "/outcome"),
        "archived"
    );
    assert!(crate::support::harness::text(&archived.body, "/archived_id").ends_with("-add-router"));

    let work_after = service.route(
        crate::support::harness::COORDINATOR,
        &crate::support::harness::request("GET", "/v1/work", None),
        3_100,
    );
    assert_eq!(
        work_after.body.pointer("/total_ranked"),
        Some(&serde_json::json!(0))
    );

    let archived_detail = service.route(
        crate::support::harness::COORDINATOR,
        &crate::support::harness::request(
            "GET",
            "/v1/cairn/detail?repository=onix/cairn-app&change=add-router&archived=true",
            None,
        ),
        3_200,
    );
    assert_eq!(archived_detail.status, 200, "{}", archived_detail.body);
    assert_eq!(
        crate::support::harness::text(&archived_detail.body, "/stage"),
        "archived"
    );
    assert_eq!(
        archived_detail.body.get("archived"),
        Some(&serde_json::json!(true))
    );
}

#[test]
fn cairn_lifecycle_routes_create_edit_validate_depend_promote_and_archive()
-> crate::support::harness::TestResult {
    let directory = tempfile::tempdir()?;
    crate::support::harness::write_enrollment(directory.path())?;
    let dispatch_repo = directory.path().join("dispatch-repo");
    let observed_repo = directory.path().join("observed-repo");
    std::fs::create_dir_all(&dispatch_repo)?;
    std::fs::create_dir_all(&observed_repo)?;

    let document = crate::support::harness::config(
        directory.path(),
        crate::support::harness::fake_tailscale()?,
    );
    let cfg = kiln_fleet::config::FleetConfig::from_json(&serde_json::to_vec(&document)?)?;
    let service = kiln_fleet::api::Service::new(cfg)?;

    let admin_auth =
        crate::support::bearer::mint_token(&service, "cairn-admin", "britton", "admin")?;
    let read_auth =
        crate::support::bearer::mint_token(&service, "cairn-read", "viewer", "read_only")?;
    let remote_ip: std::net::IpAddr = "203.0.113.22".parse()?;

    assert_eq!(
        super::casebsteps::post_coord(
            &service,
            "/v1/projects/enroll",
            serde_json::json!({
                "repository": "onix/cairn-app",
                "project": "cairn-app",
                "checkout": dispatch_repo,
                "mode": "dispatchable",
            }),
            1_000,
        )
        .status,
        201
    );
    assert_eq!(
        super::casebsteps::post_coord(
            &service,
            "/v1/projects/enroll",
            serde_json::json!({
                "repository": "onix/cairn-obs",
                "project": "cairn-obs",
                "checkout": observed_repo,
                "mode": "observed",
            }),
            1_000,
        )
        .status,
        201
    );

    super::casebsteps::check_create_and_read_gates(&service, &admin_auth, &read_auth, remote_ip);
    super::casebsteps::check_gate_fail_and_artifacts(&service);
    super::casebsteps::check_validate_detail_and_deps(&service, &read_auth, remote_ip);
    check_promote_and_observed(&service);
    check_archive_flow(&service);
    Ok(())
}
