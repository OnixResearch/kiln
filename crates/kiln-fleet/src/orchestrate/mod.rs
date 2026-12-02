//! Orchestration domain: dispatch runner, operational guards, capacity
//! scheduler and autoscaler, drift/finalizer convergence executor, Slurm HPC
//! bridge, and running-guest migration.

pub(crate) mod capacity;
pub(crate) mod converge;
pub(crate) mod guards;
pub(crate) mod hpc;
pub(crate) mod migration;
pub(crate) mod runner;
