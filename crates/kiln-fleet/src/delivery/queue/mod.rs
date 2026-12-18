//! Persistent SQLite-backed shell around [`kiln_review_core::merge_train::MergeTrainState`]
//! and [`kiln_ci_core::speculative_train::SpeculativeTrainState`] with an active
//! speculative bisecting merge-train driver and bounded hook delivery.

mod codec;
mod driver;
#[cfg(test)]
mod drivertests;
mod events;
mod failure_trace;
#[cfg(test)]
mod hooktests;
mod ledger;
mod prover;
#[cfg(test)]
mod storetests;

pub use self::codec::*;
pub use self::driver::*;
pub use self::events::*;
pub use self::failure_trace::*;
pub use self::ledger::*;
pub use self::prover::*;
