//! Atomic durable file publication for fleet controls snapshots.

use crate::base::atomic_file::{
    AtomicPublishSpec, DEFAULT_STAGE_ATTEMPTS, PRIVATE_FILE_MODE, publish_atomic_bytes,
};

/// Atomically publish encoded controls bytes to `path` beneath its opened parent
/// directory using `durable-file-publication`.
///
/// # Errors
/// Returns a diagnostic when the target leaf is invalid, `encoded` exceeds
/// [`super::super::model::MAX_CONTROLS_BYTES`], or durable publication does not commit cleanly.
pub fn publish_controls_bytes(path: &std::path::Path, encoded: &[u8]) -> Result<(), String> {
    let max_bytes = super::super::model::MAX_CONTROLS_BYTES;
    let maximum_payload_bytes = usize::try_from(max_bytes).map_err(|_| {
        format!("fleet controls payload cap {max_bytes} exceeds platform address space")
    })?;
    publish_atomic_bytes(
        path,
        encoded,
        &AtomicPublishSpec {
            stage_prefix: ".kiln-controls.stage",
            stage_seq: None,
            file_mode: PRIVATE_FILE_MODE,
            stage_attempts: DEFAULT_STAGE_ATTEMPTS,
            max_payload_bytes: maximum_payload_bytes,
            max_payload_label: max_bytes,
            invalid_leaf_prefix: "fleet controls path",
            open_dir_prefix: "cannot open fleet controls directory",
            prepare_dir_prefix: "cannot prepare durable publication directory",
            persist_prefix: "cannot persist fleet controls",
        },
    )
}
