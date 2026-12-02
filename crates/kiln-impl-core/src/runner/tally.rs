//! Read-only attempt outcome and effort accounting over a claim-time window.
//!
//! Ratios retain integer numerators and denominators. No telemetry is inferred
//! from event counts, prose, worker success, or missing observations. These
//! observations neither grant authority nor rank worker configurations.

mod model;
mod observe;
#[cfg(test)]
mod tests;

pub use model::{
    ATTEMPT_REPORT_SCHEMA, AttemptEffortCoverage, AttemptEffortSummary, AttemptFailureSplit,
    AttemptRatio, AttemptReport, AttemptReportGroup, AttemptReportGroupKey, AttemptReportSummary,
    AttemptVerificationCounts, AttemptWorkerTerminalCounts,
};
