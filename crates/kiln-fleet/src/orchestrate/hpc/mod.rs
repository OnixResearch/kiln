//! First-class Slurm HPC cluster bridge, pure parsers, and single-flight cache.
//!
//! Keeps `kiln-fleet` completely free of `kiln-adapter-slurm` dependencies while
//! exposing deterministic BLAKE3 `correlation_id` identities (preserving Slurm's
//! numeric job ID strictly as `external_ref = "slurm:<job_id>"`), bounded
//! subprocess execution via [`crate::exec::Child`], single-flight status caching,
//! and strict bounds enforcement before external effects.

mod codec;
mod control;
mod dispatch;
mod fault;
mod memo;
mod proc;
mod service;

#[cfg(test)]
mod tests;

pub use codec::{
    SbatchArgsInput, build_sbatch_args, deterministic_observed_correlation_id,
    parse_gres_gpu_count, parse_sinfo_partitions, parse_slurm_duration_secs, parse_slurm_memory_mb,
    parse_slurm_time_minutes, parse_squeue_jobs, slurm_state_to_phase, validate_submit_request,
};
pub use fault::{
    DEFAULT_SLURM_CACHE_TTL_MS, MAX_SLURM_ARG_BYTES, MAX_SLURM_CANCEL_REASON_BYTES,
    MAX_SLURM_COMMAND_ARGS, MAX_SLURM_DEPENDS_ON_JOBS, MAX_SLURM_JOB_ID_BYTES,
    MAX_SLURM_JOB_LABEL_BYTES, MAX_TRACKED_SLURM_JOBS, SINFO_FORMAT, SLURM_COMMAND_TIMEOUT_MS,
    SLURM_LOG_TAIL_MAX_BYTES, SLURM_MAX_OUTPUT_BYTES, SQUEUE_FORMAT, SlurmError,
};
pub use memo::SlurmCache;
pub use proc::{BoundedSlurmRunner, SlurmCommandOutput, SlurmCommandRunner, TrackedSlurmJob};
pub use service::SlurmClusterBridge;
