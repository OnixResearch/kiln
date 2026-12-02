//! Persistent SQLite-backed shell around [`kiln_review_core::merge_train::MergeTrainState`]
//! and bounded background command hook delivery.

mod codec;
mod events;
#[cfg(test)]
mod hooktests;
mod ledger;
#[cfg(test)]
mod storetests;

pub use self::codec::*;
pub use self::events::*;
pub use self::ledger::*;
