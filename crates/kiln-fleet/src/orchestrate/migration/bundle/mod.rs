//! Bounded checkpoint directory verification, `bao-tree` manifests, and resumable transfer.

pub(super) mod chunks;
pub(super) mod guard;
pub(super) mod iroh_bao;
pub(super) mod merkle;
pub(super) mod relay;
pub(super) mod scan;

/// Canonical filename for a sealed coding-agent session handoff inside a checkpoint dir.
pub const CODING_AGENT_HANDOFF_FILENAME: &str = "coding-agent-handoff.json";

/// Maximum total bytes hashed or copied for one guest checkpoint snapshot.
pub const MAX_CH_SNAPSHOT_BYTES: u64 = 512 * 1_024 * 1_024;
/// Canonical hard byte limit enforced for verified VM checkpoint transfers.
pub const MAX_CHECKPOINT_BYTES: u64 = MAX_CH_SNAPSHOT_BYTES;
/// Maximum permitted byte length for one `bao-tree` pre-order outboard buffer.
pub const MAX_BAO_OUTBOARD_BYTES: u64 = 64 * 1_024 * 1_024;
/// `bao-tree` block-size exponent (`2^0 = 1` KiB chunk groups for 1 KiB verified chunking).
pub const BAO_CHECKPOINT_BLOCK_SIZE_LOG: u8 = 0;
/// Maximum allowed `bao-tree` block-size exponent accepted in checkpoint manifests.
pub(super) const MAX_BAO_BLOCK_SIZE_LOG: u8 = 10;
/// Default byte window per range-resumable `bao-tree` checkpoint transfer step (1 MiB).
pub const DEFAULT_BAO_CHUNK_WINDOW_BYTES: u64 = 1_024 * 1_024;
/// Schema identifier for serialized `bao-tree` VM checkpoint manifests.
pub const BAO_CHECKPOINT_MANIFEST_SCHEMA: &str = "kiln.fleet-bao-checkpoint-manifest.v1";
/// Maximum regular files permitted inside one guest checkpoint snapshot directory.
pub const MAX_CH_SNAPSHOT_FILES: usize = 256;
/// Maximum directory nesting depth permitted inside a snapshot directory.
pub(super) const MAX_CH_SNAPSHOT_DEPTH: usize = 4;
/// Maximum nested directories permitted during iterative snapshot traversal.
pub(super) const MAX_CH_SNAPSHOT_DIRS: usize = 64;
/// Chunk size used for streaming BLAKE3 hashing and bounded snapshot copies.
pub(super) const SNAPSHOT_IO_CHUNK_BYTES: usize = 64 * 1_024;
/// Domain separation tag for checkpoint directory BLAKE3 digests.
pub(super) const CHECKPOINT_DIGEST_DOMAIN: &[u8] = b"kiln.fleet-guest-checkpoint.v1\0";

pub(super) static STAGE_SEQUENCE: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

/// Verified checkpoint artifact summary emitted after `PUT /api/v1/vm.snapshot`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuestCheckpointReceipt {
    pub move_id: kiln_types::ContentId,
    pub digest: kiln_types::ContentId,
    pub total_bytes: u64,
    pub file_count: usize,
    pub source_dir: std::path::PathBuf,
}

/// Per-file `bao-tree 0.17.0` verified streaming metadata and pre-order outboard.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BaoCheckpointFileEntry {
    pub rel_path: String,
    pub byte_len: u64,
    pub bao_root_hex: String,
    pub block_size_log: u8,
    pub outboard_bytes: Vec<u8>,
}

/// Verified checkpoint manifest binding `GuestCheckpointReceipt` directory digest
/// to per-file `bao-tree` roots and pre-order outboards for resumable chunk transfer.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BaoCheckpointManifest {
    pub schema: String,
    pub move_id: kiln_types::ContentId,
    pub checkpoint_digest: kiln_types::ContentId,
    pub total_bytes: u64,
    pub files: Vec<BaoCheckpointFileEntry>,
}

/// Bounds controlling range-resumable `bao-tree` checkpoint transfer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BaoTransferBounds {
    pub chunk_window_bytes: u64,
    pub max_files: u64,
    pub max_bytes: u64,
}

pub(super) fn max_files_to_usize(max_files: u64) -> Result<usize, String> {
    usize::try_from(max_files)
        .map_err(|_| format!("guest_move_checkpoint: max_files {max_files} overflows usize"))
}
