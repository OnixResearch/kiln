//! Atomic durable file publication for local microVM worker lease files.

use crate::base::atomic_file::{
    AtomicPublishSpec, DEFAULT_STAGE_ATTEMPTS, PRIVATE_FILE_MODE, publish_atomic_bytes,
};

static LEASE_STAGE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub(super) fn publish_worker_lease_bytes(
    path: &std::path::Path,
    encoded: &[u8],
) -> Result<(), String> {
    let max_bytes = super::super::types::MAX_WORKER_LEASE_BYTES;
    let maximum_payload_bytes = usize::try_from(max_bytes)
        .map_err(|_| format!("worker lease payload cap {max_bytes} exceeds usize"))?;
    let seq = LEASE_STAGE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    publish_atomic_bytes(
        path,
        encoded,
        &AtomicPublishSpec {
            stage_prefix: ".kiln-worker-lease.stage",
            stage_seq: Some(seq),
            file_mode: PRIVATE_FILE_MODE,
            stage_attempts: DEFAULT_STAGE_ATTEMPTS,
            max_payload_bytes: maximum_payload_bytes,
            max_payload_label: max_bytes,
            invalid_leaf_prefix: "worker lease path",
            open_dir_prefix: "cannot open worker pool directory",
            prepare_dir_prefix: "cannot prepare durable publication directory",
            persist_prefix: "cannot persist worker lease",
        },
    )
}
