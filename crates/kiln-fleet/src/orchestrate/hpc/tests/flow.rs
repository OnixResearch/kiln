//! Cache, submit, bounded log tail, cancel, and unconfigured bridge tests.

fn gpu_submit_request() -> kiln_fleet_core::wire_types::SlurmSubmitRequest {
    kiln_fleet_core::wire_types::SlurmSubmitRequest {
        partition: "gpu-a100".to_owned(),
        cpus: 4,
        memory_mb: 8_192,
        gpus: 2,
        time_limit_minutes: 30,
        command: vec!["nix".to_owned(), "build".to_owned()],
        work_id: None,
        tenant: None,
        job_label: Some("train-1".to_owned()),
        expected_rv: None,
        depends_on_job_ids: Vec::new(),
        working_dir: None,
        repository: None,
        change_id: None,
    }
}

fn verify_cache_and_submit(
    bridge: &super::super::SlurmClusterBridge,
    runner: &super::MockRunner,
    req: &kiln_fleet_core::wire_types::SlurmSubmitRequest,
) -> kiln_fleet_core::wire_types::SlurmJobSummaryDto {
    let s1 = bridge.status(10_000);
    let s2 = bridge.status(12_000);
    assert!(s1.configured);
    assert!(s1.enabled);
    assert_eq!(s1.partitions.len(), 1);
    assert_eq!(s2.cached_at_ms, 10_000);
    assert_eq!(
        runner.sinfo_calls.load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    assert_eq!(
        runner
            .squeue_calls
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );

    let submitted = bridge
        .submit_job(req, "alice", 12_500)
        .unwrap_or_else(|e| unreachable!("{e:?}"));
    assert_eq!(submitted.external_ref, "slurm:98765");
    assert_eq!(submitted.correlation_id.len(), 64);
    assert_eq!(submitted.gpus, 2);
    let recorded_sbatch = runner
        .sbatch_args
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();
    assert!(
        recorded_sbatch
            .first()
            .is_some_and(|args| args.iter().any(|a| a == "--gres=gpu:a100:2"))
    );
    submitted
}

fn verify_tail_cancel_and_rejections(
    bridge: &super::super::SlurmClusterBridge,
    runner: &super::MockRunner,
    work_dir: &std::path::Path,
    correlation_id: &str,
    req: kiln_fleet_core::wire_types::SlurmSubmitRequest,
) {
    let log_file = work_dir.join(format!("kiln-{correlation_id}.out"));
    let oversized = format!(
        "{}END-MARKER",
        "x".repeat(super::super::SLURM_LOG_TAIL_MAX_BYTES + 256)
    );
    std::fs::write(&log_file, &oversized).unwrap_or_else(|e| unreachable!("{e}"));
    let detail = bridge
        .job_detail(correlation_id, 13_000)
        .unwrap_or_else(|e| unreachable!("{e:?}"));
    let tail = detail.stdout_tail.unwrap_or_default();
    assert_eq!(tail.len(), super::super::SLURM_LOG_TAIL_MAX_BYTES);
    assert!(tail.ends_with("END-MARKER"));

    let cancelled = bridge
        .cancel_job(correlation_id, Some("done"), "alice")
        .unwrap_or_else(|e| unreachable!("{e:?}"));
    assert_eq!(cancelled.phase, "cancelled");
    let scancel_calls = runner
        .scancel_args
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();
    assert_eq!(scancel_calls, vec![vec!["98765".to_owned()]]);

    let mut bad_part = req.clone();
    bad_part.partition = "secret".to_owned();
    assert_eq!(
        bridge
            .submit_job(&bad_part, "alice", 14_000)
            .err()
            .map(|e| e.code()),
        Some("slurm_partition_denied")
    );
    let mut bad_cmd = req;
    bad_cmd.command = vec!["echo\nrm".to_owned()];
    assert_eq!(
        bridge
            .submit_job(&bad_cmd, "alice", 14_000)
            .err()
            .map(|e| e.code()),
        Some("slurm_command_invalid")
    );
}

#[test]
fn bridge_caches_status_submits_cancels_and_reads_bounded_log_tail() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| unreachable!("{e}"));
    let runner = std::sync::Arc::new(super::MockRunner::new(
        "gpu-a100*|up|0/2/0/2|0/64/0/64|1-00:00:00|gpu:a100:4\n",
        "",
        "98765;onix-hpc\n",
    ));
    let bridge = super::super::SlurmClusterBridge::with_runner(
        Some(super::test_config(dir.path().to_path_buf())),
        std::sync::Arc::clone(&runner) as std::sync::Arc<dyn super::super::SlurmCommandRunner>,
    );
    let req = gpu_submit_request();
    let submitted = verify_cache_and_submit(&bridge, &runner, &req);
    verify_tail_cancel_and_rejections(&bridge, &runner, dir.path(), &submitted.correlation_id, req);
}

#[test]
fn unconfigured_bridge_returns_clean_status_and_fails_closed_on_mutations() {
    let bridge = super::super::SlurmClusterBridge::new(None);
    let status = bridge.status(1_000);
    assert!(!status.configured);
    assert!(!status.enabled);
    let req = kiln_fleet_core::wire_types::SlurmSubmitRequest {
        partition: "cpu".to_owned(),
        cpus: 2,
        memory_mb: 1_024,
        gpus: 0,
        time_limit_minutes: 10,
        command: vec!["true".to_owned()],
        work_id: None,
        tenant: None,
        job_label: None,
        expected_rv: None,
        depends_on_job_ids: Vec::new(),
        working_dir: None,
        repository: None,
        change_id: None,
    };
    assert_eq!(
        bridge
            .submit_job(&req, "op", 1_000)
            .err()
            .map(|e| e.status()),
        Some(501)
    );
    assert_eq!(
        bridge.job_detail("123", 1_000).err().map(|e| e.status()),
        Some(501)
    );
    assert_eq!(
        bridge
            .cancel_job("123", None, "op")
            .err()
            .map(|e| e.status()),
        Some(501)
    );
}

#[derive(Debug)]
struct FailingSqueueRunner {
    sbatch_calls: std::sync::atomic::AtomicUsize,
}

impl super::super::SlurmCommandRunner for FailingSqueueRunner {
    fn run(
        &self,
        program: &std::path::Path,
        _args: &[String],
        _work_dir: &std::path::Path,
        _stdin: Option<&[u8]>,
    ) -> Result<super::super::SlurmCommandOutput, String> {
        let name = program
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        match name {
            "sinfo" => Ok(super::super::SlurmCommandOutput {
                exit_code: Some(0),
                stdout: "gpu-a100*|up|0/2/0/2|0/64/0/64|1-00:00:00|gpu:a100:4\n".to_owned(),
                stderr: String::new(),
            }),
            "squeue" => Err("slurmctld unreachable".to_owned()),
            "sbatch" => {
                self.sbatch_calls
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(super::super::SlurmCommandOutput {
                    exit_code: Some(0),
                    stdout: "99999;onix-hpc\n".to_owned(),
                    stderr: String::new(),
                })
            }
            other => Err(format!("unexpected slurm tool {other}")),
        }
    }
}

#[test]
fn submit_job_fails_closed_when_squeue_status_fails_and_never_invokes_sbatch() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| unreachable!("{e}"));
    let runner = std::sync::Arc::new(FailingSqueueRunner {
        sbatch_calls: std::sync::atomic::AtomicUsize::new(0),
    });
    let bridge = super::super::SlurmClusterBridge::with_runner(
        Some(super::test_config(dir.path().to_path_buf())),
        std::sync::Arc::clone(&runner) as std::sync::Arc<dyn super::super::SlurmCommandRunner>,
    );
    let req = gpu_submit_request();
    let err = bridge
        .submit_job(&req, "alice", 20_000)
        .err()
        .unwrap_or_else(|| unreachable!("expected fail-closed error when squeue fails"));
    assert_eq!(err.code(), "slurm_squeue_unavailable");
    assert_eq!(
        runner
            .sbatch_calls
            .load(std::sync::atomic::Ordering::SeqCst),
        0,
        "sbatch MUST NOT be invoked when squeue fails"
    );
}
