//! Bounded, config-gated autonomous speculative-build & watchdog-probe
//! reconciliation loop inside [`super::Dispatcher`].
//!
//! Reuses Wave 30's live Kiln fleet hydration (`POST /v1/fleet/speculative-plan`
//! and `POST /v1/fleet/canary-plan` with `use_live_fleet: true`) in-process via
//! [`crate::api::Service::route_with_principal`] so:
//! - New target revisions trigger exactly one deterministic multi-arch
//!   speculative build plan (`x86_64-linux`, `aarch64-linux`) while duplicate
//!   ticks on the same revision are clean no-ops.
//! - Paused, offline, draining, tainted, or Kiln-claim-fenced hosts are excluded
//!   from speculative builder assignment and halt canary promotion fail-closed.
//! - Reported `onix-watchdog` probes are evaluated fail-closed through
//!   [`kiln_fleet_core::canary_rollout::evaluate_watchdog_health_gate`] to emit
//!   deterministic `AdvanceNextWave` / `HoldAndRetry` / `AutoRollback` actions.

mod reconcile;
mod state;
mod tickets;
mod watchdog;

#[cfg(test)]
mod tests;

/// Execution mode for [`SpeculativeWorkAdmissionBridge`], re-exported from
/// `#![no_std]` [`kiln_fleet_core::live_policy::SpeculativeAdmissionMode`].
///
/// Defaults fail-closed to [`SpeculativeAdmissionMode::DryRunPlanOnly`] so
/// autonomous speculative build planning produces deterministic ticket plans
/// with zero Fleet work-queue mutations unless explicitly opted in.
pub use crate::gateway::core::{
    ROLLOUT_TRANSITION_RING_CAPACITY, RolloutLoopSnapshot, RolloutTransitionEvent,
    RolloutTransitionKind,
};
pub use kiln_fleet_core::live_policy::SpeculativeAdmissionMode;

#[cfg(test)]
pub(self) use self::reconcile::coordinator_principal;
pub(super) use self::reconcile::run_autonomous_rollout_step;
pub use self::state::{
    ActiveCanaryRollout, AutonomousRolloutState, ExecutedWatchdogAction,
    MAX_RETAINED_ROLLOUT_EVALUATIONS, RolloutTickInput, RolloutTickReport,
};
pub use self::tickets::{
    MAX_ADMITTED_SPECULATIVE_TICKETS, SpeculativeWorkAdmissionBridge, SpeculativeWorkTicket,
};
