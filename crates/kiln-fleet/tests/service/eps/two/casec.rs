fn post_coord(
    service: &kiln_fleet::api::Service,
    path: &str,
    body: serde_json::Value,
    at_ms: u64,
) -> kiln_fleet::http::Response {
    service.route(
        crate::support::harness::COORDINATOR,
        &crate::support::harness::request("POST", path, Some(body)),
        at_ms,
    )
}

fn check_dag_auth_and_validation(
    service: &kiln_fleet::api::Service,
    ro_auth: &str,
    remote_ip: std::net::IpAddr,
) {
    let peer_dag = service.route(
        crate::support::harness::PEER,
        &crate::support::harness::request(
            "POST",
            "/v1/slurm/cairn-dag/launch",
            Some(serde_json::json!({ "repository": "onix/demo", "dry_run": true })),
        ),
        6_100,
    );
    assert_eq!(peer_dag.status, 403, "{}", peer_dag.body);
    let ro_dag = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/slurm/cairn-dag/launch",
            Some(serde_json::json!({ "repository": "onix/demo", "dry_run": true })),
            Some(ro_auth),
        ),
    );
    assert_eq!(ro_dag.status, 403, "{}", ro_dag.body);
    let bad_agent = post_coord(
        service,
        "/v1/slurm/cairn-dag/launch",
        serde_json::json!({
            "repository": "onix/demo",
            "agent_kind": "sh -c evil",
            "dry_run": true
        }),
        6_200,
    );
    assert_eq!(bad_agent.status, 400, "{}", bad_agent.body);
    assert_eq!(
        crate::support::harness::text(&bad_agent.body, "/code"),
        "cairn_dag_agent_invalid"
    );

    let missing_root = post_coord(
        service,
        "/v1/slurm/cairn-dag/launch",
        serde_json::json!({
            "repository": "onix/demo",
            "root_change_id": "nonexistent",
            "dry_run": true
        }),
        6_300,
    );
    assert_eq!(missing_root.status, 404, "{}", missing_root.body);
}

fn check_dag_cycle_and_methods(
    service: &kiln_fleet::api::Service,
    repo_checkout: &std::path::Path,
) -> crate::support::harness::TestResult {
    // Inject a cycle cyc-a <-> cyc-b and verify 409 cairn_dag_cycle.
    super::doubles::seed_cairn_change(
        repo_checkout,
        "cyc-a",
        true,
        Some("- [ ] Cycle A\n"),
        &["cyc-b"],
    )?;
    super::doubles::seed_cairn_change(
        repo_checkout,
        "cyc-b",
        true,
        Some("- [ ] Cycle B\n"),
        &["cyc-a"],
    )?;
    let cycle_resp = post_coord(
        service,
        "/v1/slurm/cairn-dag/launch",
        serde_json::json!({ "repository": "onix/demo", "dry_run": true }),
        6_400,
    );
    assert_eq!(cycle_resp.status, 409, "{}", cycle_resp.body);
    assert_eq!(
        crate::support::harness::text(&cycle_resp.body, "/code"),
        "cairn_dag_cycle"
    );

    // 405 on wrong HTTP method for both new endpoints.
    let wrong_sync = service.route(
        crate::support::harness::COORDINATOR,
        &crate::support::harness::request("GET", "/v1/projects/sync-cairns", None),
        6_500,
    );
    assert_eq!(wrong_sync.status, 405);
    let wrong_dag = service.route(
        crate::support::harness::COORDINATOR,
        &crate::support::harness::request("GET", "/v1/slurm/cairn-dag/launch", None),
        6_500,
    );
    assert_eq!(wrong_dag.status, 405);
    Ok(())
}

fn build_dag_service(
    dir: &std::path::Path,
    slurm_work: &std::path::Path,
) -> crate::support::harness::TestResult<(
    kiln_fleet::api::Service,
    std::sync::Arc<super::doubles::DagSlurmStub>,
)> {
    let mut cfg = crate::support::harness::config(
        dir,
        std::path::Path::new("/run/current-system/sw/bin/tailscale"),
    );
    if let Some(obj) = cfg.as_object_mut() {
        obj.insert(
            "slurm".into(),
            serde_json::json!({
                "enabled": true,
                "cluster": "onix-hpc",
                "default_partition": "cpu",
                "allowed_partitions": ["cpu", "gpu-a100"],
                "sbatch": "/usr/bin/sbatch",
                "squeue": "/usr/bin/squeue",
                "scancel": "/usr/bin/scancel",
                "sacct": "/usr/bin/sacct",
                "sinfo": "/usr/bin/sinfo",
                "work_dir": slurm_work,
                "max_cpus": 32,
                "max_memory_mb": 65_536,
                "max_gpus": 4,
                "max_time_limit_minutes": 1_440,
                "max_in_flight": 16
            }),
        );
    }
    crate::support::harness::write_enrollment(dir)?;
    let parsed_cfg = kiln_fleet::config::FleetConfig::from_json(&serde_json::to_vec(&cfg)?)?;
    let mock = std::sync::Arc::new(super::doubles::DagSlurmStub::new(900));
    let service = kiln_fleet::api::Service::new(parsed_cfg)?
        .with_slurm_runner(std::sync::Arc::clone(&mock)
            as std::sync::Arc<dyn kiln_fleet::slurm::SlurmCommandRunner>);
    Ok((service, mock))
}

#[test]
fn cairn_auto_import_on_enroll_sync_cairns_and_slurm_dag_launch_end_to_end()
-> crate::support::harness::TestResult {
    let dir = tempfile::tempdir()?;
    let slurm_work = dir.path().join("slurm-work");
    std::fs::create_dir_all(&slurm_work)?;
    let repo_checkout = dir.path().join("demo-repo");
    super::doubles::seed_cairn_change(
        &repo_checkout,
        "node-base",
        true,
        Some("- [ ] Build base\n"),
        &[],
    )?;
    super::doubles::seed_cairn_change(
        &repo_checkout,
        "node-child",
        true,
        Some("- [ ] Build child\n"),
        &["node-base"],
    )?;
    super::doubles::seed_cairn_change(
        &repo_checkout,
        "node-done",
        true,
        Some("- [x] Already finished\n"),
        &[],
    )?;
    super::doubles::seed_cairn_change(&repo_checkout, "node-design-only", true, None, &[])?;

    let (service, mock) = build_dag_service(dir.path(), &slurm_work)?;
    let ro_auth = crate::support::bearer::mint_token(&service, "ro-viewer", "viewer", "read_only")?;
    let remote_ip: std::net::IpAddr = "100.64.0.99".parse()?;

    super::casecsteps::check_enroll_and_list(&service, &repo_checkout)?;
    super::casecsteps::check_validate_and_promote_done(&service);
    super::casecsteps::check_sync_cairns(&service, &ro_auth, remote_ip);
    super::casecsteps::check_dag_launches(&service, &mock)?;
    check_dag_auth_and_validation(&service, &ro_auth, remote_ip);
    check_dag_cycle_and_methods(&service, &repo_checkout)
}
