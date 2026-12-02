//! Dynamic compute autoscaling shell and versioned provisioner port for `kiln-fleet`.
//!
//! Pure scaling decisions are computed exclusively by `kiln_fleet_core::autoscaler::plan_compute_scale`.
//! This shell owns the [`ComputeProvisioner`] adapter port, fail-closed default,
//! and atomic [`LocalMicroVmProvisioner`] worker lease persistence via
//! `durable_file_publication`.

mod batch;
#[cfg(feature = "hcloud-provisioner")]
mod remote;
mod router;
mod sandbox;
mod types;

#[cfg(test)]
mod tests;

pub use self::batch::{
    DEFAULT_SLURM_WORKER_CPUS, DEFAULT_SLURM_WORKER_MEMORY_MB, DEFAULT_SLURM_WORKER_TIME_MINUTES,
    SlurmComputeProvisioner,
};
#[cfg(feature = "hcloud-provisioner")]
pub use self::remote::{HetznerCloudConfig, HetznerCloudProvisioner};
pub use self::router::{apply_compute_scale, provisioner_for_provider};
pub use self::sandbox::LocalMicroVmProvisioner;
pub use self::types::{
    AutoscaleApplyReport, ComputeProvisioner, FailClosedProvisioner, MAX_WORKER_LEASE_BYTES,
    ProvisionedWorkerLease, ProvisionedWorkers, WORKER_LEASE_SCHEMA, WorkerLease,
};
