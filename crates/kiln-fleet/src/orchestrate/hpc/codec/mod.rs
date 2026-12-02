//! Pure Slurm parsers, validators, command builders, and bounded log tail I/O.

pub(super) mod files;
pub(super) mod rules;
pub(super) mod spec;
pub(super) mod tabular;
pub(super) mod units;

pub use rules::validate_submit_request;
pub use spec::{SbatchArgsInput, build_sbatch_args};
pub use tabular::{
    deterministic_observed_correlation_id, parse_sinfo_partitions, parse_squeue_jobs,
    slurm_state_to_phase,
};
pub use units::{
    parse_gres_gpu_count, parse_slurm_duration_secs, parse_slurm_memory_mb,
    parse_slurm_time_minutes,
};
