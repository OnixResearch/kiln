use alloc::string::ToString;

/// Snapshot of Slurm cluster readiness and hard resource caps.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SlurmReadiness {
    pub configured: bool,
    pub enabled: bool,
    pub active_jobs: usize,
    pub max_in_flight: usize,
    pub default_partition: alloc::string::String,
    pub allowed_partitions: alloc::vec::Vec<alloc::string::String>,
    pub max_cpus: u32,
    pub max_gpus: u32,
    pub max_memory_mb: u64,
    pub max_time_limit_minutes: u32,
}

impl SlurmReadiness {
    /// Returns `true` when `partition` is explicitly permitted by `allowed_partitions`.
    #[must_use]
    pub fn partition_allowed(&self, partition: &str) -> bool {
        if self.allowed_partitions.is_empty() {
            return crate::surface::attest::primer::epsilon::valid_partition_syntax(partition);
        }
        self.allowed_partitions.iter().any(|p| p == partition)
    }

    /// Resolve an optional partition choice against `default_partition` and `allowed_partitions`.
    pub fn resolve_partition(
        &self,
        requested: Option<&str>,
    ) -> Result<alloc::string::String, crate::surface::attest::ActionBlock> {
        let candidate = requested
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.default_partition.trim());
        if !crate::surface::attest::primer::epsilon::valid_partition_syntax(candidate)
            || !self.partition_allowed(candidate)
        {
            return Err(crate::surface::attest::ActionBlock::SlurmPartitionNotAllowed);
        }
        Ok(candidate.to_string())
    }

    pub(in crate::surface::attest) fn require_live_capacity(
        &self,
    ) -> Result<(), crate::surface::attest::ActionBlock> {
        if !self.configured {
            return Err(crate::surface::attest::ActionBlock::SlurmNotConfigured);
        }
        if !self.enabled {
            return Err(crate::surface::attest::ActionBlock::SlurmDisabled);
        }
        if self.max_in_flight > 0 && self.active_jobs >= self.max_in_flight {
            return Err(crate::surface::attest::ActionBlock::SlurmCapacityFull {
                active_jobs: self.active_jobs,
                max_in_flight: self.max_in_flight,
            });
        }
        Ok(())
    }
}

/// Input parameters for proving a direct Slurm batch job submission.
#[derive(Clone, Copy, Debug)]
pub struct SlurmSubmitInput<'a> {
    pub partition: Option<&'a str>,
    pub cpus: u32,
    pub gpus: u32,
    pub memory_mb: u64,
    pub time_limit_minutes: u32,
    pub command: &'a [alloc::string::String],
    pub job_label: Option<&'a str>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SlurmSubmitPayload {
    pub partition: alloc::string::String,
    pub cpus: u32,
    pub gpus: u32,
    pub memory_mb: u64,
    pub time_limit_minutes: u32,
    pub command: alloc::vec::Vec<alloc::string::String>,
    pub job_label: Option<alloc::string::String>,
}
pub type VerifiedSlurmSubmit = crate::surface::attest::VerifiedAction<SlurmSubmitPayload>;

fn validate_slurm_submit_resources(
    readiness: &SlurmReadiness,
    input: &SlurmSubmitInput<'_>,
) -> Result<(), crate::surface::attest::ActionBlock> {
    let max_cpus = if readiness.max_cpus > 0 {
        readiness.max_cpus
    } else {
        crate::surface::attest::MAX_SLURM_CPUS_LIMIT
    };
    if input.cpus == 0 || input.cpus > max_cpus {
        return Err(crate::surface::attest::ActionBlock::InvalidInput {
            field: "cpus",
            detail: alloc::format!("must lie within 1..={max_cpus}"),
        });
    }
    if readiness.max_gpus > 0 && input.gpus > readiness.max_gpus {
        return Err(crate::surface::attest::ActionBlock::InvalidInput {
            field: "gpus",
            detail: alloc::format!("must lie within 0..={}", readiness.max_gpus),
        });
    }
    let max_mem = if readiness.max_memory_mb > 0 {
        readiness.max_memory_mb
    } else {
        crate::surface::attest::MAX_SLURM_MEMORY_MB_LIMIT
    };
    if input.memory_mb < crate::surface::attest::MIN_SLURM_MEMORY_MB || input.memory_mb > max_mem {
        return Err(crate::surface::attest::ActionBlock::InvalidInput {
            field: "memory_mb",
            detail: alloc::format!(
                "must lie within {}..={max_mem}",
                crate::surface::attest::MIN_SLURM_MEMORY_MB
            ),
        });
    }
    let max_time = if readiness.max_time_limit_minutes > 0 {
        readiness.max_time_limit_minutes
    } else {
        crate::surface::attest::MAX_SLURM_TIME_LIMIT_MINUTES
    };
    if input.time_limit_minutes == 0 || input.time_limit_minutes > max_time {
        return Err(crate::surface::attest::ActionBlock::InvalidInput {
            field: "time_limit_minutes",
            detail: alloc::format!("must lie within 1..={max_time}"),
        });
    }
    Ok(())
}

fn validate_slurm_submit_command(
    command: &[alloc::string::String],
) -> Result<(), crate::surface::attest::ActionBlock> {
    if command.is_empty() || command.len() > crate::surface::attest::MAX_SLURM_COMMAND_ARGS {
        return Err(crate::surface::attest::ActionBlock::InvalidInput {
            field: "command",
            detail: alloc::format!(
                "must have 1..={} arguments",
                crate::surface::attest::MAX_SLURM_COMMAND_ARGS
            ),
        });
    }
    for arg in command {
        if arg.is_empty()
            || arg.len() > crate::surface::attest::MAX_SLURM_ARG_BYTES
            || arg.chars().any(char::is_control)
        {
            return Err(crate::surface::attest::ActionBlock::InvalidInput {
                field: "command",
                detail: "arguments must be non-empty, bounded, and free of control characters"
                    .to_string(),
            });
        }
    }
    Ok(())
}

fn validate_slurm_submit_label(
    raw: Option<&str>,
) -> Result<Option<alloc::string::String>, crate::surface::attest::ActionBlock> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(label) => {
            let is_valid = label.len() <= crate::surface::attest::MAX_SLURM_JOB_LABEL_BYTES
                && label
                    .bytes()
                    .next()
                    .is_some_and(|b| b.is_ascii_alphanumeric())
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
            if !is_valid {
                return Err(crate::surface::attest::ActionBlock::InvalidInput {
                    field: "job_label",
                    detail: "must be ASCII alphanumeric/[._-] starting with alphanumeric"
                        .to_string(),
                });
            }
            Ok(Some(label.to_string()))
        }
        None => Ok(None),
    }
}

/// Prove that a direct Slurm batch submission is authorized, within capacity,
/// and satisfies partition/resource/command bounds.
pub fn prove_slurm_submit(
    auth: &crate::surface::attest::CallerAuthContext<'_>,
    slurm: Option<&SlurmReadiness>,
    input: &SlurmSubmitInput<'_>,
) -> Result<VerifiedSlurmSubmit, crate::surface::attest::ActionBlock> {
    auth.authorize_action(crate::tokens::ApiTokenAction::TriggerBuild, None)?;
    let readiness = slurm.ok_or(crate::surface::attest::ActionBlock::SlurmNotConfigured)?;
    readiness.require_live_capacity()?;
    let partition = readiness.resolve_partition(input.partition)?;
    validate_slurm_submit_resources(readiness, input)?;
    validate_slurm_submit_command(input.command)?;
    let job_label = validate_slurm_submit_label(input.job_label)?;
    Ok(crate::surface::attest::VerifiedAction::new(
        SlurmSubmitPayload {
            partition,
            cpus: input.cpus,
            gpus: input.gpus,
            memory_mb: input.memory_mb,
            time_limit_minutes: input.time_limit_minutes,
            command: input.command.to_vec(),
            job_label,
        },
    ))
}
