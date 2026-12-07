//! Observe a projected attempt overlay and seal a captured candidate (#79).
//!
//! `kiln_review_core::projection::writeback::capture` decides which source
//! operations an overlay holds. This shell observes the overlay by hashing
//! each regular file as a Git blob without following links, and seals a
//! captured candidate into a commit over its base. Sealing re-reads every
//! captured file and refuses bytes that changed since capture, writes only
//! those blobs, applies the operations to the base tree, and checks that the
//! result differs from the base at exactly the operation paths and lists
//! exactly the pure reconstruction. The commit moves no reference; publishing
//! it is a separate, authorized effect.

mod commit;
mod inspect;
mod project;
mod support;

#[cfg(test)]
mod suite;

pub use self::commit::seal;
pub use self::inspect::observe;
pub use self::project::{RestrictedResult, retrieve_result, retrieve_result_with_verification};
