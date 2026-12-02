//! Thin imperative bridge loop built on top of the provider-neutral
//! [`kiln_provider_api::messaging::MessagingPort`] trait and
//! [`crate::client::KilnFleetTransport`].
//!
//! All decision logic (allowlist RBAC, command parsing, intake BLAKE3 identity,
//! secret scrubbing, stream/topic routing, deduplication, and retry rules)
//! lives in the pure core modules.

mod admit;
mod driver;
mod handlers;
mod state;

pub use driver::run_dual_loops;
pub use state::{WatchStepSummary, ZulipBridge, ZulipStepSummary};
