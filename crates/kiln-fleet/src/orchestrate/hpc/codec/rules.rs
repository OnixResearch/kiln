//! Pure validation for Slurm job submissions, lookup identifiers, and stderr lines.

const MAX_SLURM_LOOKUP_ID_BYTES: usize = 128;

/// Pure validation of a [`kiln_fleet_core::wire_types::SlurmSubmitRequest`]
/// against cluster resource limits, dependency bounds
/// (`<= MAX_SLURM_DEPENDS_ON_JOBS` ASCII-digit job IDs), working-directory
/// hygiene, and optional repository/change identifiers.
///
/// # Errors
/// Returns [`super::super::fault::SlurmError::InvalidInput`] on the first violated bound.
pub fn validate_submit_request(
    cfg: &crate::config::SlurmFleetConfig,
    req: &kiln_fleet_core::wire_types::SlurmSubmitRequest,
) -> Result<(), super::super::fault::SlurmError> {
    verify_resources(cfg, req)?;
    verify_command_and_label(req)?;
    verify_dependencies(req)?;
    verify_paths_and_refs(req)
}

fn verify_resources(
    cfg: &crate::config::SlurmFleetConfig,
    req: &kiln_fleet_core::wire_types::SlurmSubmitRequest,
) -> Result<(), super::super::fault::SlurmError> {
    if !cfg
        .allowed_partitions
        .iter()
        .any(|allowed| allowed == &req.partition)
    {
        return Err(super::super::fault::SlurmError::InvalidInput {
            code: "slurm_partition_denied",
            message: format!("partition {:?} is not in allowed_partitions", req.partition),
        });
    }
    if req.cpus == 0 || req.cpus > cfg.max_cpus {
        return Err(super::super::fault::SlurmError::InvalidInput {
            code: "slurm_cpus_invalid",
            message: format!("cpus must lie within 1..={}", cfg.max_cpus),
        });
    }
    if req.memory_mb < crate::config::MIN_SLURM_MEMORY_MB || req.memory_mb > cfg.max_memory_mb {
        return Err(super::super::fault::SlurmError::InvalidInput {
            code: "slurm_memory_invalid",
            message: format!(
                "memory_mb must lie within {}..={}",
                crate::config::MIN_SLURM_MEMORY_MB,
                cfg.max_memory_mb
            ),
        });
    }
    if req.gpus > cfg.max_gpus {
        return Err(super::super::fault::SlurmError::InvalidInput {
            code: "slurm_gpus_invalid",
            message: format!("gpus must lie within 0..={}", cfg.max_gpus),
        });
    }
    if req.time_limit_minutes == 0 || req.time_limit_minutes > cfg.max_time_limit_minutes {
        return Err(super::super::fault::SlurmError::InvalidInput {
            code: "slurm_time_limit_invalid",
            message: format!(
                "time_limit_minutes must lie within 1..={}",
                cfg.max_time_limit_minutes
            ),
        });
    }
    Ok(())
}

fn verify_command_and_label(
    req: &kiln_fleet_core::wire_types::SlurmSubmitRequest,
) -> Result<(), super::super::fault::SlurmError> {
    if req.command.is_empty() || req.command.len() > super::super::fault::MAX_SLURM_COMMAND_ARGS {
        return Err(super::super::fault::SlurmError::InvalidInput {
            code: "slurm_command_invalid",
            message: format!(
                "command must have 1..={} arguments",
                super::super::fault::MAX_SLURM_COMMAND_ARGS
            ),
        });
    }
    for arg in &req.command {
        if arg.is_empty()
            || arg.len() > super::super::fault::MAX_SLURM_ARG_BYTES
            || arg.chars().any(char::is_control)
        {
            return Err(super::super::fault::SlurmError::InvalidInput {
                code: "slurm_command_invalid",
                message:
                    "command arguments must be non-empty, bounded, and free of control characters"
                        .to_owned(),
            });
        }
    }
    if let Some(label) = &req.job_label {
        let is_valid = !label.is_empty()
            && label.len() <= super::super::fault::MAX_SLURM_JOB_LABEL_BYTES
            && label
                .bytes()
                .next()
                .is_some_and(|b| b.is_ascii_alphanumeric())
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
        if !is_valid {
            return Err(super::super::fault::SlurmError::InvalidInput {
                code: "slurm_job_label_invalid",
                message: "job_label must match [A-Za-z0-9][A-Za-z0-9._-]{0,63}".to_owned(),
            });
        }
    }
    Ok(())
}

fn verify_dependencies(
    req: &kiln_fleet_core::wire_types::SlurmSubmitRequest,
) -> Result<(), super::super::fault::SlurmError> {
    if req.depends_on_job_ids.len() > super::super::fault::MAX_SLURM_DEPENDS_ON_JOBS {
        return Err(super::super::fault::SlurmError::InvalidInput {
            code: "slurm_dependency_invalid",
            message: format!(
                "depends_on_job_ids must contain at most {} job IDs",
                super::super::fault::MAX_SLURM_DEPENDS_ON_JOBS
            ),
        });
    }
    for dep_id in &req.depends_on_job_ids {
        if dep_id.is_empty()
            || dep_id.len() > super::super::fault::MAX_SLURM_JOB_ID_BYTES
            || !dep_id.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(super::super::fault::SlurmError::InvalidInput {
                code: "slurm_dependency_invalid",
                message: format!(
                    "depends_on_job_ids entry {dep_id:?} must be 1..={} ASCII digits",
                    super::super::fault::MAX_SLURM_JOB_ID_BYTES
                ),
            });
        }
    }
    Ok(())
}

fn verify_paths_and_refs(
    req: &kiln_fleet_core::wire_types::SlurmSubmitRequest,
) -> Result<(), super::super::fault::SlurmError> {
    if let Some(dir) = &req.working_dir {
        let path = std::path::Path::new(dir);
        let has_parent_dir = path
            .components()
            .any(|component| matches!(component, std::path::Component::ParentDir));
        if dir.is_empty()
            || dir.len() > crate::config::MAX_PATH_BYTES
            || !path.is_absolute()
            || has_parent_dir
            || dir.chars().any(char::is_control)
        {
            return Err(super::super::fault::SlurmError::InvalidInput {
                code: "slurm_working_dir_invalid",
                message: "working_dir must be a clean absolute path without `..` or control chars"
                    .to_owned(),
            });
        }
    }
    if let Some(repo) = &req.repository
        && let Err(msg) = crate::projects::validate_repo_name(repo)
    {
        return Err(super::super::fault::SlurmError::InvalidInput {
            code: "slurm_repository_invalid",
            message: msg,
        });
    }
    if let Some(change_id) = &req.change_id
        && let Err(msg) = crate::cairn_lifecycle::validate_change_id(change_id)
    {
        return Err(super::super::fault::SlurmError::InvalidInput {
            code: "slurm_change_id_invalid",
            message: msg,
        });
    }
    Ok(())
}

pub(in super::super) fn validate_slurm_job_lookup_id(
    raw: &str,
) -> Result<&str, super::super::fault::SlurmError> {
    if raw.chars().any(char::is_control) {
        return Err(super::super::fault::SlurmError::InvalidInput {
            code: "slurm_job_id_invalid",
            message: "slurm job identifier must not contain control characters".to_owned(),
        });
    }
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_SLURM_LOOKUP_ID_BYTES
        || trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
    {
        return Err(super::super::fault::SlurmError::InvalidInput {
            code: "slurm_job_id_invalid",
            message: "slurm job identifier must be non-empty bounded text without path separators or control characters".to_owned(),
        });
    }
    Ok(trimmed)
}

pub(in super::super) fn is_blake3_hex_id(raw: &str) -> bool {
    raw.len() == 64 && raw.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(in super::super) fn extract_numeric_job_id(raw: &str) -> Option<&str> {
    let candidate = raw.strip_prefix("slurm:").unwrap_or(raw).trim();
    if !candidate.is_empty()
        && candidate.len() <= super::super::fault::MAX_SLURM_JOB_ID_BYTES
        && candidate.bytes().all(|b| b.is_ascii_digit())
    {
        Some(candidate)
    } else {
        None
    }
}

pub(in super::super) fn first_line_sanitized(raw: &str) -> String {
    raw.lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("")
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .take(240)
        .collect::<String>()
        .trim()
        .to_owned()
}
