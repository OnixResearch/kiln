//! Opt-in metrics receipt for one implementation attempt.
//!
//! Metrics are computed or recorded only when an operator asks. They never gate
//! admission, verification or publication. Missing cost data stays explicitly
//! absent instead of becoming zero.

mod receipt;
#[cfg(test)]
mod suite;
mod types;

pub use receipt::AttemptMetrics;
pub use types::{
    AbsenceReason, AttemptUsage, AuxiliaryCallObservation, MAX_METRIC_TRACES,
    MAX_WORKER_METADATA_BYTES, METRICS_SCHEMA, ModelTurnObservation, TokenObservation,
    VerificationOutcome, WorkerObservation, WorkerTerminalState,
};
