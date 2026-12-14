//! Negative validation tests for Slurm Cairn DAG launching.

fn expect_launch_error(
    registry: &crate::projects::ProjectRegistry,
    bridge: &crate::slurm::SlurmClusterBridge,
    req: &kiln_fleet_core::wire_types::SlurmCairnDagLaunchRequest,
    label: &str,
    expected_status: u16,
    expected_code: Option<&str>,
) -> Result<super::super::CairnDagError, String> {
    let err = super::super::launch_slurm_cairn_dag(registry, bridge, req, "operator", 1_000)
        .err()
        .ok_or_else(|| format!("expected {label} error"))?;
    assert_eq!(err.status(), expected_status);
    if let Some(code) = expected_code {
        assert_eq!(err.code(), code);
    }
    Ok(err)
}

fn verify_negative_launch_cases(
    registry: &crate::projects::ProjectRegistry,
    bridge: &crate::slurm::SlurmClusterBridge,
    base_req: &kiln_fleet_core::wire_types::SlurmCairnDagLaunchRequest,
) -> Result<(), String> {
    let archived_err = expect_launch_error(
        registry,
        bridge,
        &kiln_fleet_core::wire_types::SlurmCairnDagLaunchRequest {
            root_change_id: Some("old-feature".to_owned()),
            ..base_req.clone()
        },
        "archived root",
        400,
        Some("cairn_dag_root_archived"),
    )?;
    assert!(archived_err.message().contains("archived"));

    let _ = expect_launch_error(
        registry,
        bridge,
        &kiln_fleet_core::wire_types::SlurmCairnDagLaunchRequest {
            root_change_id: Some("does-not-exist".to_owned()),
            ..base_req.clone()
        },
        "missing root",
        404,
        Some("cairn_dag_root_not_found"),
    )?;
    let _ = expect_launch_error(
        registry,
        bridge,
        &kiln_fleet_core::wire_types::SlurmCairnDagLaunchRequest {
            partition: Some("bogus".to_owned()),
            ..base_req.clone()
        },
        "invalid partition",
        400,
        Some("slurm_partition_denied"),
    )?;
    let _ = expect_launch_error(
        registry,
        bridge,
        &kiln_fleet_core::wire_types::SlurmCairnDagLaunchRequest {
            agent_kind: Some("evil-sh".to_owned()),
            ..base_req.clone()
        },
        "invalid agent",
        400,
        Some("cairn_dag_agent_invalid"),
    )?;
    Ok(())
}

fn verify_missing_and_empty_repo(
    registry: &crate::projects::ProjectRegistry,
    bridge: &crate::slurm::SlurmClusterBridge,
    base_req: &kiln_fleet_core::wire_types::SlurmCairnDagLaunchRequest,
) -> Result<(), String> {
    let _ = expect_launch_error(
        registry,
        bridge,
        &kiln_fleet_core::wire_types::SlurmCairnDagLaunchRequest {
            repository: "onixresearch/unknown".to_owned(),
            ..base_req.clone()
        },
        "missing repo",
        404,
        None,
    )?;
    let _ = expect_launch_error(
        registry,
        bridge,
        base_req,
        "empty dag",
        400,
        Some("cairn_dag_empty"),
    )?;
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
