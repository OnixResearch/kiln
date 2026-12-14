//! Job detail tests for pending, post-restart, and invalid job lookups.

fn pending_submit_request() -> kiln_fleet_core::wire_types::SlurmSubmitRequest {
    kiln_fleet_core::wire_types::SlurmSubmitRequest {
        partition: "gpu-a100".to_owned(),
        cpus: 2,
        memory_mb: 1_024,
        gpus: 0,
        time_limit_minutes: 15,
        command: vec!["/bin/true".to_owned()],
        work_id: None,
        tenant: None,
        job_label: Some("pending-job".to_owned()),
        expected_rv: None,
        depends_on_job_ids: Vec::new(),
        working_dir: None,
        repository: None,
        change_id: None,
    }
}

fn verify_post_restart_logs_and_rejections(
    bridge: &super::super::SlurmClusterBridge,
    work_dir: &std::path::Path,
    corr_42: &str,
) {
    let live_no_logs = bridge
        .job_detail("42", 2_000)
        .unwrap_or_else(|e| unreachable!("{e:?}"));
    assert_eq!(live_no_logs.job.external_ref, "slurm:42");
    assert_eq!(live_no_logs.stdout_tail, None);
    assert_eq!(live_no_logs.stderr_tail, None);

    std::fs::write(
        work_dir.join(format!("kiln-{corr_42}.out")),
        "hello stdout\n",
    )
    .unwrap_or_else(|e| unreachable!("{e}"));
    std::fs::write(
        work_dir.join(format!("kiln-{corr_42}.err")),
        "hello stderr\n",
    )
    .unwrap_or_else(|e| unreachable!("{e}"));
    let live_with_logs = bridge
        .job_detail("42", 2_000)
        .unwrap_or_else(|e| unreachable!("{e:?}"));
    assert_eq!(
        live_with_logs.stdout_tail.as_deref(),
        Some("hello stdout\n")
    );
    assert_eq!(
        live_with_logs.stderr_tail.as_deref(),
        Some("hello stderr\n")
    );

    for bad in ["", "   ", "../etc", "a/b", "42\n"] {
        let err = bridge
            .job_detail(bad, 2_000)
            .err()
            .unwrap_or_else(|| unreachable!("expected invalid id error for {bad:?}"));
        assert_eq!(err.status(), 400);
        assert_eq!(err.code(), "slurm_job_id_invalid");
    }

    let err = bridge
        .job_detail("999999", 2_000)
        .err()
        .unwrap_or_else(|| unreachable!("expected not found error"));
    assert_eq!(err.status(), 404);
    assert_eq!(err.code(), "slurm_job_not_found");
}

#[test]
fn job_detail_handles_pending_missing_logs_post_restart_logs_and_invalid_ids() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| unreachable!("{e}"));
    let work_dir = dir.path().join("slurm-work");
    std::fs::create_dir_all(&work_dir).unwrap_or_else(|e| unreachable!("{e}"));
    let cfg = super::test_config(work_dir.clone());

    let corr_42 = super::super::deterministic_observed_correlation_id("42");
    let runner = std::sync::Arc::new(super::MockRunner::new(
        "gpu-a100|up|0/2/0/2|0/32/0/32|infinite|(null)\n",
        "42|cairn-job|gpu-a100|RUNNING|4|8192M|gres:gpu:0|00:01:00|01:00:00|node1\n",
        "77;test-cluster\n",
    ));
    let bridge = super::super::SlurmClusterBridge::with_runner(
        Some(cfg),
        runner as std::sync::Arc<dyn super::super::SlurmCommandRunner>,
    );

    let submitted = bridge
        .submit_job(&pending_submit_request(), "operator", 1_000)
        .unwrap_or_else(|e| unreachable!("{e:?}"));
    let pending_detail = bridge
        .job_detail(&submitted.correlation_id, 2_000)
        .unwrap_or_else(|e| unreachable!("{e:?}"));
    assert_eq!(pending_detail.stdout_tail, None);
    assert_eq!(pending_detail.stderr_tail, None);

    verify_post_restart_logs_and_rejections(&bridge, &work_dir, &corr_42);
}

#[test]
fn is_blake3_hex_id_enforces_canonical_lowercase_hex() {
    assert!(super::super::codec::rules::is_blake3_hex_id(
        &"a".repeat(64)
    ));
    assert!(super::super::codec::rules::is_blake3_hex_id(
        &"0123456789abcdef".repeat(4)
    ));
    assert!(!super::super::codec::rules::is_blake3_hex_id(
        &"A".repeat(64)
    ));
    assert!(!super::super::codec::rules::is_blake3_hex_id(&format!(
        "{}A",
        "a".repeat(63)
    )));
    assert!(!super::super::codec::rules::is_blake3_hex_id(
        &"a".repeat(63)
    ));
    assert!(!super::super::codec::rules::is_blake3_hex_id(
        &"a".repeat(65)
    ));
}
