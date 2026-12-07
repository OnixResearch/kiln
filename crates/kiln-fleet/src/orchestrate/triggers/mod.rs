//! CI trigger shell: persistent-cursor change pollers, webhook convergence,
//! `Force` parameter admission and `Dependent` parent-result triggers
//! (`r[kiln.ci.sched.taxonomy]`).
//!
//! Every decision is the pure `kiln_ci_core::ci_scheduler` core's
//! (`LogicalStartLedger`, `ForceParamSchema`, `admit_dependent_trigger`,
//! `DedupKey`). This shell only
//! - persists the ledger journal, poller cursors and tick marks atomically
//!   before acknowledging a delivery,
//! - observes remote refs for pollers, and
//! - serialises all mutations through one actor thread so no `Mutex` guards
//!   the ledger.

mod actor;
mod config;
mod coordinator;
mod observer;
mod state;

#[cfg(test)]
mod tests;

pub use actor::{TriggerActor, TriggerHandle, spawn_actor};
pub use config::{PollTarget, TriggerRuntimeConfig, WorkTarget};
pub use coordinator::{
    BlockReason, ForceAdmission, ForceRequest, ParentOutcome, RefChange, StartDecision, StartSink,
    StartWork, TickAdmission, TickReport, TriggerCoordinator, TriggerError,
};
pub use observer::{GitRefObserver, RefObserver, run_poller};
pub use state::{ParentStatus, StateFile, TriggerState};

/// File name of the optional scheduler/poller declaration next to the fleet database.
pub const CONFIG_FILE_NAME: &str = "ci-triggers.json";
/// File name of the durable trigger state next to the fleet database.
pub const STATE_FILE_NAME: &str = "ci-trigger-state.json";
