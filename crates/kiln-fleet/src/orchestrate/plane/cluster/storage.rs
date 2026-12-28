//! BLAKE3-verified SQLite + companion-store snapshot image codec.
//!
//! All durable Raft hard-state, log, and snapshot persistence is owned by
//! Aspen's `molten-raft-runtime` (`RedbRaftStore` in `raft.redb`). This module
//! packages Kiln's SQLite + companion store files into a bounded, checksummed
//! binary [`SnapshotImage`] that `KilnStateMachine` produces and installs.

use serde::{Deserialize, Serialize};

use super::RaftClusterError;
use super::fence::LeaderFence;
use crate::orchestrate::runner::cycle::molten_coord::KilnRaftIdentity;

const SNAPSHOT_DIGEST_DOMAIN: &[u8] = b"kiln.fleet.plane-snapshot-image.v1";
const META_LEN_BYTES: usize = 4;

/// Default upper bound on raw SQLite database bytes carried by one snapshot image (64 MiB).
pub const MAX_SNAPSHOT_IMAGE_BYTES: usize = 64 * 1024 * 1024;
/// Upper bound on total raw payload bytes across SQLite + companion stores (72 MiB).
pub const MAX_SNAPSHOT_BUNDLE_BYTES: usize = 72 * 1024 * 1024;

/// Raw store payloads captured by a [`super::ReplicaSnapshotter`] before
/// sealing them into a checksummed [`SnapshotImage`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SnapshotPayloads {
    pub sqlite_bytes: Vec<u8>,
    pub merge_train_bytes: Option<Vec<u8>>,
    pub controls_bytes: Option<Vec<u8>>,
    pub projects_overlay_bytes: Option<Vec<u8>>,
    pub hc_connections_bytes: Option<Vec<u8>>,
}

/// Consistent, BLAKE3-verified store snapshot transferred inside a
/// `molten-raft-runtime` `InstallSnapshot` or genesis-seed frame.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SnapshotImage {
    /// Lowercase hex BLAKE3 digest over all payloads and fencing metadata.
    pub blake3_hex: kiln_types::ContentId,
    #[serde(with = "super::fence::hex_body")]
    pub sqlite_bytes: Vec<u8>,
    #[serde(default, with = "super::fence::opt_hex_body")]
    pub merge_train_bytes: Option<Vec<u8>>,
    #[serde(default, with = "super::fence::opt_hex_body")]
    pub controls_bytes: Option<Vec<u8>>,
    #[serde(default, with = "super::fence::opt_hex_body")]
    pub projects_overlay_bytes: Option<Vec<u8>>,
    #[serde(default, with = "super::fence::opt_hex_body")]
    pub hc_connections_bytes: Option<Vec<u8>>,
    #[serde(default)]
    pub last_applied_fencing_token: u64,
    #[serde(default)]
    pub applied_total: u64,
    #[serde(default)]
    pub term_fence: Option<LeaderFence>,
}

/// Compact JSON header describing a [`SnapshotImage`] whose raw binary store
/// payloads immediately follow as an unencoded binary attachment.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct SnapshotImageMeta {
    blake3_hex: kiln_types::ContentId,
    sqlite_len: usize,
    #[serde(default)]
    merge_train_len: Option<usize>,
    #[serde(default)]
    controls_len: Option<usize>,
    #[serde(default)]
    projects_overlay_len: Option<usize>,
    #[serde(default)]
    hc_connections_len: Option<usize>,
    #[serde(default)]
    last_applied_fencing_token: u64,
    #[serde(default)]
    applied_total: u64,
    #[serde(default)]
    term_fence: Option<LeaderFence>,
}

impl SnapshotImage {
    /// Encode as `[4-byte big-endian meta_len][meta_json][raw binary payloads]`
    /// in a single pre-sized buffer to avoid 2x peak snapshot RSS.
    pub(super) fn to_bytes(&self) -> Result<Vec<u8>, RaftClusterError> {
        let meta = self.build_meta();
        let meta_json = serde_json::to_vec(&meta)
            .map_err(|err| RaftClusterError::Codec(format!("encode snapshot meta: {err}")))?;
        let meta_len = u32::try_from(meta_json.len())
            .map_err(|_| RaftClusterError::Codec("snapshot meta exceeds u32".to_owned()))?;
        let payload_bytes = self
            .sqlite_bytes
            .len()
            .saturating_add(self.merge_train_bytes.as_ref().map_or(0, Vec::len))
            .saturating_add(self.controls_bytes.as_ref().map_or(0, Vec::len))
            .saturating_add(self.projects_overlay_bytes.as_ref().map_or(0, Vec::len))
            .saturating_add(self.hc_connections_bytes.as_ref().map_or(0, Vec::len));
        let mut out = Vec::with_capacity(
            META_LEN_BYTES
                .saturating_add(meta_json.len())
                .saturating_add(payload_bytes),
        );
        out.extend_from_slice(&meta_len.to_be_bytes());
        out.extend_from_slice(&meta_json);
        self.append_binary_attachment(&mut out);
        Ok(out)
    }

    /// Decode and verify a binary snapshot produced by [`Self::to_bytes`].
    pub(super) fn from_bytes(
        raw: &[u8],
        max_sqlite_bytes: usize,
    ) -> Result<Self, RaftClusterError> {
        let Some((len_slice, rest)) = raw.split_at_checked(META_LEN_BYTES) else {
            return Err(RaftClusterError::Codec(
                "truncated snapshot header".to_owned(),
            ));
        };
        let len_arr: [u8; META_LEN_BYTES] = len_slice
            .try_into()
            .map_err(|_| RaftClusterError::Codec("invalid snapshot meta length".to_owned()))?;
        let meta_len = usize::try_from(u32::from_be_bytes(len_arr))
            .map_err(|_| RaftClusterError::Codec("snapshot meta length overflow".to_owned()))?;
        let Some((meta_slice, attachment)) = rest.split_at_checked(meta_len) else {
            return Err(RaftClusterError::Codec(
                "truncated snapshot meta json".to_owned(),
            ));
        };
        let meta: SnapshotImageMeta = serde_json::from_slice(meta_slice)
            .map_err(|err| RaftClusterError::Codec(format!("decode snapshot meta: {err}")))?;
        let image = Self::from_binary_attachment(meta, attachment, max_sqlite_bytes)?;
        let expected_ref = image.application_state_ref();
        image.verify_with_limit(&expected_ref, max_sqlite_bytes)?;
        Ok(image)
    }

    fn build_meta(&self) -> SnapshotImageMeta {
        SnapshotImageMeta {
            blake3_hex: self.blake3_hex.clone(),
            sqlite_len: self.sqlite_bytes.len(),
            merge_train_len: self.merge_train_bytes.as_ref().map(Vec::len),
            controls_len: self.controls_bytes.as_ref().map(Vec::len),
            projects_overlay_len: self.projects_overlay_bytes.as_ref().map(Vec::len),
            hc_connections_len: self.hc_connections_bytes.as_ref().map(Vec::len),
            last_applied_fencing_token: self.last_applied_fencing_token,
            applied_total: self.applied_total,
            term_fence: self.term_fence.clone(),
        }
    }

    fn append_binary_attachment(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.sqlite_bytes);
        if let Some(bytes) = &self.merge_train_bytes {
            out.extend_from_slice(bytes);
        }
        if let Some(bytes) = &self.controls_bytes {
            out.extend_from_slice(bytes);
        }
        if let Some(bytes) = &self.projects_overlay_bytes {
            out.extend_from_slice(bytes);
        }
        if let Some(bytes) = &self.hc_connections_bytes {
            out.extend_from_slice(bytes);
        }
    }

    fn from_binary_attachment(
        meta: SnapshotImageMeta,
        raw: &[u8],
        max_sqlite_bytes: usize,
    ) -> Result<Self, RaftClusterError> {
        let mut offset = 0usize;
        let mut take_slice = |len: usize, label: &str| -> Result<Vec<u8>, RaftClusterError> {
            let end = offset.checked_add(len).ok_or_else(|| {
                RaftClusterError::Codec(format!("snapshot {label} length overflow"))
            })?;
            let slice = raw.get(offset..end).ok_or_else(|| {
                RaftClusterError::Codec(format!("snapshot {label} truncated in binary attachment"))
            })?;
            offset = end;
            Ok(slice.to_vec())
        };
        let sqlite_bytes = take_slice(meta.sqlite_len, "sqlite")?;
        let merge_train_bytes = meta
            .merge_train_len
            .map(|len| take_slice(len, "merge_train"))
            .transpose()?;
        let controls_bytes = meta
            .controls_len
            .map(|len| take_slice(len, "controls"))
            .transpose()?;
        let projects_overlay_bytes = meta
            .projects_overlay_len
            .map(|len| take_slice(len, "projects_overlay"))
            .transpose()?;
        let hc_connections_bytes = meta
            .hc_connections_len
            .map(|len| take_slice(len, "hc_connections"))
            .transpose()?;
        if offset != raw.len() {
            return Err(RaftClusterError::Codec(format!(
                "snapshot binary attachment has {} trailing bytes",
                raw.len().saturating_sub(offset)
            )));
        }
        let image = Self {
            blake3_hex: meta.blake3_hex,
            sqlite_bytes,
            merge_train_bytes,
            controls_bytes,
            projects_overlay_bytes,
            hc_connections_bytes,
            last_applied_fencing_token: meta.last_applied_fencing_token,
            applied_total: meta.applied_total,
            term_fence: meta.term_fence,
        };
        image.check_bounds(max_sqlite_bytes)?;
        Ok(image)
    }

    /// Seal raw store payloads and applied metadata into a verified snapshot image
    /// bounded by `max_sqlite_bytes`.
    pub fn seal_with_limit(
        payloads: SnapshotPayloads,
        last_applied_fencing_token: u64,
        applied_total: u64,
        term_fence: Option<LeaderFence>,
        max_sqlite_bytes: usize,
    ) -> Result<Self, RaftClusterError> {
        let digest = compute_snapshot_digest(&SnapshotDigestInput {
            sqlite_bytes: &payloads.sqlite_bytes,
            merge_train_bytes: payloads.merge_train_bytes.as_deref(),
            controls_bytes: payloads.controls_bytes.as_deref(),
            projects_overlay_bytes: payloads.projects_overlay_bytes.as_deref(),
            hc_connections_bytes: payloads.hc_connections_bytes.as_deref(),
            last_applied_fencing_token,
            applied_total,
            term_fence: term_fence.as_ref(),
        });
        let blake3_hex = kiln_types::ContentId::from_blake3_hex(digest.to_hex().as_str())
            .map_err(|err| RaftClusterError::Codec(err.message))?;
        let image = Self {
            blake3_hex,
            sqlite_bytes: payloads.sqlite_bytes,
            merge_train_bytes: payloads.merge_train_bytes,
            controls_bytes: payloads.controls_bytes,
            projects_overlay_bytes: payloads.projects_overlay_bytes,
            hc_connections_bytes: payloads.hc_connections_bytes,
            last_applied_fencing_token,
            applied_total,
            term_fence,
        };
        image.check_bounds(max_sqlite_bytes)?;
        Ok(image)
    }

    fn check_bounds(&self, max_sqlite_bytes: usize) -> Result<(), RaftClusterError> {
        let sqlite_limit = max_sqlite_bytes.min(MAX_SNAPSHOT_IMAGE_BYTES);
        if self.sqlite_bytes.len() > sqlite_limit {
            return Err(RaftClusterError::Codec(format!(
                "sqlite snapshot {} bytes exceeds {sqlite_limit}-byte bound",
                self.sqlite_bytes.len()
            )));
        }
        let total = self
            .sqlite_bytes
            .len()
            .saturating_add(self.merge_train_bytes.as_ref().map_or(0, Vec::len))
            .saturating_add(self.controls_bytes.as_ref().map_or(0, Vec::len))
            .saturating_add(self.projects_overlay_bytes.as_ref().map_or(0, Vec::len))
            .saturating_add(self.hc_connections_bytes.as_ref().map_or(0, Vec::len));
        if total > MAX_SNAPSHOT_BUNDLE_BYTES {
            return Err(RaftClusterError::Codec(format!(
                "snapshot bundle {total} bytes exceeds {MAX_SNAPSHOT_BUNDLE_BYTES}-byte bound"
            )));
        }
        Ok(())
    }

    fn compute_digest(&self) -> blake3::Hash {
        compute_snapshot_digest(&SnapshotDigestInput {
            sqlite_bytes: &self.sqlite_bytes,
            merge_train_bytes: self.merge_train_bytes.as_deref(),
            controls_bytes: self.controls_bytes.as_deref(),
            projects_overlay_bytes: self.projects_overlay_bytes.as_deref(),
            hc_connections_bytes: self.hc_connections_bytes.as_deref(),
            last_applied_fencing_token: self.last_applied_fencing_token,
            applied_total: self.applied_total,
            term_fence: self.term_fence.as_ref(),
        })
    }

    /// Canonical `molten-raft-core` `application_state_ref` binding the Raft
    /// snapshot metadata to this image's BLAKE3 checksum.
    #[must_use]
    pub fn application_state_ref(&self) -> String {
        KilnRaftIdentity::labeled_ref("kiln-fleet-plane-snapshot", self.blake3_hex.as_str())
    }

    /// Verify payload bounds against `max_sqlite_bytes`, BLAKE3 checksum, and
    /// Raft `application_state_ref` binding.
    pub fn verify_with_limit(
        &self,
        expected_application_state_ref: &str,
        max_sqlite_bytes: usize,
    ) -> Result<(), RaftClusterError> {
        self.check_bounds(max_sqlite_bytes)?;
        let expected_hash = blake3::Hash::from_hex(self.blake3_hex.as_str()).map_err(|err| {
            RaftClusterError::Codec(format!("snapshot blake3_hex is invalid: {err}"))
        })?;
        let actual_hash = self.compute_digest();
        if actual_hash != expected_hash {
            return Err(RaftClusterError::Codec(
                "snapshot image BLAKE3 checksum mismatch".to_owned(),
            ));
        }
        if self.application_state_ref() != expected_application_state_ref {
            return Err(RaftClusterError::Codec(
                "snapshot image application_state_ref mismatch".to_owned(),
            ));
        }
        Ok(())
    }
}

struct SnapshotDigestInput<'a> {
    sqlite_bytes: &'a [u8],
    merge_train_bytes: Option<&'a [u8]>,
    controls_bytes: Option<&'a [u8]>,
    projects_overlay_bytes: Option<&'a [u8]>,
    hc_connections_bytes: Option<&'a [u8]>,
    last_applied_fencing_token: u64,
    applied_total: u64,
    term_fence: Option<&'a LeaderFence>,
}

fn compute_snapshot_digest(input: &SnapshotDigestInput<'_>) -> blake3::Hash {
    let mut hasher = blake3::Hasher::new();
    hasher.update(SNAPSHOT_DIGEST_DOMAIN);
    hash_slice(&mut hasher, input.sqlite_bytes);
    hash_opt_slice(&mut hasher, input.merge_train_bytes);
    hash_opt_slice(&mut hasher, input.controls_bytes);
    hash_opt_slice(&mut hasher, input.projects_overlay_bytes);
    hash_opt_slice(&mut hasher, input.hc_connections_bytes);
    hasher.update(&input.last_applied_fencing_token.to_le_bytes());
    hasher.update(&input.applied_total.to_le_bytes());
    match input.term_fence {
        Some(fence) => {
            hasher.update(&[1]);
            hash_slice(&mut hasher, fence.owner.as_bytes());
            hasher.update(&fence.term.to_le_bytes());
            hasher.update(&fence.term_start_index.to_le_bytes());
            hasher.update(&fence.token.to_le_bytes());
            hash_slice(&mut hasher, fence.token_ref.as_bytes());
            hash_slice(&mut hasher, fence.commit_receipt_ref.as_bytes());
        }
        None => {
            hasher.update(&[0]);
        }
    }
    hasher.finalize()
}

use kiln_ci_core::preview::update_len_prefixed_le as hash_slice;

fn hash_opt_slice(hasher: &mut blake3::Hasher, bytes: Option<&[u8]>) {
    match bytes {
        Some(slice) => {
            hasher.update(&[1]);
            hash_slice(hasher, slice);
        }
        None => {
            hasher.update(&[0]);
        }
    }
}
