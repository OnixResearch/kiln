//! Operator-only running guest workload move adapter for `kiln-fleet`.
//!
//! Coordinates planning, step-by-step execution, status projection, and
//! durable move journal persistence using `kiln_fleet_core::guest_move`.
//! Fails closed before any external effect when Aspen placement fencing or
//! Lattice epoch-scoped guest reconnect prerequisites are absent.

mod bundle;
mod engine;
mod port;
#[cfg(test)]
mod tests;
mod vmm;
mod wire;

pub use self::bundle::chunks::{
    decode_and_verify_checkpoint_file_range, encode_checkpoint_file_range,
};
pub use self::bundle::merkle::{build_bao_checkpoint_manifest, verify_bao_checkpoint_manifest};
pub use self::bundle::relay::transfer_checkpoint_resumable_bao;
pub use self::bundle::{
    BAO_CHECKPOINT_BLOCK_SIZE_LOG, BAO_CHECKPOINT_MANIFEST_SCHEMA, BaoCheckpointFileEntry,
    BaoCheckpointManifest, BaoTransferBounds, DEFAULT_BAO_CHUNK_WINDOW_BYTES,
    GuestCheckpointReceipt, MAX_BAO_OUTBOARD_BYTES, MAX_CH_SNAPSHOT_BYTES, MAX_CH_SNAPSHOT_FILES,
    MAX_CHECKPOINT_BYTES,
};
pub use self::engine::drive::submit_with_provider;
pub use self::engine::{
    FleetSourceContext, classify_fleet_source, guest_move_overview, guest_move_status,
    preview_guest_move, preview_with_provider, submit_guest_move,
};
pub use self::port::{
    GuestMoveAdmission, GuestMoveCutover, GuestMoveProvider, GuestMoveSnapshot,
    UnavailableGuestMoveProvider,
};
pub use self::vmm::{
    CloudHypervisorEndpoint, CloudHypervisorGuestMoveProvider, DEFAULT_CH_IO_TIMEOUT,
    MAX_CH_ENDPOINTS, MAX_CH_RESPONSE_BYTES,
};
pub use self::wire::{
    GuestMoveOverview, GuestMovePrerequisite, GuestMoveStatus, ProviderStepReply,
};
