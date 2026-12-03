/// Input parameters for proving a Slurm Cairn DAG dry-run plan or live launch.
#[derive(Clone, Copy, Debug)]
pub struct SlurmCairnDagInput<'a> {
    pub candidates: &'a [crate::cairn_dag::CairnLaunchCandidate<'a>],
    pub repository: &'a str,
    pub root_change_id: Option<&'a str>,
    pub project_has_checkout: bool,
    pub agent_kind: Option<&'a str>,
    pub partition: Option<&'a str>,
    pub cpus: Option<u32>,
    pub memory_mb: Option<u64>,
    pub time_limit_minutes: Option<u32>,
    pub slurm: Option<&'a crate::surface::attest::SlurmReadiness>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SlurmCairnDagPlanPayload {
    pub repository: crate::wire_types::RepoSlug,
    pub root_change_id: Option<crate::wire_types::CairnChangeId>,
    pub agent_kind: &'static str,
    pub partition: Option<alloc::string::String>,
    pub cpus: Option<u32>,
    pub memory_mb: Option<u64>,
    pub time_limit_minutes: Option<u32>,
    pub launchability: crate::cairn_dag::CairnDagLaunchability,
}
pub type VerifiedSlurmCairnDagPlan =
    crate::surface::attest::VerifiedAction<SlurmCairnDagPlanPayload>;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SlurmCairnDagLaunchPayload {
    pub repository: crate::wire_types::RepoSlug,
    pub root_change_id: Option<crate::wire_types::CairnChangeId>,
    pub agent_kind: &'static str,
    pub partition: alloc::string::String,
    pub cpus: Option<u32>,
    pub memory_mb: Option<u64>,
    pub time_limit_minutes: Option<u32>,
    pub launchable_nodes: usize,
    pub total_active_nodes: usize,
}
pub type VerifiedSlurmCairnDagLaunch =
    crate::surface::attest::VerifiedAction<SlurmCairnDagLaunchPayload>;

#[derive(Debug)]
pub(super) struct ValidatedDagCommon {
    pub(super) repo: crate::wire_types::RepoSlug,
    pub(super) root_cid: Option<crate::wire_types::CairnChangeId>,
    pub(super) agent_kind: &'static str,
    pub(super) verdict: crate::cairn_dag::CairnDagLaunchability,
}

fn parse_dag_root_and_agent(
    input: &SlurmCairnDagInput<'_>,
) -> Result<
    (Option<crate::wire_types::CairnChangeId>, &'static str),
    crate::surface::attest::ActionBlock,
> {
    let root_cid = match input
        .root_change_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(
            crate::wire_types::CairnChangeId::parse(raw).map_err(|detail| {
                crate::surface::attest::ActionBlock::InvalidInput {
                    field: "root_change_id",
                    detail,
                }
            })?,
        ),
        None => None,
    };
    let agent_kind = crate::surface::attest::normalize_cairn_agent_kind(input.agent_kind)
        .ok_or_else(|| crate::surface::attest::ActionBlock::InvalidInput {
            field: "agent_kind",
            detail: alloc::format!(
                "must be one of: {}",
                crate::surface::attest::ALLOWED_CAIRN_AGENT_KINDS.join(", ")
            ),
        })?;
    Ok((root_cid, agent_kind))
}

pub(super) fn validate_dag_common(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    input: &SlurmCairnDagInput<'_>,
) -> Result<ValidatedDagCommon, crate::surface::attest::ActionBlock> {
    let repo = crate::wire_types::RepoSlug::parse(input.repository.trim()).map_err(|detail| {
        crate::surface::attest::ActionBlock::InvalidInput {
            field: "repository",
            detail,
        }
    })?;
    auth.authorize_action(
        crate::tokens::ApiTokenAction::TriggerBuild,
        Some(repo.as_str()),
    )?;
    if !input.project_has_checkout {
        return Err(crate::surface::attest::ActionBlock::ProjectMissingCheckout);
    }
    let (root_cid, agent_kind) = parse_dag_root_and_agent(input)?;
    let verdict = crate::cairn_dag::evaluate_cairn_dag_launchability(
        input.candidates,
        repo.as_str(),
        root_cid
            .as_ref()
            .map(crate::wire_types::CairnChangeId::as_str),
    );
    match verdict {
        crate::cairn_dag::CairnDagLaunchability::RepositoryEmpty
        | crate::cairn_dag::CairnDagLaunchability::NoActiveChanges
        | crate::cairn_dag::CairnDagLaunchability::RootNotFound
        | crate::cairn_dag::CairnDagLaunchability::RootArchived
        | crate::cairn_dag::CairnDagLaunchability::DependencyCycle => {
            return Err(crate::surface::attest::ActionBlock::CairnDag(verdict));
        }
        crate::cairn_dag::CairnDagLaunchability::Launchable { .. }
        | crate::cairn_dag::CairnDagLaunchability::RootAlreadyCompleted { .. }
        | crate::cairn_dag::CairnDagLaunchability::AllTasksCompleted { .. } => {}
    }

    Ok(ValidatedDagCommon {
        repo,
        root_cid,
        agent_kind,
        verdict,
    })
}

pub(super) fn validate_dag_optional_resources(
    input: &SlurmCairnDagInput<'_>,
) -> Result<(), crate::surface::attest::ActionBlock> {
    let (max_cpus, max_mem, max_time) = match input.slurm {
        Some(s) if s.configured && s.enabled => (
            if s.max_cpus > 0 {
                s.max_cpus
            } else {
                crate::surface::attest::MAX_SLURM_CPUS_LIMIT
            },
            if s.max_memory_mb > 0 {
                s.max_memory_mb
            } else {
                crate::surface::attest::MAX_SLURM_MEMORY_MB_LIMIT
            },
            if s.max_time_limit_minutes > 0 {
                s.max_time_limit_minutes
            } else {
                crate::surface::attest::MAX_SLURM_TIME_LIMIT_MINUTES
            },
        ),
        _ => (
            crate::surface::attest::MAX_SLURM_CPUS_LIMIT,
            crate::surface::attest::MAX_SLURM_MEMORY_MB_LIMIT,
            crate::surface::attest::MAX_SLURM_TIME_LIMIT_MINUTES,
        ),
    };
    if let Some(cpus) = input.cpus
        && (cpus == 0 || cpus > max_cpus)
    {
        return Err(crate::surface::attest::ActionBlock::InvalidInput {
            field: "cpus",
            detail: alloc::format!("must lie within 1..={max_cpus}"),
        });
    }
    if let Some(mem) = input.memory_mb
        && (mem < crate::surface::attest::MIN_SLURM_MEMORY_MB || mem > max_mem)
    {
        return Err(crate::surface::attest::ActionBlock::InvalidInput {
            field: "memory_mb",
            detail: alloc::format!(
                "must lie within {}..={max_mem}",
                crate::surface::attest::MIN_SLURM_MEMORY_MB
            ),
        });
    }
    if let Some(time) = input.time_limit_minutes
        && (time == 0 || time > max_time)
    {
        return Err(crate::surface::attest::ActionBlock::InvalidInput {
            field: "time_limit_minutes",
            detail: alloc::format!("must lie within 1..={max_time}"),
        });
    }
    Ok(())
}
