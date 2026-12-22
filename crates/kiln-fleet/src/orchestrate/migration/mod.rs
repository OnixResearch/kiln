//! Operator-only running guest workload move adapter for `kiln-fleet`.
//!
//! Coordinates planning, step-by-step execution, status projection, and
//! durable move journal persistence using `kiln_fleet_core::guest_move`.
//! Enforces Raft-fenced monotonic `(epoch, placement_fence)` ownership transfer,
//! Iroh/Bao Merkle-chunk snapshot verification, host-agnostic overlay identity
//! rebinding, live Lattice `/v1/guest-reconnect/handoff`, and zero-loss
//! coding-agent session handoff. Fails closed before any external effect when
//! prerequisites are absent.

mod bundle;
mod engine;
mod fence;
mod lattice;
mod port;
#[cfg(test)]
mod tests;
mod vmm;
mod wire;

pub use self::bundle::chunks::{
    decode_and_verify_checkpoint_file_range, encode_checkpoint_file_range,
};
pub use self::bundle::iroh_bao::{
    DEFAULT_IROH_BAO_IO_TIMEOUT, IROH_BAO_CHECKPOINT_ALPN, IrohBaoCheckpointServer,
    MAX_CONCURRENT_IROH_BAO_CONNS, MAX_IROH_BAO_FRAME_BYTES, MAX_IROH_BAO_MANIFEST_BYTES,
    select_client_bind_addr, transfer_checkpoint_over_iroh_bao,
};
pub use self::bundle::merkle::{build_bao_checkpoint_manifest, verify_bao_checkpoint_manifest};
pub use self::bundle::relay::transfer_checkpoint_resumable_bao;
pub use self::bundle::{
    BAO_CHECKPOINT_BLOCK_SIZE_LOG, BAO_CHECKPOINT_MANIFEST_SCHEMA, BaoCheckpointFileEntry,
    BaoCheckpointManifest, BaoTransferBounds, CODING_AGENT_HANDOFF_FILENAME,
    DEFAULT_BAO_CHUNK_WINDOW_BYTES, GuestCheckpointReceipt, MAX_BAO_OUTBOARD_BYTES,
    MAX_CH_SNAPSHOT_BYTES, MAX_CH_SNAPSHOT_FILES, MAX_CHECKPOINT_BYTES,
};
pub use self::engine::drive::submit_with_provider;
pub use self::engine::{
    FleetSourceContext, active_move_prerequisites_satisfied, classify_fleet_source,
    guest_move_overview, guest_move_status, live_guest_move_provider, preview_guest_move,
    preview_with_provider, submit_guest_move,
};
pub use self::fence::MoltenRaftPlacementFence;
pub use self::lattice::{
    DEFAULT_LATTICE_IO_TIMEOUT, LATTICE_RECONNECT_HANDOFF_PATH, LATTICE_RECONNECT_HANDOFF_SCHEMA,
    LATTICE_RECONNECT_STATUS_PATH, LatticeReconnectHandoffRequest, LatticeReconnectHandoffResponse,
    LatticeReconnectTarget, LiveLatticeGuestReconnectAdapter, MAX_LATTICE_RESPONSE_BYTES,
};
pub use self::port::{
    GuestMoveAdmission, GuestMoveCutover, GuestMoveProvider, GuestMoveSnapshot,
    UnavailableGuestMoveProvider,
};
pub use self::vmm::{
    CloudHypervisorEndpoint, CloudHypervisorGuestMoveProvider, DEFAULT_CH_IO_TIMEOUT,
    MAX_CH_ENDPOINTS, MAX_CH_RESPONSE_BYTES, MAX_CHECKPOINT_LEDGER_ENTRIES,
};
pub use self::wire::{
    GuestMoveOverview, GuestMovePrerequisite, GuestMoveStatus, ProviderStepReply,
};
