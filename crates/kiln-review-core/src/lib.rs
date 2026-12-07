#![no_std]
#![cfg_attr(
    not(test),
    deny(
        clippy::wildcard_enum_match_arm,
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation
    )
)]

extern crate alloc;

pub mod change_review;
pub mod cob;
pub mod hosting;
pub mod merge_train;
pub mod projection;
pub mod review;
pub mod semantic_merge;

#[cfg(test)]
pub(crate) use kiln_ci_core::untrusted;
pub(crate) use kiln_ci_core::{gating, monorepo, paths, source, workflow};

#[doc(hidden)]
pub use kiln_types as types;
