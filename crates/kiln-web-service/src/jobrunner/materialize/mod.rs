//! Eager local materialization of planned projection inputs and attempt
//! overlays (#78).
//!
//! `kiln_review_core::projection::materialization::plan` decides what to write. This
//! shell verifies every Git blob against its object identity, writes only the
//! planned entries into a private preparing directory, publishes the immutable
//! input by a no-replace rename and only then records its binding. An attempt
//! overlay is a private writable copy of a published input, prepared for one
//! dispatch `WorkspacePin` and bound to it. A directory whose binding is
//! missing or different is never reused or overwritten, and a reused input is
//! verified again. Materializing grants no read, write or execution
//! authority; callers admit those separately.

pub(in crate::jobrunner) mod fsops;
mod mount;
mod record;
mod stage;

#[cfg(test)]
pub(in crate::jobrunner) mod suite;

pub use self::mount::prepare_route;
pub use self::stage::{prepare_input, prepare_overlay};
