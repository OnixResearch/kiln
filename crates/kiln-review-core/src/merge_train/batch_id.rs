use alloc::string::String;
use core::fmt;
use serde::{Deserialize, Serialize};

use super::error::MergeTrainError;
use super::types::MergeTrainEntry;
use super::validation::validate_ident;

const BATCH_ID_DOMAIN: &[u8] = b"kiln.merge-train.batch-id.v1\0";
const BATCH_ID_DIGEST_BYTES: usize = 16;

/// Deterministic BLAKE3-derived identifier for one speculative merge-train CI batch.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BatchId(String);

impl BatchId {
    /// Creates a [`BatchId`] after validating identifier bounds.
    pub fn new(raw: impl Into<String>) -> Result<Self, MergeTrainError> {
        let raw = raw.into();
        validate_ident("batch_id", &raw)?;
        Ok(Self(raw))
    }

    /// Returns the string representation of this batch identifier.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for BatchId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Computes a deterministic BLAKE3 [`BatchId`] bound to exact repository, target,
/// base SHA, ordered `(pr_number, head_sha)` entries, and batch sequence number.
#[must_use]
pub fn compute_batch_id(
    repository: &str,
    target_branch: &str,
    base_sha: &str,
    entries: &[MergeTrainEntry],
    sequence: u64,
) -> BatchId {
    let mut hasher = blake3::Hasher::new();
    hasher.update(BATCH_ID_DOMAIN);
    hash_len_prefixed(&mut hasher, repository.as_bytes());
    hash_len_prefixed(&mut hasher, target_branch.as_bytes());
    hash_len_prefixed(&mut hasher, base_sha.as_bytes());
    hasher.update(&sequence.to_le_bytes());
    hasher.update(&(entries.len() as u64).to_le_bytes());
    for entry in entries {
        hasher.update(&entry.pr_number.to_le_bytes());
        hash_len_prefixed(&mut hasher, entry.head_sha.as_bytes());
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(4 + BATCH_ID_DIGEST_BYTES * 2);
    hex.push_str("mtb-");
    for byte in digest.as_bytes().iter().take(BATCH_ID_DIGEST_BYTES) {
        let _ = fmt::write(&mut hex, format_args!("{byte:02x}"));
    }
    BatchId(hex)
}

fn hash_len_prefixed(hasher: &mut blake3::Hasher, bytes: &[u8]) {
    hasher.update(&(bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}
