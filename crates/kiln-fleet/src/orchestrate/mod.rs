//! Orchestration domain: dispatch runner, operational guards, capacity
//! scheduler and autoscaler, drift/finalizer convergence executor, Slurm HPC
//! bridge, running-guest migration, the unified control-plane supervisor, and
//! the CI trigger shell.

pub(crate) mod capacity;
pub(crate) mod converge;
pub(crate) mod guards;
pub(crate) mod hpc;
pub(crate) mod migration;
pub(crate) mod plane;
pub(crate) mod runner;
pub(crate) mod triggers;
