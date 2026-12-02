//! Bounded continuation of selected campaigns from owner observations.
//!
//! A continuation step rereads canonical campaign state and decides whether
//! to run the existing bounded driver now, wait, or stop. Wake hints only ask
//! for that reread: they never grant an effect, a resource or completion.
//! Everything here is pure; a shell persists the [`ContinuationRecord`] beside
//! the campaign and supplies the clock.

mod journal;
mod model;
#[cfg(test)]
mod suite;

pub use journal::ContinuationRecord;
pub use model::{
    BatchOutcome, CONTINUATION_SCHEMA, CampaignView, ContinuationPolicy, ContinuationStep,
    DEFAULT_MAX_BATCHES, DEFAULT_MAX_CONSECUTIVE_FAILURES, DEFAULT_RESCAN_INTERVAL_MS,
    DEFAULT_RETRY_BASE_MS, DEFAULT_RETRY_MAX_MS, DriveReason, MAX_BATCHES,
    MAX_CONSECUTIVE_FAILURES, MAX_INTERVAL_MS, MIN_INTERVAL_MS, StopReason, WaitReason, WakeHint,
    WakeKind,
};
