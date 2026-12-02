//! Tests for [`super::super::SlurmComputeProvisioner`].

#[derive(Debug)]
struct MockSlurmScaleRunner {
    next_job_id: std::sync::atomic::AtomicU64,
    cancelled: std::sync::Mutex<Vec<String>>,
}

impl crate::slurm::SlurmCommandRunner for MockSlurmScaleRunner {
    fn run(
        &self,
        program: &std::path::Path,
        args: &[String],
        _current_dir: &std::path::Path,
        _stdin: Option<&[u8]>,
    ) -> Result<crate::slurm::SlurmCommandOutput, String> {
        let bin = program
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        match bin {
            "sinfo" | "squeue" => Ok(crate::slurm::SlurmCommandOutput {
                exit_code: Some(0),
                stdout: String::new(),
                stderr: String::new(),
            }),
            "sbatch" => {
                let id = self
                    .next_job_id
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(crate::slurm::SlurmCommandOutput {
                    exit_code: Some(0),
                    stdout: format!("{id}\n"),
                    stderr: String::new(),
                })
            }
            "scancel" => {
                if let Ok(mut guard) = self.cancelled.lock() {
                    guard.extend(args.iter().cloned());
                }
                Ok(crate::slurm::SlurmCommandOutput {
                    exit_code: Some(0),
                    stdout: String::new(),
                    stderr: String::new(),
                })
            }
            other => Err(format!("unexpected binary {other}")),
        }
    }
}

fn sample_slurm_spec() -> kiln_fleet_core::autoscaler::AutoscalePoolSpec {
    kiln_fleet_core::autoscaler::AutoscalePoolSpec {
        pool_id: "hpc-gpu".into(),
        provider: kiln_fleet_core::autoscaler::ComputeProviderKind::Slurm,
        min_workers: 0,
        max_workers: 6,
        target_queue_per_worker: 2,
        scale_up_cooldown_ms: 30_000,
        scale_down_cooldown_ms: 60_000,
        max_scale_step: 4,
        unit_cost_cents_per_hour: 100,
        max_hourly_budget_cents: 1_000,
    }
}

fn sample_slurm_config(work_dir: std::path::PathBuf) -> crate::config::SlurmFleetConfig {
    crate::config::SlurmFleetConfig {
        enabled: true,
        cluster: "onix-hpc".to_owned(),
        default_partition: "gpu-a100".to_owned(),
        allowed_partitions: vec!["gpu-a100".to_owned()],
        account: None,
        qos: None,
        sbatch: std::path::PathBuf::from("/usr/bin/sbatch"),
        squeue: std::path::PathBuf::from("/usr/bin/squeue"),
        scancel: std::path::PathBuf::from("/usr/bin/scancel"),
        sacct: std::path::PathBuf::from("/usr/bin/sacct"),
        sinfo: std::path::PathBuf::from("/usr/bin/sinfo"),
        work_dir,
        max_cpus: 32,
        max_memory_mb: 65_536,
        max_gpus: 4,
        max_time_limit_minutes: 1_440,
        max_in_flight: 16,
        gres_gpu_prefix: None,
    }
}

#[test]
fn slurm_compute_provisioner_fails_closed_when_disabled() -> Result<(), String> {
    let slurm_spec = sample_slurm_spec();
    let unconfigured = super::super::SlurmComputeProvisioner::new(std::sync::Arc::new(
        crate::slurm::SlurmClusterBridge::new(None),
    ));
    let up_obs = kiln_fleet_core::autoscaler::AutoscaleObservation {
        queue_depth: 4,
        active_workers: 0,
        idle_workers: 0,
        draining_workers: 0,
        pressure_permille: 500,
        now_ms: 50_000,
        last_scale_ms: None,
    };
    let err = super::super::apply_compute_scale(&slurm_spec, &up_obs, &unconfigured)
        .err()
        .ok_or_else(|| "expected fail-closed unconfigured Slurm refusal".to_owned())?;
    assert!(err.contains("compute_provisioner_unavailable"), "{err}");
    Ok(())
}

#[test]
fn slurm_compute_provisioner_scales_up_and_down() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let slurm_spec = sample_slurm_spec();
    let runner = std::sync::Arc::new(MockSlurmScaleRunner {
        next_job_id: std::sync::atomic::AtomicU64::new(500),
        cancelled: std::sync::Mutex::new(Vec::new()),
    });
    let cfg = sample_slurm_config(dir.path().to_path_buf());
    let bridge = std::sync::Arc::new(crate::slurm::SlurmClusterBridge::with_runner(
        Some(cfg),
        std::sync::Arc::clone(&runner) as std::sync::Arc<dyn crate::slurm::SlurmCommandRunner>,
    ));
    let slurm_prov = std::sync::Arc::new(super::super::SlurmComputeProvisioner::new(bridge));
    let selected = super::super::provisioner_for_provider(
        kiln_fleet_core::autoscaler::ComputeProviderKind::Slurm,
        None,
        Some(std::sync::Arc::clone(&slurm_prov)),
    )?;
    assert_eq!(
        selected.kind(),
        kiln_fleet_core::autoscaler::ComputeProviderKind::Slurm
    );

    let up_obs = kiln_fleet_core::autoscaler::AutoscaleObservation {
        queue_depth: 4,
        active_workers: 0,
        idle_workers: 0,
        draining_workers: 0,
        pressure_permille: 500,
        now_ms: 50_000,
        last_scale_ms: None,
    };
    let up_report = super::super::apply_compute_scale(&slurm_spec, &up_obs, selected.as_ref())?;
    assert!(up_report.applied);
    assert_eq!(
        up_report.provider,
        kiln_fleet_core::autoscaler::ComputeProviderKind::Slurm
    );
    assert_eq!(up_report.provisioned.len(), 2);
    let active = slurm_prov.active_workers("hpc-gpu")?;
    assert_eq!(active.len(), 2);
    assert!(
        active
            .iter()
            .all(|l| l.provider == kiln_fleet_core::autoscaler::ComputeProviderKind::Slurm)
    );

    let down_obs = kiln_fleet_core::autoscaler::AutoscaleObservation {
        queue_depth: 0,
        active_workers: 1,
        idle_workers: 1,
        draining_workers: 0,
        pressure_permille: 100,
        now_ms: 150_000,
        last_scale_ms: Some(50_000),
    };
    let down_report = super::super::apply_compute_scale(&slurm_spec, &down_obs, selected.as_ref())?;
    assert!(down_report.applied);
    assert_eq!(down_report.retired.len(), 1);
    assert_eq!(slurm_prov.active_workers("hpc-gpu")?.len(), 1);
    let cancelled = runner
        .cancelled
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();
    assert_eq!(cancelled, vec!["501".to_owned()]);
    Ok(())
}
