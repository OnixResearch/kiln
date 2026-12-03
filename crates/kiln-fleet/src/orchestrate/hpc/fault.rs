//! Bounded Slurm constants and typed bridge errors.

/// Default TTL (5 seconds) for cached `sinfo` + `squeue` cluster snapshots.
pub const DEFAULT_SLURM_CACHE_TTL_MS: u64 = 5_000;
/// Timeout for each bounded Slurm CLI invocation (`sinfo`, `squeue`, `sbatch`, `scancel`).
pub const SLURM_COMMAND_TIMEOUT_MS: u64 = 10_000;
/// Maximum stdout/stderr bytes accepted from one Slurm CLI command.
pub const SLURM_MAX_OUTPUT_BYTES: usize = 512 * 1_024;
/// Maximum tail bytes returned for `stdout_tail` / `stderr_tail` on job detail inspection.
pub const SLURM_LOG_TAIL_MAX_BYTES: usize = 16 * 1_024;
/// Upper bound on in-memory tracked job metadata records.
pub const MAX_TRACKED_SLURM_JOBS: usize = 1_024;
/// Maximum number of command arguments in one `SlurmSubmitRequest`.
pub const MAX_SLURM_COMMAND_ARGS: usize = 64;
/// Maximum UTF-8 byte length of one command argument in `SlurmSubmitRequest`.
pub const MAX_SLURM_ARG_BYTES: usize = 4_096;
/// Maximum UTF-8 byte length of an optional `job_label`.
pub const MAX_SLURM_JOB_LABEL_BYTES: usize = 64;
/// Maximum UTF-8 byte length of an optional cancel reason.
pub const MAX_SLURM_CANCEL_REASON_BYTES: usize = 256;
/// Maximum length of a numeric Slurm job identifier.
pub const MAX_SLURM_JOB_ID_BYTES: usize = 32;
/// Maximum number of `afterok` parent job dependencies allowed in one submission.
pub const MAX_SLURM_DEPENDS_ON_JOBS: usize = 16;
/// `sinfo` format string parsed by [`super::codec::parse_sinfo_partitions`].
pub const SINFO_FORMAT: &str = "%P|%a|%F|%C|%l|%G";
/// `squeue` format string parsed by [`super::codec::parse_squeue_jobs`].
pub const SQUEUE_FORMAT: &str = "%i|%j|%P|%T|%C|%m|%b|%M|%l|%N|%r";

const _: () = {
    assert!(DEFAULT_SLURM_CACHE_TTL_MS > 0);
    assert!(SLURM_COMMAND_TIMEOUT_MS > 0);
    assert!(SLURM_MAX_OUTPUT_BYTES >= 4_096);
    assert!(SLURM_LOG_TAIL_MAX_BYTES == 16_384);
    assert!(MAX_TRACKED_SLURM_JOBS > 0);
    assert!(MAX_SLURM_COMMAND_ARGS > 0);
    assert!(MAX_SLURM_DEPENDS_ON_JOBS == 16);
};

/// Typed Slurm bridge error mapped cleanly to HTTP statuses in `api.rs`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SlurmError {
    NotConfigured { message: String },
    InvalidInput { code: &'static str, message: String },
    Conflict { code: &'static str, message: String },
    NotFound { message: String },
    Unavailable { code: &'static str, message: String },
}

impl SlurmError {
    /// Canonical stable error code string.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::NotConfigured { .. } => "slurm_not_configured",
            Self::InvalidInput { code, .. }
            | Self::Conflict { code, .. }
            | Self::Unavailable { code, .. } => code,
            Self::NotFound { .. } => "slurm_job_not_found",
        }
    }

    /// HTTP status code corresponding to this error variant.
    #[must_use]
    pub const fn status(&self) -> u16 {
        match self {
            Self::NotConfigured { .. } => 501,
            Self::InvalidInput { .. } => 400,
            Self::Conflict { .. } => 409,
            Self::NotFound { .. } => 404,
            Self::Unavailable { .. } => 502,
        }
    }

    /// Human-readable error diagnostic.
    #[must_use]
    pub fn message(&self) -> &str {
        match self {
            Self::NotConfigured { message }
            | Self::InvalidInput { message, .. }
            | Self::Conflict { message, .. }
            | Self::NotFound { message }
            | Self::Unavailable { message, .. } => message,
        }
    }
}
