//! Thin imperative shell executing pure rolling-drift and finalizer
//! reconciliation plans emitted by `kiln_fleet_core::reconciler`.
//!
//! All rollout ordering, Fleet Disruption Budget quorum checks, degraded-host
//! halts, and exponential finalizer backoff schedules remain in the pure
//! `kiln_fleet_core::reconciler` core. This shell performs bounded side effects
//! against [`kiln_implementer::Implementer`] and a pluggable [`DeployDriver`],
//! fails closed on any CAS or FDB conflict, persists finalizer failure counters
//! in the durable store, and defaults to [`DryRunDeployDriver`] so no external
//! deploy process is ever launched unless explicitly configured.

mod apply;
mod model;
mod port;
mod prune;
mod spawn;
mod wave;

#[cfg(test)]
mod tests;

pub use apply::ReconcileExecutor;
pub use model::{
    ActionExecutionOutcome, DriftActionResult, FinalizerActionResult, ReconcileExecutionReport,
    ReconcilePlanBatch,
};
pub use port::{
    DEFAULT_DEPLOY_MAX_OUTPUT_BYTES, DEFAULT_DEPLOY_TIMEOUT_MS, DeployDriver, DryRunAction,
    DryRunDeployDriver, MAX_CONSECUTIVE_FAILURES, MAX_RECORDED_DRY_RUN_ACTIONS,
    RECONCILER_HOLDER_TOOL, RECONCILER_SESSION_PREFIX,
};
pub use spawn::SubprocessDeployDriver;
