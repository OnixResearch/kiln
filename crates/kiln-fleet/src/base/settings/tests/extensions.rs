fn valid_slurm_json() -> serde_json::Value {
    serde_json::json!({
        "enabled": true,
        "cluster": "onix-hpc",
        "default_partition": "gpu-a100",
        "allowed_partitions": ["gpu-a100", "cpu"],
        "account": "research",
        "qos": "normal",
        "sbatch": "/run/current-system/sw/bin/sbatch",
        "squeue": "/run/current-system/sw/bin/squeue",
        "scancel": "/run/current-system/sw/bin/scancel",
        "sacct": "/run/current-system/sw/bin/sacct",
        "sinfo": "/run/current-system/sw/bin/sinfo",
        "work_dir": "/var/lib/kiln/slurm",
        "max_cpus": 64,
        "max_memory_mb": 262_144,
        "max_gpus": 8,
        "max_time_limit_minutes": 1_440,
        "max_in_flight": 16,
        "gres_gpu_prefix": "gpu:a100"
    })
}

#[test]
fn slurm_validates_bounds_and_reports_check_status() -> Result<(), String> {
    let base_bytes = serde_json::to_vec(&super::document()).map_err(|error| error.to_string())?;
    let base_report = super::super::validate_config_bundle(&base_bytes, None, None, true)?;
    assert!(!base_report.slurm_enabled);

    let mut enabled_cfg = super::document();
    super::set(&mut enabled_cfg, "/slurm", valid_slurm_json());
    let parsed = super::parse(&enabled_cfg)?;
    assert!(parsed.active_slurm().is_some());
    let enabled_bytes = serde_json::to_vec(&enabled_cfg).map_err(|error| error.to_string())?;
    let enabled_report = super::super::validate_config_bundle(&enabled_bytes, None, None, true)?;
    assert!(enabled_report.slurm_enabled);

    let mut disabled_cfg = enabled_cfg.clone();
    super::set(
        &mut disabled_cfg,
        "/slurm/enabled",
        serde_json::json!(false),
    );
    let disabled_bytes = serde_json::to_vec(&disabled_cfg).map_err(|error| error.to_string())?;
    let disabled_report = super::super::validate_config_bundle(&disabled_bytes, None, None, true)?;
    assert!(!disabled_report.slurm_enabled);
    verify_slurm_rejections(&enabled_cfg);
    Ok(())
}

fn verify_slurm_rejections(enabled_cfg: &serde_json::Value) {
    for (pointer, bad) in [
        ("/slurm/cluster", serde_json::json!("")),
        ("/slurm/cluster", serde_json::json!("-bad-cluster")),
        (
            "/slurm/default_partition",
            serde_json::json!("missing-part"),
        ),
        ("/slurm/allowed_partitions", serde_json::json!([])),
        (
            "/slurm/allowed_partitions",
            serde_json::json!(["gpu-a100", "gpu-a100"]),
        ),
        ("/slurm/account", serde_json::json!("bad account")),
        ("/slurm/qos", serde_json::json!("")),
        ("/slurm/gres_gpu_prefix", serde_json::json!("gpu:")),
        ("/slurm/sbatch", serde_json::json!("relative/sbatch")),
        ("/slurm/work_dir", serde_json::json!("/var/lib/../etc")),
        ("/slurm/max_cpus", serde_json::json!(0)),
        (
            "/slurm/max_cpus",
            serde_json::json!(super::super::MAX_SLURM_CPUS_LIMIT.saturating_add(1)),
        ),
        ("/slurm/max_memory_mb", serde_json::json!(64)),
        (
            "/slurm/max_memory_mb",
            serde_json::json!(super::super::MAX_SLURM_MEMORY_MB_LIMIT.saturating_add(1)),
        ),
        (
            "/slurm/max_gpus",
            serde_json::json!(super::super::MAX_SLURM_GPUS_LIMIT.saturating_add(1)),
        ),
        ("/slurm/max_time_limit_minutes", serde_json::json!(0)),
        (
            "/slurm/max_time_limit_minutes",
            serde_json::json!(super::super::MAX_SLURM_TIME_LIMIT_MINUTES.saturating_add(1)),
        ),
        ("/slurm/max_in_flight", serde_json::json!(0)),
        (
            "/slurm/max_in_flight",
            serde_json::json!(super::super::MAX_SLURM_IN_FLIGHT_LIMIT.saturating_add(1)),
        ),
    ] {
        let mut bad_cfg = enabled_cfg.clone();
        super::set(&mut bad_cfg, pointer, bad.clone());
        assert!(
            super::parse(&bad_cfg).is_err(),
            "expected reject for {pointer}={bad}"
        );
    }
}

#[test]
fn linear_mirror_is_opt_in_and_validates_required_state_mappings() -> Result<(), String> {
    let base_bytes = serde_json::to_vec(&super::document()).map_err(|error| error.to_string())?;
    let base_report = super::super::validate_config_bundle(&base_bytes, None, None, true)?;
    assert!(!base_report.linear_mirror);

    let mut disabled = super::document();
    super::set(
        &mut disabled,
        "/linear_mirror",
        serde_json::json!({ "enabled": false }),
    );
    let disabled_cfg = super::parse(&disabled)?;
    assert!(disabled_cfg.active_linear_mirror().is_none());

    let mut enabled = super::document();
    super::set(
        &mut enabled,
        "/linear_mirror",
        serde_json::json!({
            "enabled": true,
            "secret_file": "/run/secrets/linear-api-key",
            "in_progress_state": "In Progress",
            "in_review_state": "In Review",
            "todo_state": "Todo",
            "team_keys": ["ENG"]
        }),
    );
    let enabled_bytes = serde_json::to_vec(&enabled).map_err(|error| error.to_string())?;
    let enabled_report = super::super::validate_config_bundle(&enabled_bytes, None, None, true)?;
    assert!(enabled_report.linear_mirror);

    for bad in [
        serde_json::json!({
            "enabled": true,
            "secret_file": "/run/secrets/linear-api-key",
            "in_progress_state": "In Progress",
            "todo_state": "Todo"
        }),
        serde_json::json!({
            "enabled": true,
            "secret_file": "relative/key",
            "in_progress_state": "In Progress",
            "in_review_state": "In Review",
            "todo_state": "Todo"
        }),
    ] {
        let mut bad_cfg = super::document();
        super::set(&mut bad_cfg, "/linear_mirror", bad.clone());
        assert!(
            super::parse(&bad_cfg).is_err(),
            "expected reject for linear_mirror={bad}"
        );
    }
    Ok(())
}
