//! Negative validation tests for Slurm Cairn DAG launching.

fn verify_negative_launch_cases(
    registry: &crate::projects::ProjectRegistry,
    bridge: &crate::slurm::SlurmClusterBridge,
    base_req: &kiln_fleet_core::wire_types::SlurmCairnDagLaunchRequest,
) -> Result<(), String> {
    let archived_err = super::super::launch_slurm_cairn_dag(
        registry,
        bridge,
        &kiln_fleet_core::wire_types::SlurmCairnDagLaunchRequest {
            root_change_id: Some("old-feature".to_owned()),
            ..base_req.clone()
        },
        "operator",
        1_000,
    )
    .err()
    .ok_or_else(|| "expected archived root error".to_owned())?;
    assert_eq!(archived_err.status(), 400);
    assert_eq!(archived_err.code(), "cairn_dag_root_archived");
    assert!(archived_err.message().contains("archived"));

    let missing_err = super::super::launch_slurm_cairn_dag(
        registry,
        bridge,
        &kiln_fleet_core::wire_types::SlurmCairnDagLaunchRequest {
            root_change_id: Some("does-not-exist".to_owned()),
            ..base_req.clone()
        },
        "operator",
        1_000,
    )
    .err()
    .ok_or_else(|| "expected missing root error".to_owned())?;
    assert_eq!(missing_err.status(), 404);
    assert_eq!(missing_err.code(), "cairn_dag_root_not_found");

    let part_err = super::super::launch_slurm_cairn_dag(
        registry,
        bridge,
        &kiln_fleet_core::wire_types::SlurmCairnDagLaunchRequest {
            partition: Some("bogus".to_owned()),
            ..base_req.clone()
        },
        "operator",
        1_000,
    )
    .err()
    .ok_or_else(|| "expected invalid partition error".to_owned())?;
    assert_eq!(part_err.status(), 400);
    assert_eq!(part_err.code(), "slurm_partition_denied");

    let agent_err = super::super::launch_slurm_cairn_dag(
        registry,
        bridge,
        &kiln_fleet_core::wire_types::SlurmCairnDagLaunchRequest {
            agent_kind: Some("evil-sh".to_owned()),
            ..base_req.clone()
        },
        "operator",
        1_000,
    )
    .err()
    .ok_or_else(|| "expected invalid agent error".to_owned())?;
    assert_eq!(agent_err.status(), 400);
    assert_eq!(agent_err.code(), "cairn_dag_agent_invalid");
    Ok(())
}

fn verify_missing_and_empty_repo(
    registry: &crate::projects::ProjectRegistry,
    bridge: &crate::slurm::SlurmClusterBridge,
    base_req: &kiln_fleet_core::wire_types::SlurmCairnDagLaunchRequest,
) -> Result<(), String> {
    let missing_repo = super::super::launch_slurm_cairn_dag(
        registry,
        bridge,
        &kiln_fleet_core::wire_types::SlurmCairnDagLaunchRequest {
            repository: "onixresearch/unknown".to_owned(),
            ..base_req.clone()
        },
        "operator",
        1_000,
    )
    .err()
    .ok_or_else(|| "expected missing repo error".to_owned())?;
    assert_eq!(missing_repo.status(), 404);

    let empty_err =
        super::super::launch_slurm_cairn_dag(registry, bridge, base_req, "operator", 1_000)
            .err()
            .ok_or_else(|| "expected empty dag error".to_owned())?;
    assert_eq!(empty_err.status(), 400);
    assert_eq!(empty_err.code(), "cairn_dag_empty");
    Ok(())
}

#[test]
fn launch_slurm_cairn_dag_rejects_empty_repo_archived_root_bad_partition_and_completed_live()
-> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
    let checkout = dir.path().join("repo");
    std::fs::create_dir_all(&checkout).map_err(|err| err.to_string())?;

    let runner = std::sync::Arc::new(super::SequentialMockSlurm::new(900));
    let (registry, bridge) =
        super::test_registry_and_bridge(dir.path(), &checkout, std::sync::Arc::clone(&runner))?;

    let base_req = kiln_fleet_core::wire_types::SlurmCairnDagLaunchRequest {
        repository: "onixresearch/kiln".to_owned(),
        root_change_id: None,
        agent_kind: Some("omp".to_owned()),
        partition: None,
        cpus: None,
        memory_mb: None,
        time_limit_minutes: None,
        dry_run: true,
    };
    verify_missing_and_empty_repo(&registry, &bridge, &base_req)?;

    super::write_cairn_change(
        &checkout,
        "done-only",
        crate::cairn_lifecycle::CairnStage::Ready,
        &[],
        true,
    )?;
    let archived_dir = checkout
        .join(".cairn")
        .join("archive")
        .join("2026-12-01-old-feature");
    std::fs::create_dir_all(&archived_dir).map_err(|err| err.to_string())?;
    std::fs::write(archived_dir.join("proposal.md"), "# Old\nArchived.\n")
        .map_err(|err| err.to_string())?;

    verify_negative_launch_cases(&registry, &bridge, &base_req)?;

    let dry =
        super::super::launch_slurm_cairn_dag(&registry, &bridge, &base_req, "operator", 1_000)
            .map_err(|err| format!("{err:?}"))?;
    assert_eq!(dry.skipped_count, 1);
    assert_eq!(dry.submitted_count, 0);
    let live_err = super::super::launch_slurm_cairn_dag(
        &registry,
        &bridge,
        &kiln_fleet_core::wire_types::SlurmCairnDagLaunchRequest {
            dry_run: false,
            ..base_req
        },
        "operator",
        1_000,
    )
    .err()
    .ok_or_else(|| "expected no launchable changes error".to_owned())?;
    assert_eq!(live_err.status(), 400);
    assert_eq!(live_err.code(), "cairn_dag_no_launchable_changes");
    Ok(())
}
