//! Pure deterministic watchdog and quota failover.
//!
//! Replaces prompt-driven `@monitor` loops with deterministic evaluation over
//! roster states, board cursors, observation timestamps (#105), and claim
//! leases. Zero LLM calls, zero I/O.

mod alpha;
mod beta;
mod gamma;

pub use alpha::{QuotaFailoverRequest, WatchdogAction};
pub use beta::{evaluate_watchdog, record_watchdog_pass};
pub use gamma::apply_quota_failover;
