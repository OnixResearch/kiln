fn check_submit_detail_and_cancel(
    service: &kiln_fleet::api::Service,
    slurm_work: &std::path::Path,
) -> crate::support::harness::TestResult {
    let submitted = service.route(
        "britton-desktop",
        &crate::support::harness::request(
            "POST",
            "/v1/slurm/submit",
            Some(serde_json::json!({
                "partition": "gpu-a100",
                "cpus": 4,
                "memory_mb": 8192,
                "gpus": 2,
                "time_limit_minutes": 60,
                "command": ["nix", "build"],
                "tenant": "alice@onix.dev",
                "job_label": "train-run-1"
            })),
        ),
        13_000,
    );
    assert_eq!(submitted.status, 201, "{}", submitted.body);
    let corr_id = crate::support::harness::text(&submitted.body, "/correlation_id").to_owned();
    assert_eq!(corr_id.len(), 64);
    assert_eq!(
        crate::support::harness::text(&submitted.body, "/external_ref"),
        "slurm:700"
    );

    std::fs::write(
        slurm_work.join(format!("kiln-{corr_id}.out")),
        "step 1 ok\n",
    )?;
    let detail = service.route(
        "britton-desktop",
        &crate::support::harness::request("GET", &format!("/v1/slurm/jobs/{corr_id}"), None),
        13_500,
    );
    assert_eq!(detail.status, 200, "{}", detail.body);
    assert_eq!(
        detail.body.get("stdout_tail"),
        Some(&serde_json::json!("step 1 ok\n"))
    );
    let missing = service.route(
        "britton-desktop",
        &crate::support::harness::request("GET", "/v1/slurm/jobs/missing-job-id", None),
        13_500,
    );
    assert_eq!(missing.status, 404, "{}", missing.body);

    let cancelled = service.route(
        "britton-desktop",
        &crate::support::harness::request(
            "POST",
            &format!("/v1/slurm/jobs/{corr_id}/cancel"),
            Some(serde_json::json!({ "reason": "operator stop" })),
        ),
        14_000,
    );
    assert_eq!(cancelled.status, 200, "{}", cancelled.body);
    assert_eq!(
        crate::support::harness::text(&cancelled.body, "/phase"),
        "cancelled"
    );
    Ok(())
}

#[test]
fn slurm_endpoints_and_slurm_autoscaler_cover_unconfigured_cached_etag_cas_and_lifecycle()
-> crate::support::harness::TestResult {
    super::caseasteps::check_unconfigured_slurm()?;

    // Part 2: Configured service with mock SlurmCommandRunner.
    let dir = tempfile::tempdir()?;
    let slurm_work = dir.path().join("slurm-work");
    std::fs::create_dir_all(&slurm_work)?;
    let mut cfg = crate::support::harness::config(
        dir.path(),
        std::path::Path::new("/run/current-system/sw/bin/tailscale"),
    );
    if let Some(obj) = cfg.as_object_mut() {
        obj.insert(
            "slurm".into(),
            serde_json::json!({
                "enabled": true,
                "cluster": "onix-hpc",
                "default_partition": "gpu-a100",
                "allowed_partitions": ["gpu-a100", "cpu"],
                "account": "research",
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
                "max_in_flight": 8,
                "gres_gpu_prefix": "gpu:a100"
            }),
        );
    }
    crate::support::harness::write_enrollment(dir.path())?;
    let parsed_cfg = kiln_fleet::config::FleetConfig::from_json(&serde_json::to_vec(&cfg)?)?;
    let mock = std::sync::Arc::new(super::doubles::ServiceSlurmStub::new(700));
    let service = kiln_fleet::api::Service::new(parsed_cfg)?
        .with_slurm_runner(std::sync::Arc::clone(&mock)
            as std::sync::Arc<dyn kiln_fleet::slurm::SlurmCommandRunner>);

    super::caseasteps::check_cached_status_and_validation(&service, &mock)?;
    check_submit_detail_and_cancel(&service, &slurm_work)?;
    super::caseasteps::check_slurm_autoscaler(&service);
    Ok(())
}
