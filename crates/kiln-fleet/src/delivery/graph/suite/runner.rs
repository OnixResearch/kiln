//! Unit tests for Slurm Cairn DAG dry-run planning, live `afterok` chaining,
//! skipped-node dependency propagation, and negative validation paths.

fn verify_dry_run_response(
    dry: &kiln_fleet_core::wire_types::SlurmCairnDagLaunchResponse,
    runner: &super::SequentialMockSlurm,
) -> Result<(), String> {
    assert!(dry.wave_id.starts_with("cdw-"));
    assert_eq!(dry.wave_id.len(), 20);
    assert!(dry.dry_run);
    assert_eq!(dry.submitted_count, 0);
    assert_eq!(dry.skipped_count, 1);
    assert_eq!(dry.nodes.len(), 3);
    let child_dry = dry
        .nodes
        .iter()
        .find(|n| n.change_id == "child")
        .ok_or_else(|| "missing child node".to_owned())?;
    assert_eq!(child_dry.dependency_expr.as_deref(), Some("afterok:base"));
    assert!(child_dry.slurm_job_id.is_none());
    let done_dry = dry
        .nodes
        .iter()
        .find(|n| n.change_id == "done-node")
        .ok_or_else(|| "missing done-node".to_owned())?;
    assert_eq!(
        done_dry.skipped_reason.as_deref(),
        Some("all_tasks_completed")
    );
    let is_empty = runner
        .recorded_sbatch
        .lock()
        .map_err(|err| err.to_string())?
        .is_empty();
    assert!(is_empty);
    Ok(())
}

fn verify_live_chain_response(
    live: &kiln_fleet_core::wire_types::SlurmCairnDagLaunchResponse,
    runner: &super::SequentialMockSlurm,
    checkout: &std::path::Path,
) -> Result<(), String> {
    assert!(!live.dry_run);
    assert_eq!(live.submitted_count, 2);
    assert_eq!(live.skipped_count, 1);
    let base_node = live
        .nodes
        .iter()
        .find(|n| n.change_id == "base")
        .ok_or_else(|| "missing base".to_owned())?;
    assert_eq!(base_node.slurm_job_id.as_deref(), Some("500"));
    assert_eq!(base_node.dependency_expr, None);
    let child_node = live
        .nodes
        .iter()
        .find(|n| n.change_id == "child")
        .ok_or_else(|| "missing child".to_owned())?;
    assert_eq!(child_node.slurm_job_id.as_deref(), Some("501"));
    assert_eq!(child_node.dependency_expr.as_deref(), Some("afterok:500"));

    let sbatch_calls = runner
        .recorded_sbatch
        .lock()
        .map_err(|err| err.to_string())?
        .clone();
    assert_eq!(sbatch_calls.len(), 2);
    assert!(
        !sbatch_calls
            .first()
            .is_some_and(|args| args.iter().any(|a| a.starts_with("--dependency=")))
    );
    assert!(
        sbatch_calls
            .get(1)
            .is_some_and(|args| args.iter().any(|a| a == "--dependency=afterok:500"))
    );
    // Remote Slurm compute nodes (e.g. `aspen1`) may not have the coordinator's
    // local checkout path; `submit_live_dag_node` must NOT pass `--chdir=<checkout>`
    // so the self-bootstrapping script can resolve or clone the repo itself.
    let local_chdir = format!("--chdir={}", checkout.display());
    assert!(
        !sbatch_calls
            .get(1)
            .is_some_and(|args| args.iter().any(|a| a == &local_chdir))
    );
    Ok(())
}

#[test]
fn launch_slurm_cairn_dag_supports_dry_run_and_real_afterok_chaining() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
    let checkout = dir.path().join("repo");
    super::write_cairn_change(
        &checkout,
        "base",
        crate::cairn_lifecycle::CairnStage::Ready,
        &[],
        false,
    )?;
    super::write_cairn_change(
        &checkout,
        "child",
        crate::cairn_lifecycle::CairnStage::Ready,
        &["base"],
        false,
    )?;
    super::write_cairn_change(
        &checkout,
        "done-node",
        crate::cairn_lifecycle::CairnStage::Ready,
        &[],
        true,
    )?;

    let runner = std::sync::Arc::new(super::SequentialMockSlurm::new(500));
    let (registry, bridge) =
        super::test_registry_and_bridge(dir.path(), &checkout, std::sync::Arc::clone(&runner))?;

    let dry_req = kiln_fleet_core::wire_types::SlurmCairnDagLaunchRequest {
        repository: "onixresearch/kiln".to_owned(),
        root_change_id: None,
        agent_kind: Some("claude".to_owned()),
        partition: None,
        cpus: Some(4),
        memory_mb: Some(8_192),
        time_limit_minutes: Some(60),
        dry_run: true,
    };
    let dry =
        super::super::launch_slurm_cairn_dag(&registry, &bridge, &dry_req, "operator", 10_000)
            .map_err(|err| format!("{err:?}"))?;
    verify_dry_run_response(&dry, &runner)?;

    let live_req = kiln_fleet_core::wire_types::SlurmCairnDagLaunchRequest {
        dry_run: false,
        ..dry_req
    };
    let live =
        super::super::launch_slurm_cairn_dag(&registry, &bridge, &live_req, "operator", 11_000)
            .map_err(|err| format!("{err:?}"))?;
    verify_live_chain_response(&live, &runner, &checkout)
}

#[test]
fn launch_slurm_cairn_dag_propagates_deps_through_skipped_nodes_and_deduplicates_dry_run()
-> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
    let checkout = dir.path().join("repo");
    super::write_cairn_change(
        &checkout,
        "root",
        crate::cairn_lifecycle::CairnStage::Ready,
        &[],
        false,
    )?;
    super::write_cairn_change(
        &checkout,
        "mid",
        crate::cairn_lifecycle::CairnStage::Ready,
        &["root"],
        true,
    )?;
    super::write_cairn_change(
        &checkout,
        "leaf",
        crate::cairn_lifecycle::CairnStage::Ready,
        &["mid", "mid"],
        false,
    )?;

    let runner = std::sync::Arc::new(super::SequentialMockSlurm::new(700));
    let (registry, bridge) =
        super::test_registry_and_bridge(dir.path(), &checkout, std::sync::Arc::clone(&runner))?;

    let dry_req = kiln_fleet_core::wire_types::SlurmCairnDagLaunchRequest {
        repository: "onixresearch/kiln".to_owned(),
        root_change_id: None,
        agent_kind: Some("omp".to_owned()),
        partition: None,
        cpus: None,
        memory_mb: None,
        time_limit_minutes: None,
        dry_run: true,
    };
    let dry =
        super::super::launch_slurm_cairn_dag(&registry, &bridge, &dry_req, "operator", 20_000)
            .map_err(|err| format!("{err:?}"))?;
    let leaf_dry = dry
        .nodes
        .iter()
        .find(|n| n.change_id == "leaf")
        .ok_or_else(|| "missing leaf".to_owned())?;
    assert_eq!(leaf_dry.dependency_expr.as_deref(), Some("afterok:root"));

    let live = super::super::launch_slurm_cairn_dag(
        &registry,
        &bridge,
        &kiln_fleet_core::wire_types::SlurmCairnDagLaunchRequest {
            dry_run: false,
            ..dry_req
        },
        "operator",
        21_000,
    )
    .map_err(|err| format!("{err:?}"))?;
    assert_eq!(live.submitted_count, 2);
    assert_eq!(live.skipped_count, 1);
    let leaf_live = live
        .nodes
        .iter()
        .find(|n| n.change_id == "leaf")
        .ok_or_else(|| "missing leaf".to_owned())?;
    assert_eq!(leaf_live.dependency_expr.as_deref(), Some("afterok:700"));
    Ok(())
}
