//! Slurm resource limit resolution for live and dry-run Cairn DAG launches.

pub(super) struct DagResources {
    pub(super) partition: String,
    pub(super) cpus: u32,
    pub(super) memory_mb: u64,
    pub(super) time_limit_minutes: u32,
}

pub(super) fn resolve_dag_resources(
    slurm: &crate::slurm::SlurmClusterBridge,
    req: &kiln_fleet_core::wire_types::SlurmCairnDagLaunchRequest,
) -> Result<DagResources, super::super::fault::CairnDagError> {
    if let Some(cfg) = slurm.config()
        && cfg.enabled
    {
        return resolve_configured_resources(cfg, req);
    }
    if !req.dry_run {
        return Err(super::super::fault::CairnDagError::NotConfigured {
            code: "slurm_not_configured",
            message: "slurm cluster integration is not configured or enabled".to_owned(),
        });
    }
    resolve_dry_run_resources(req)
}

fn resolve_configured_resources(
    cfg: &crate::config::SlurmFleetConfig,
    req: &kiln_fleet_core::wire_types::SlurmCairnDagLaunchRequest,
) -> Result<DagResources, super::super::fault::CairnDagError> {
    let partition = req
        .partition
        .clone()
        .unwrap_or_else(|| cfg.default_partition.clone());
    if !cfg
        .allowed_partitions
        .iter()
        .any(|allowed| allowed == &partition)
    {
        return Err(super::super::fault::CairnDagError::InvalidInput {
            code: "slurm_partition_denied",
            message: format!("partition {partition:?} is not in allowed_partitions"),
        });
    }
    let cpus = req
        .cpus
        .unwrap_or_else(|| super::super::consts::DEFAULT_CAIRN_DAG_CPUS.min(cfg.max_cpus));
    if cpus == 0 || cpus > cfg.max_cpus {
        return Err(super::super::fault::CairnDagError::InvalidInput {
            code: "slurm_cpus_invalid",
            message: format!("cpus must lie within 1..={}", cfg.max_cpus),
        });
    }
    let memory_mb = req.memory_mb.unwrap_or_else(|| {
        super::super::consts::DEFAULT_CAIRN_DAG_MEMORY_MB.min(cfg.max_memory_mb)
    });
    if memory_mb < crate::config::MIN_SLURM_MEMORY_MB || memory_mb > cfg.max_memory_mb {
        return Err(super::super::fault::CairnDagError::InvalidInput {
            code: "slurm_memory_invalid",
            message: format!(
                "memory_mb must lie within {}..={}",
                crate::config::MIN_SLURM_MEMORY_MB,
                cfg.max_memory_mb
            ),
        });
    }
    let time_limit_minutes = req.time_limit_minutes.unwrap_or_else(|| {
        super::super::consts::DEFAULT_CAIRN_DAG_TIME_LIMIT_MINUTES.min(cfg.max_time_limit_minutes)
    });
    if time_limit_minutes == 0 || time_limit_minutes > cfg.max_time_limit_minutes {
        return Err(super::super::fault::CairnDagError::InvalidInput {
            code: "slurm_time_limit_invalid",
            message: format!(
                "time_limit_minutes must lie within 1..={}",
                cfg.max_time_limit_minutes
            ),
        });
    }
    Ok(DagResources {
        partition,
        cpus,
        memory_mb,
        time_limit_minutes,
    })
}

fn resolve_dry_run_resources(
    req: &kiln_fleet_core::wire_types::SlurmCairnDagLaunchRequest,
) -> Result<DagResources, super::super::fault::CairnDagError> {
    let partition = req
        .partition
        .clone()
        .unwrap_or_else(|| super::super::consts::DEFAULT_DRY_RUN_PARTITION.to_owned());
    let is_partition_valid = !partition.is_empty()
        && partition.len() <= crate::config::MAX_SLURM_PARTITION_BYTES
        && partition
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    if !is_partition_valid {
        return Err(super::super::fault::CairnDagError::InvalidInput {
            code: "slurm_partition_denied",
            message: format!("partition {partition:?} is invalid"),
        });
    }
    let cpus = req
        .cpus
        .unwrap_or(super::super::consts::DEFAULT_CAIRN_DAG_CPUS);
    if cpus == 0 || cpus > crate::config::MAX_SLURM_CPUS_LIMIT {
        return Err(super::super::fault::CairnDagError::InvalidInput {
            code: "slurm_cpus_invalid",
            message: format!(
                "cpus must lie within 1..={}",
                crate::config::MAX_SLURM_CPUS_LIMIT
            ),
        });
    }
    let memory_mb = req
        .memory_mb
        .unwrap_or(super::super::consts::DEFAULT_CAIRN_DAG_MEMORY_MB);
    if !(crate::config::MIN_SLURM_MEMORY_MB..=crate::config::MAX_SLURM_MEMORY_MB_LIMIT)
        .contains(&memory_mb)
    {
        return Err(super::super::fault::CairnDagError::InvalidInput {
            code: "slurm_memory_invalid",
            message: format!(
                "memory_mb must lie within {}..={}",
                crate::config::MIN_SLURM_MEMORY_MB,
                crate::config::MAX_SLURM_MEMORY_MB_LIMIT
            ),
        });
    }
    let time_limit_minutes = req
        .time_limit_minutes
        .unwrap_or(super::super::consts::DEFAULT_CAIRN_DAG_TIME_LIMIT_MINUTES);
    if time_limit_minutes == 0 || time_limit_minutes > crate::config::MAX_SLURM_TIME_LIMIT_MINUTES {
        return Err(super::super::fault::CairnDagError::InvalidInput {
            code: "slurm_time_limit_invalid",
            message: format!(
                "time_limit_minutes must lie within 1..={}",
                crate::config::MAX_SLURM_TIME_LIMIT_MINUTES
            ),
        });
    }
    Ok(DagResources {
        partition,
        cpus,
        memory_mb,
        time_limit_minutes,
    })
}
