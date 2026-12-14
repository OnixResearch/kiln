#![no_std]
#![cfg_attr(
    not(test),
    deny(
        clippy::wildcard_enum_match_arm,
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation
    )
)]
//! Versioned implementation-work admission.
//!
//! This is the Kiln-side boundary between logged intent and a future coded
//! attempt. It admits and ranks work; it never claims, executes, verifies,
//! publishes or completes it. Source adapters provide exact source versions and
//! explicit acceptance obligations; free-form issue text is never interpreted
//! as execution permission.
//!
//! Identities are BLAKE3 over a canonical field encoding, and selection is a
//! pure deterministic function of the admitted ledger, so replay produces the
//! same work versions and ordering.

extern crate alloc;

mod defaults;
mod guard;
mod hopper;
mod runner;
mod ship;
#[cfg(test)]
pub(crate) mod test_support;
mod waves;

#[doc(hidden)]
pub fn refusal(code: &str, field: &str, message: &str) -> crate::types::Diagnostic {
    crate::types::Diagnostic::new(code, field, message)
}

/// Append one big-endian `u32` length-prefixed UTF-8 field to a canonical digest buffer.
#[doc(hidden)]
pub fn push_length_prefixed_str(
    bytes: &mut impl core::iter::Extend<u8>,
    value: &str,
    code: &str,
    field: &str,
    message: &str,
) -> crate::types::CoreResult<()> {
    let length = u32::try_from(value.len()).map_err(|_| refusal(code, field, message))?;
    bytes.extend(length.to_be_bytes());
    bytes.extend(value.as_bytes().iter().copied());
    Ok(())
}

pub(crate) fn push_str(
    bytes: &mut impl core::iter::Extend<u8>,
    value: &str,
) -> crate::types::CoreResult<()> {
    push_length_prefixed_str(
        bytes,
        value,
        "implementation_encoding",
        "work.identity",
        "work field exceeds the encoding bound",
    )
}

pub(crate) fn content_identity(bytes: &[u8]) -> crate::types::CoreResult<crate::types::ContentId> {
    crate::hopper::backlog::content_identity(bytes)
}

pub(crate) mod inventory {
    pub use kiln_ci_core::inventory::*;
}

pub(crate) mod operations {
    pub use kiln_ci_core::operations::*;
}

pub(crate) mod paths {
    pub use kiln_ci_core::paths::*;
}

pub(crate) mod source {
    pub use kiln_ci_core::source::*;
}

#[doc(hidden)]
pub mod types {
    pub use kiln_types::*;
}

pub mod attempt {
    pub use crate::runner::trials::*;
}

pub mod attempt_report {
    pub use crate::runner::summary::*;
}

pub mod authority {
    pub use crate::guard::authz::*;
}

pub mod campaign {
    pub use crate::waves::drive::*;
}

pub mod candidate {
    pub use crate::runner::bundle::*;
}

pub mod continuation {
    pub use crate::hopper::carry::*;
}

pub mod dispatch {
    pub use crate::runner::routing::*;
}

pub mod fanout {
    pub use crate::waves::batch::*;
}

pub mod grant {
    pub use crate::guard::leases::*;
}

pub mod metrics {
    pub use crate::hopper::stats::*;
}

pub mod native_git {
    pub use crate::ship::vcs::*;
}

pub mod plan_review {
    pub use crate::ship::outline::*;
}

pub mod proof_evidence {
    pub use crate::ship::attest::*;
}

pub mod publication {
    pub use crate::ship::release::*;
}

pub mod selected_work {
    pub use crate::hopper::pick::*;
}

pub mod stack {
    pub use crate::ship::series::*;
}

pub mod swarm {
    pub use crate::hopper::cluster::*;
}

pub mod verification {
    pub use crate::runner::verdict::*;
}

#[doc(hidden)]
pub mod fleet_claim_types {
    pub use crate::guard::records::*;
}

#[doc(hidden)]
pub mod fleet_move {
    pub use crate::guard::transfer::*;
}

#[doc(hidden)]
pub mod fleet_scope {
    pub use crate::guard::bounds::*;
}

#[doc(hidden)]
pub mod host_owner {
    pub use crate::guard::nodes::*;
}

pub use crate::attempt::*;
pub use crate::attempt_report::*;
pub use crate::candidate::*;
pub use crate::dispatch::*;
pub use crate::fanout::*;
pub use crate::hopper::backlog::MAX_TITLE_BYTES;
pub use crate::hopper::backlog::*;
pub use crate::metrics::*;
pub use crate::native_git::*;
pub use crate::plan_review::*;
pub use crate::proof_evidence::*;
pub use crate::publication::*;
pub use crate::stack::*;
pub use crate::verification::*;
