//! Afterok dependency validation, `--chdir`, and repository/change metadata tests.

fn valid_chained_request() -> kiln_fleet_core::wire_types::SlurmSubmitRequest {
    kiln_fleet_core::wire_types::SlurmSubmitRequest {
        partition: "cpu".to_owned(),
        cpus: 4,
        memory_mb: 4_096,
        gpus: 0,
        time_limit_minutes: 45,
        command: vec!["omp".to_owned(), "--print".to_owned(), "ok".to_owned()],
        work_id: None,
        tenant: None,
        job_label: Some("cairn-node-b".to_owned()),
        expected_rv: None,
        depends_on_job_ids: vec!["101".to_owned(), "202".to_owned()],
        working_dir: Some("/srv/checkouts/kiln".to_owned()),
        repository: Some("OnixResearch/Kiln".to_owned()),
        change_id: Some("wire-cairn-dag".to_owned()),
    }
}

fn verify_negative_dependency_and_path_inputs(
    cfg: &crate::config::SlurmFleetConfig,
    valid: kiln_fleet_core::wire_types::SlurmSubmitRequest,
) {
    for bad_deps in [
        vec!["abc".to_owned()],
        vec![String::new()],
        vec!["123;rm -rf /".to_owned()],
        vec!["9".repeat(super::super::MAX_SLURM_JOB_ID_BYTES + 1)],
        (1..=super::super::MAX_SLURM_DEPENDS_ON_JOBS + 1)
            .map(|i| i.to_string())
            .collect::<Vec<_>>(),
    ] {
        let mut req = valid.clone();
        req.depends_on_job_ids = bad_deps;
        assert_eq!(
            super::super::validate_submit_request(cfg, &req)
                .err()
                .map(|e| e.code()),
            Some("slurm_dependency_invalid")
        );
    }

    for bad_dir in [
        "relative/path",
        "/srv/../etc",
        "/srv/bad\0dir",
        "/srv/bad\ndir",
        "",
    ] {
        let mut req = valid.clone();
        req.working_dir = Some(bad_dir.to_owned());
        assert_eq!(
            super::super::validate_submit_request(cfg, &req)
                .err()
                .map(|e| e.code()),
            Some("slurm_working_dir_invalid"),
            "expected rejection for working_dir={bad_dir:?}"
        );
    }

    let mut bad_repo = valid.clone();
    bad_repo.repository = Some("../escape".to_owned());
    assert_eq!(
        super::super::validate_submit_request(cfg, &bad_repo)
            .err()
            .map(|e| e.code()),
        Some("slurm_repository_invalid")
    );
    let mut bad_change = valid;
    bad_change.change_id = Some("../escape".to_owned());
    assert_eq!(
        super::super::validate_submit_request(cfg, &bad_change)
            .err()
            .map(|e| e.code()),
        Some("slurm_change_id_invalid")
    );
}

#[test]
fn submit_job_validates_and_emits_afterok_dependencies_chdir_and_metadata() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| unreachable!("{e}"));
    let cfg = super::test_config(dir.path().to_path_buf());
    let runner = std::sync::Arc::new(super::MockRunner::new(
        "cpu|up|0/2/0/2|0/64/0/64|infinite|(null)\n",
        "",
        "54321;onix-hpc\n",
    ));
    let bridge = super::super::SlurmClusterBridge::with_runner(
        Some(cfg.clone()),
        std::sync::Arc::clone(&runner) as std::sync::Arc<dyn super::super::SlurmCommandRunner>,
    );

    let valid = valid_chained_request();
    let submitted = bridge
        .submit_job(&valid, "alice", 20_000)
        .unwrap_or_else(|e| unreachable!("{e:?}"));
    assert_eq!(submitted.external_ref, "slurm:54321");

    let sbatch_calls = runner
        .sbatch_args
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();
    let args = sbatch_calls
        .first()
        .unwrap_or_else(|| unreachable!("expected recorded sbatch invocation"));
    assert!(args.iter().any(|a| a == "--dependency=afterok:101:202"));
    assert!(args.iter().any(|a| a == "--chdir=/srv/checkouts/kiln"));

    let tracked = bridge
        .tracked_job(&submitted.correlation_id)
        .unwrap_or_else(|| unreachable!("expected tracked metadata"));
    assert_eq!(tracked.depends_on_job_ids, vec!["101", "202"]);
    assert_eq!(
        tracked.working_dir,
        Some(std::path::PathBuf::from("/srv/checkouts/kiln"))
    );
    assert_eq!(tracked.repository.as_deref(), Some("onixresearch/kiln"));
    assert_eq!(tracked.change_id.as_deref(), Some("wire-cairn-dag"));

    verify_negative_dependency_and_path_inputs(&cfg, valid);
}
