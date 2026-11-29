//! Kiln's VM-specific Cloud Hypervisor migration bridge over Aspen's admitted
//! direct-LAN stream profile.
//!
//! The bridge carries one Cloud Hypervisor v54 precopy migration byte stream
//! (one connection, no memfds, no postcopy) between a protected source Unix
//! socket and a protected destination Unix socket on two hosts. Kiln owns the
//! operation: `kiln_microvm::bridge::admit_bridge` binds the exact plan, and a
//! [`MigrationReservation`] supplies current operation authority, single
//! consumption and the admitted VMM process. Aspen owns the transport:
//! authenticated peer binding, the operation preface, bounded framed copying
//! with per-frame acknowledgement, cancellation and canonical evidence. No Iroh
//! connection type crosses this boundary.
//!
//! A stream receipt never commits placement, resumes a destination VM or
//! retires a source.
#![feature(register_tool)]
#![register_tool(tigerstyle)]
#![allow(
    tigerstyle::non_trait_imports,
    reason = "the bridge keeps concrete Kiln admission and Aspen transport owners visible"
)]
#![allow(
    tigerstyle::path_segment_repetition,
    reason = "Aspen's `fabric_transport` and Kiln's bridge names preserve their protocol ownership"
)]

mod outcome;
mod profile;
mod protected;
pub mod qualification;
mod service;

#[cfg(test)]
mod tests;

pub use outcome::{BridgeOutcome, StreamReceipt, Verdict};
pub use profile::{
    CLEANUP_TIMEOUT_MS, DirectMigrationProfile, FRAME_BYTES, IDLE_TIMEOUT_MS, MIGRATION_ALPN,
    MIGRATION_SERVICE,
};
pub use service::{LocalProcess, MigrationReservation, MigrationService};

/// Which end of the migration this host runs. The source dials; the target
/// listens, because Cloud Hypervisor's `receive-migration` waits first.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Side {
    Source,
    Target,
}

impl Side {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Source => "source",
            Self::Target => "target",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BridgeError {
    /// Refused before the operation was consumed or any protected socket opened.
    Denied(String),
    /// The operation was consumed; its outcome is uncertain and must be
    /// reconciled. Never retry or replay it.
    ReconcileRequired(String),
}

impl std::fmt::Display for BridgeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Denied(message) => write!(formatter, "migration bridge denied: {message}"),
            Self::ReconcileRequired(message) => {
                write!(
                    formatter,
                    "migration bridge requires reconciliation: {message}"
                )
            }
        }
    }
}

impl std::error::Error for BridgeError {}
