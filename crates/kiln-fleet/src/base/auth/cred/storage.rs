//! Atomic durable file publication for workload identity Ed25519 key files.

use crate::base::atomic_file::{
    AtomicPublishSpec, DEFAULT_STAGE_ATTEMPTS, PRIVATE_FILE_MODE, publish_atomic_bytes,
};

const MAX_KEY_FILE_LIMIT: usize = 64 * 1_024;

pub(super) fn publish_key_bytes(path: &std::path::Path, encoded: &[u8]) -> Result<(), String> {
    publish_atomic_bytes(
        path,
        encoded,
        &AtomicPublishSpec {
            stage_prefix: ".kiln-workload-keys.stage",
            stage_seq: None,
            file_mode: PRIVATE_FILE_MODE,
            stage_attempts: DEFAULT_STAGE_ATTEMPTS,
            max_payload_bytes: MAX_KEY_FILE_LIMIT,
            max_payload_label: super::MAX_KEY_FILE_BYTES,
            invalid_leaf_prefix: "workload_identity_key_persist: path",
            open_dir_prefix: "workload_identity_key_persist: cannot open directory",
            prepare_dir_prefix: "workload_identity_key_persist: cannot prepare durable directory",
            persist_prefix: "workload_identity_key_persist",
        },
    )
}
