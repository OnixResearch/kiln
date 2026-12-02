pub(crate) fn check_unconfigured_slurm() -> crate::support::harness::TestResult {
    let uncfg = crate::support::harness::fixture()?;
    let uncfg_status = uncfg.service.route(
        "britton-desktop",
        &crate::support::harness::request("GET", "/v1/slurm/status", None),
        1_000,
    );
    assert_eq!(uncfg_status.status, 200, "{}", uncfg_status.body);
    assert_eq!(
        uncfg_status.body.get("configured"),
        Some(&serde_json::json!(false))
    );
    assert_eq!(
        uncfg_status.body.get("enabled"),
        Some(&serde_json::json!(false))
    );
    let uncfg_etag = uncfg_status
        .etag
        .clone()
        .ok_or("missing slurm status etag")?;
    let mut cond_req = crate::support::harness::request("GET", "/v1/slurm/status", None);
    cond_req.if_none_match = Some(uncfg_etag);
    assert_eq!(
        uncfg
            .service
            .route("britton-desktop", &cond_req, 1_500)
            .status,
        304
    );

    let uncfg_submit = uncfg.service.route(
        "britton-desktop",
        &crate::support::harness::request(
            "POST",
            "/v1/slurm/submit",
            Some(serde_json::json!({
                "partition": "gpu-a100",
                "cpus": 4,
                "memory_mb": 4096,
                "gpus": 1,
                "time_limit_minutes": 30,
                "command": ["echo", "hi"]
            })),
        ),
        1_500,
    );
    assert_eq!(uncfg_submit.status, 501, "{}", uncfg_submit.body);
    assert_eq!(
        uncfg_submit.body.get("code"),
        Some(&serde_json::json!("slurm_not_configured"))
    );
    let uncfg_get = uncfg.service.route(
        "britton-desktop",
        &crate::support::harness::request("GET", "/v1/slurm/jobs/12345", None),
        1_500,
    );
    assert_eq!(uncfg_get.status, 501, "{}", uncfg_get.body);
    let uncfg_cancel = uncfg.service.route(
        "britton-desktop",
        &crate::support::harness::request(
            "POST",
            "/v1/slurm/jobs/12345/cancel",
            Some(serde_json::json!({})),
        ),
        1_500,
    );
    assert_eq!(uncfg_cancel.status, 501, "{}", uncfg_cancel.body);
    Ok(())
}

pub(crate) fn check_cached_status_and_validation(
    service: &kiln_fleet::api::Service,
    mock: &super::doubles::ServiceSlurmStub,
) -> crate::support::harness::TestResult {
    let s1 = service.route(
        "britton-desktop",
        &crate::support::harness::request("GET", "/v1/slurm/status", None),
        10_000,
    );
    assert_eq!(s1.status, 200, "{}", s1.body);
    assert_eq!(s1.body.get("configured"), Some(&serde_json::json!(true)));
    assert_eq!(s1.body.get("enabled"), Some(&serde_json::json!(true)));
    assert_eq!(
        mock.sinfo_calls.load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    let etag1 = s1.etag.clone().ok_or("missing configured slurm etag")?;
    let mut s2_req = crate::support::harness::request("GET", "/v1/slurm/status", None);
    s2_req.if_none_match = Some(etag1);
    assert_eq!(
        service.route("britton-desktop", &s2_req, 12_000).status,
        304
    );
    assert_eq!(
        mock.sinfo_calls.load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    check_submit_cas_and_oob(service);
    Ok(())
}

fn check_submit_cas_and_oob(service: &kiln_fleet::api::Service) {
    let cas_fail = service.route(
        "britton-desktop",
        &crate::support::harness::request(
            "POST",
            "/v1/slurm/submit",
            Some(serde_json::json!({
                "partition": "gpu-a100",
                "cpus": 4,
                "memory_mb": 4096,
                "gpus": 1,
                "time_limit_minutes": 30,
                "command": ["echo", "cas"],
                "expected_rv": 999_999
            })),
        ),
        12_500,
    );
    assert_eq!(cas_fail.status, 409, "{}", cas_fail.body);
    assert_eq!(
        cas_fail.body.get("code"),
        Some(&serde_json::json!("fleet_cas_conflict"))
    );

    let oob = service.route(
        "britton-desktop",
        &crate::support::harness::request(
            "POST",
            "/v1/slurm/submit",
            Some(serde_json::json!({
                "partition": "gpu-a100",
                "cpus": 999,
                "memory_mb": 4096,
                "gpus": 1,
                "time_limit_minutes": 30,
                "command": ["echo", "too-many-cpus"]
            })),
        ),
        12_600,
    );
    assert_eq!(oob.status, 400, "{}", oob.body);
}

pub(crate) fn check_slurm_autoscaler(service: &kiln_fleet::api::Service) {
    let pool_spec = serde_json::json!({
        "pool_id": "hpc-workers",
        "provider": "slurm",
        "min_workers": 0,
        "max_workers": 4,
        "target_queue_per_worker": 2,
        "scale_up_cooldown_ms": 30_000,
        "scale_down_cooldown_ms": 60_000,
        "max_scale_step": 4,
        "unit_cost_cents_per_hour": 100,
        "max_hourly_budget_cents": 1_000
    });
    let scale_up = service.route(
        "britton-desktop",
        &crate::support::harness::request(
            "POST",
            "/v1/compute/scale/apply",
            Some(serde_json::json!({
                "spec": pool_spec,
                "observation": {
                    "queue_depth": 4,
                    "active_workers": 0,
                    "idle_workers": 0,
                    "pressure_permille": 600
                }
            })),
        ),
        50_000,
    );
    assert_eq!(scale_up.status, 200, "{}", scale_up.body);
    assert_eq!(
        scale_up
            .body
            .pointer("/report/provisioned")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(2)
    );
    let scale_down = service.route(
        "britton-desktop",
        &crate::support::harness::request(
            "POST",
            "/v1/compute/scale/apply",
            Some(serde_json::json!({
                "spec": pool_spec,
                "observation": {
                    "queue_depth": 0,
                    "active_workers": 1,
                    "idle_workers": 1,
                    "pressure_permille": 100,
                    "last_scale_ms": 50_000
                }
            })),
        ),
        150_000,
    );
    assert_eq!(scale_down.status, 200, "{}", scale_down.body);
    assert_eq!(
        scale_down
            .body
            .pointer("/report/retired")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(1)
    );
}
