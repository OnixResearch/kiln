use alloc::string::ToString;

/// Prove that a dry-run (`dry_run: true`) Slurm Cairn DAG preview/plan is valid.
///
/// Rejects missing checkout, empty repository, missing/archived root, dependency
/// cycles, invalid agent kind, and denied partitions (when Slurm is enabled).
/// Permits `AllTasksCompleted` and disabled/unconfigured Slurm for dry-run inspection.
pub fn prove_slurm_cairn_dag_plan(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    input: &super::SlurmCairnDagInput<'_>,
) -> Result<super::VerifiedSlurmCairnDagPlan, crate::surface::attest::ActionBlock> {
    let common = super::delta::validate_dag_common(auth, input)?;
    super::delta::validate_dag_optional_resources(input)?;
    let partition = match input.slurm {
        Some(s) if s.configured && s.enabled => Some(s.resolve_partition(input.partition)?),
        _ => match input.partition.map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => {
                if !crate::surface::attest::primer::epsilon::valid_partition_syntax(raw) {
                    return Err(crate::surface::attest::ActionBlock::SlurmPartitionNotAllowed);
                }
                Some(raw.to_string())
            }
            None => None,
        },
    };
    Ok(crate::surface::attest::VerifiedAction::new(
        super::SlurmCairnDagPlanPayload {
            repository: common.repo,
            root_change_id: common.root_cid,
            agent_kind: common.agent_kind,
            partition,
            cpus: input.cpus,
            memory_mb: input.memory_mb,
            time_limit_minutes: input.time_limit_minutes,
            launchability: common.verdict,
        },
    ))
}

/// Prove that a live (`dry_run: false`) Slurm Cairn DAG launch is legal and will
/// submit at least one incomplete node without hitting a coordinator error.
pub fn prove_slurm_cairn_dag_launch(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    input: &super::SlurmCairnDagInput<'_>,
) -> Result<super::VerifiedSlurmCairnDagLaunch, crate::surface::attest::ActionBlock> {
    let common = super::delta::validate_dag_common(auth, input)?;
    let (launchable_nodes, total_active_nodes) = match common.verdict {
        crate::cairn_dag::CairnDagLaunchability::Launchable {
            launchable_nodes,
            total_active_nodes,
            ..
        } => (launchable_nodes, total_active_nodes),
        other @ (crate::cairn_dag::CairnDagLaunchability::RepositoryEmpty
        | crate::cairn_dag::CairnDagLaunchability::NoActiveChanges
        | crate::cairn_dag::CairnDagLaunchability::RootNotFound
        | crate::cairn_dag::CairnDagLaunchability::RootArchived
        | crate::cairn_dag::CairnDagLaunchability::RootAlreadyCompleted { .. }
        | crate::cairn_dag::CairnDagLaunchability::AllTasksCompleted { .. }
        | crate::cairn_dag::CairnDagLaunchability::DependencyCycle) => {
            return Err(crate::surface::attest::ActionBlock::CairnDag(other));
        }
    };
    let readiness = input
        .slurm
        .ok_or(crate::surface::attest::ActionBlock::SlurmNotConfigured)?;
    readiness.require_live_capacity()?;
    let partition = readiness.resolve_partition(input.partition)?;
    super::delta::validate_dag_optional_resources(input)?;
    Ok(crate::surface::attest::VerifiedAction::new(
        super::SlurmCairnDagLaunchPayload {
            repository: common.repo,
            root_change_id: common.root_cid,
            agent_kind: common.agent_kind,
            partition,
            cpus: input.cpus,
            memory_mb: input.memory_mb,
            time_limit_minutes: input.time_limit_minutes,
            launchable_nodes,
            total_active_nodes,
        },
    ))
}
