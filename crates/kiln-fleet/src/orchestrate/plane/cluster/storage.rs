//! Durable Raft hard-state, log, commit-record, and snapshot-image storage.
//!
//! Uses portable atomic write-and-rename plus `File::sync_all()` (zero
//! `std::os::unix`), symlink refusal, and bounded reads so a voter recovers
//! its term, vote, fencing ceiling, log entries, and latest snapshot image
//! across crashes and restarts.

use std::collections::BTreeMap;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use molten_raft_core::model::ReplicatedEntry;
use serde::{Deserialize, Serialize};

use super::RaftClusterError;
use super::fence::{CommitRecord, LeaderFence};
use super::wire::{WireEntry, WireSnapshot};
use crate::orchestrate::runner::cycle::molten_coord::KilnRaftIdentity;

const HARD_STATE_FILE: &str = "hard-state.json";
const LOG_FILE: &str = "raft-log.json";
const SNAPSHOT_IMAGE_FILE: &str = "snapshot-image.bin";

pub(super) const HARD_STATE_SCHEMA: &str = "kiln.fleet.raft-hard-state.v1";
const LOG_SCHEMA: &str = "kiln.fleet.raft-log.v1";
const SNAPSHOT_IMAGE_SCHEMA: &str = "kiln.fleet.raft-snapshot-image.v2";

const SNAPSHOT_DIGEST_DOMAIN: &[u8] = b"kiln.fleet.plane-snapshot-image.v1";

/// Default upper bound on raw SQLite database bytes carried by one snapshot image (64 MiB).
pub const MAX_SNAPSHOT_IMAGE_BYTES: usize = 64 * 1024 * 1024;
/// Upper bound on total raw payload bytes across SQLite + companion stores (72 MiB).
pub const MAX_SNAPSHOT_BUNDLE_BYTES: usize = 72 * 1024 * 1024;
/// Upper bound on `hard-state.json`.
const MAX_HARD_STATE_FILE_BYTES: u64 = 4 * 1024 * 1024;
/// Upper bound on `raft-log.json` (enforced on BOTH write and read).
pub(super) const MAX_LOG_FILE_BYTES: u64 = 64 * 1024 * 1024;
/// Upper bound on `snapshot-image.bin` (JSON metadata + raw binary bundle).
const MAX_SNAPSHOT_FILE_BYTES: u64 = 80 * 1024 * 1024;

const fn default_seeded() -> bool {
    true
}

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

/// Consistent, BLAKE3-verified store snapshot transferred inside an
/// `InstallSnapshot` frame and persisted beside Raft hard state.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SnapshotImage {
    /// Lowercase hex BLAKE3 digest over all payloads and fencing metadata.
    pub blake3_hex: String,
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
/// payloads immediately follow as an unencoded binary attachment on the wire
/// and on disk (avoiding 2× hex-in-JSON inflation).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(super) struct SnapshotImageMeta {
    pub(super) blake3_hex: String,
    pub(super) sqlite_len: usize,
    #[serde(default)]
    pub(super) merge_train_len: Option<usize>,
    #[serde(default)]
    pub(super) controls_len: Option<usize>,
    #[serde(default)]
    pub(super) projects_overlay_len: Option<usize>,
    #[serde(default)]
    pub(super) hc_connections_len: Option<usize>,
    #[serde(default)]
    pub(super) last_applied_fencing_token: u64,
    #[serde(default)]
    pub(super) applied_total: u64,
    #[serde(default)]
    pub(super) term_fence: Option<LeaderFence>,
}

impl SnapshotImage {
    /// Extract compact metadata and append raw binary store bytes to `out`.
    pub(super) fn write_binary_attachment(&self, out: &mut Vec<u8>) -> SnapshotImageMeta {
        out.extend_from_slice(&self.sqlite_bytes);
        let merge_train_len = self.merge_train_bytes.as_ref().map(|b| {
            out.extend_from_slice(b);
            b.len()
        });
        let controls_len = self.controls_bytes.as_ref().map(|b| {
            out.extend_from_slice(b);
            b.len()
        });
        let projects_overlay_len = self.projects_overlay_bytes.as_ref().map(|b| {
            out.extend_from_slice(b);
            b.len()
        });
        let hc_connections_len = self.hc_connections_bytes.as_ref().map(|b| {
            out.extend_from_slice(b);
            b.len()
        });
        SnapshotImageMeta {
            blake3_hex: self.blake3_hex.clone(),
            sqlite_len: self.sqlite_bytes.len(),
            merge_train_len,
            controls_len,
            projects_overlay_len,
            hc_connections_len,
            last_applied_fencing_token: self.last_applied_fencing_token,
            applied_total: self.applied_total,
            term_fence: self.term_fence.clone(),
        }
    }

    /// Reconstruct a [`SnapshotImage`] from `meta` and its raw binary attachment.
    pub(super) fn from_binary_attachment(
        meta: SnapshotImageMeta,
        raw: &[u8],
    ) -> Result<Self, RaftClusterError> {
        let mut offset = 0usize;
        let mut take_slice = |len: usize, label: &str| -> Result<Vec<u8>, RaftClusterError> {
            let end = offset
                .checked_add(len)
                .ok_or_else(|| RaftClusterError::Codec(format!("snapshot {label} length overflow")))?;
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
        image.check_bounds(MAX_SNAPSHOT_IMAGE_BYTES)?;
        Ok(image)
    }

    /// Seal raw store payloads and applied metadata into a verified snapshot image
    /// bounded by `max_sqlite_bytes`.
    ///
    /// # Errors
    /// Returns [`RaftClusterError::Codec`] if the payloads exceed the bounded size.
    pub fn seal_with_limit(
        payloads: SnapshotPayloads,
        last_applied_fencing_token: u64,
        applied_total: u64,
        term_fence: Option<LeaderFence>,
        max_sqlite_bytes: usize,
    ) -> Result<Self, RaftClusterError> {
        let mut image = Self {
            blake3_hex: String::new(),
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
        image.blake3_hex = image.compute_digest().to_hex().to_string();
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
        let mut hasher = blake3::Hasher::new();
        hasher.update(SNAPSHOT_DIGEST_DOMAIN);
        hash_slice(&mut hasher, &self.sqlite_bytes);
        hash_opt_slice(&mut hasher, self.merge_train_bytes.as_deref());
        hash_opt_slice(&mut hasher, self.controls_bytes.as_deref());
        hash_opt_slice(&mut hasher, self.projects_overlay_bytes.as_deref());
        hash_opt_slice(&mut hasher, self.hc_connections_bytes.as_deref());
        hasher.update(&self.last_applied_fencing_token.to_le_bytes());
        hasher.update(&self.applied_total.to_le_bytes());
        match &self.term_fence {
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

    /// Canonical `molten-raft-core` `application_state_ref` binding the Raft
    /// snapshot metadata to this image's BLAKE3 checksum.
    #[must_use]
    pub fn application_state_ref(&self) -> String {
        KilnRaftIdentity::labeled_ref("kiln-fleet-plane-snapshot", &self.blake3_hex)
    }

    /// Verify payload bounds, BLAKE3 checksum, and Raft `application_state_ref` binding.
    ///
    /// # Errors
    /// Returns [`RaftClusterError::Codec`] if the image is oversized, corrupted,
    /// or does not match `expected_application_state_ref`.
    pub fn verify(&self, expected_application_state_ref: &str) -> Result<(), RaftClusterError> {
        self.verify_with_limit(expected_application_state_ref, MAX_SNAPSHOT_IMAGE_BYTES)
    }

    /// Verify payload bounds against `max_sqlite_bytes`, BLAKE3 checksum, and
    /// Raft `application_state_ref` binding.
    ///
    /// # Errors
    /// Returns [`RaftClusterError::Codec`] if the image is oversized, corrupted,
    /// or does not match `expected_application_state_ref`.
    pub fn verify_with_limit(
        &self,
        expected_application_state_ref: &str,
        max_sqlite_bytes: usize,
    ) -> Result<(), RaftClusterError> {
        self.check_bounds(max_sqlite_bytes)?;
        let expected_hash = blake3::Hash::from_hex(&self.blake3_hex).map_err(|err| {
            RaftClusterError::Codec(format!("snapshot blake3_hex is invalid: {err}"))
        })?;
        // `blake3::Hash` equality is constant-time.
        if self.compute_digest() != expected_hash {
            return Err(RaftClusterError::Codec(
                "snapshot image BLAKE3 checksum mismatch".to_owned(),
            ));
        }
        let actual_ref = self.application_state_ref();
        if actual_ref != expected_application_state_ref {
            return Err(RaftClusterError::Codec(format!(
                "snapshot application_state_ref mismatch: expected {expected_application_state_ref}, got {actual_ref}"
            )));
        }
        Ok(())
    }
}

fn hash_slice(hasher: &mut blake3::Hasher, bytes: &[u8]) {
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    hasher.update(&len.to_le_bytes());
    hasher.update(bytes);
}

fn hash_opt_slice(hasher: &mut blake3::Hasher, bytes: Option<&[u8]>) {
    match bytes {
        Some(data) => {
            hasher.update(&[1]);
            hash_slice(hasher, data);
        }
        None => {
            hasher.update(&[0]);
        }
    }
}

/// Metadata binding the persisted `snapshot-image.bin` to the exact Raft
/// `(snapshot_index, snapshot_term)` and `application_state_ref` it captures,
/// preventing a crash between writing `snapshot-image.bin` and `hard-state.json`
/// from pairing a newer image with stale seed indices.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(super) struct GenesisSeedMeta {
    pub(super) snapshot_index: u64,
    pub(super) snapshot_term: u64,
    pub(super) application_state_ref: String,
}

/// Durable hard state persisted atomically to `<state_dir>/hard-state.json`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(super) struct PersistedHardState {
    pub(super) schema: String,
    pub(super) node_id: String,
    pub(super) current_term: u64,
    pub(super) voted_for: Option<String>,
    #[serde(default)]
    pub(super) is_recovery_required: bool,
    pub(super) commit_index: u64,
    /// Highest Raft log index durably applied to the local SQLite store.
    pub(super) store_applied_index: u64,
    pub(super) applied_total: u64,
    pub(super) highest_fencing_token: u64,
    pub(super) last_applied_fencing_token: u64,
    pub(super) last_applied_ref: String,
    pub(super) snapshots_installed: u64,
    pub(super) snapshot: Option<WireSnapshot>,
    #[serde(default)]
    pub(super) completed_requests: BTreeMap<String, u64>,
    #[serde(default)]
    pub(super) term_fence: Option<LeaderFence>,
    #[serde(default = "default_seeded")]
    pub(super) seeded: bool,
    #[serde(default)]
    pub(super) is_bootstrap_seed: bool,
    /// Explicit `(snapshot_index, snapshot_term, application_state_ref)` of the
    /// persisted `snapshot_image` when seeded via genesis bootstrap without
    /// compacting `state.snapshot`. Verified against the loaded image digest on
    /// restore and before seeding.
    #[serde(default)]
    pub(super) genesis_seed_meta: Option<GenesisSeedMeta>,
}

/// Durable Raft log entries and commit record payloads persisted atomically to
/// `<state_dir>/raft-log.json`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct PersistedLog {
    schema: String,
    entries: Vec<WireEntry>,
    records: BTreeMap<String, CommitRecord>,
}

/// Durable snapshot image metadata header persisted atomically to
/// `<state_dir>/snapshot-image.bin` (`meta_len[4, BE] | meta_json | raw_bytes`).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct PersistedSnapshotHeader {
    schema: String,
    application_state_ref: String,
    meta: SnapshotImageMeta,
}

/// Complete recovered state loaded from [`RaftStateStore`] at startup.
#[derive(Debug)]
pub(super) struct LoadedRaftState {
    pub(super) hard_state: PersistedHardState,
    pub(super) entries: Vec<ReplicatedEntry>,
    pub(super) records: BTreeMap<String, CommitRecord>,
    pub(super) snapshot_image: Option<(String, Arc<SnapshotImage>)>,
}

/// Durable filesystem persistence for one voter's Raft hard state, log, and
/// latest snapshot image.
#[derive(Clone, Debug)]
pub(super) struct RaftStateStore {
    dir: PathBuf,
}

impl RaftStateStore {
    pub(super) fn open(dir: PathBuf) -> Result<Self, RaftClusterError> {
        if let Ok(meta) = std::fs::symlink_metadata(&dir)
            && meta.file_type().is_symlink()
        {
            return Err(RaftClusterError::InvalidConfig(format!(
                "cluster state dir {} must not be a symlink",
                dir.display()
            )));
        }
        std::fs::create_dir_all(&dir).map_err(|err| {
            RaftClusterError::Io(format!(
                "create cluster state dir {}: {err}",
                dir.display()
            ))
        })?;
        Ok(Self { dir })
    }

    pub(super) fn load(
        &self,
        expected_node_id: &str,
    ) -> Result<Option<LoadedRaftState>, RaftClusterError> {
        let Some(hard_bytes) =
            read_bounded(&self.dir.join(HARD_STATE_FILE), MAX_HARD_STATE_FILE_BYTES)?
        else {
            return Ok(None);
        };
        let hard_state: PersistedHardState = serde_json::from_slice(&hard_bytes)
            .map_err(|err| RaftClusterError::Codec(format!("decode {HARD_STATE_FILE}: {err}")))?;
        if hard_state.schema != HARD_STATE_SCHEMA {
            return Err(RaftClusterError::Codec(format!(
                "{HARD_STATE_FILE} schema {} != {HARD_STATE_SCHEMA}",
                hard_state.schema
            )));
        }
        if hard_state.node_id != expected_node_id {
            return Err(RaftClusterError::InvalidConfig(format!(
                "cluster state dir {} belongs to node {}, not {expected_node_id}",
                self.dir.display(),
                hard_state.node_id
            )));
        }
        let (entries, records) = match read_bounded(&self.dir.join(LOG_FILE), MAX_LOG_FILE_BYTES)? {
            Some(log_bytes) => {
                let log: PersistedLog = serde_json::from_slice(&log_bytes)
                    .map_err(|err| RaftClusterError::Codec(format!("decode {LOG_FILE}: {err}")))?;
                if log.schema != LOG_SCHEMA {
                    return Err(RaftClusterError::Codec(format!(
                        "{LOG_FILE} schema {} != {LOG_SCHEMA}",
                        log.schema
                    )));
                }
                (
                    log.entries.into_iter().map(ReplicatedEntry::from).collect(),
                    log.records,
                )
            }
            None => (Vec::new(), BTreeMap::new()),
        };
        let snapshot_image =
            match read_bounded(&self.dir.join(SNAPSHOT_IMAGE_FILE), MAX_SNAPSHOT_FILE_BYTES)? {
                Some(snap_bytes) => {
                    let (len_bytes, rest) = snap_bytes.split_first_chunk::<4>().ok_or_else(|| {
                        RaftClusterError::Codec(format!("{SNAPSHOT_IMAGE_FILE} missing header len"))
                    })?;
                    let meta_len = usize::try_from(u32::from_be_bytes(*len_bytes)).map_err(|_| {
                        RaftClusterError::Codec(format!("{SNAPSHOT_IMAGE_FILE} header len overflow"))
                    })?;
                    let meta_bytes = rest.get(..meta_len).ok_or_else(|| {
                        RaftClusterError::Codec(format!("{SNAPSHOT_IMAGE_FILE} header truncated"))
                    })?;
                    let raw_bytes = rest.get(meta_len..).ok_or_else(|| {
                        RaftClusterError::Codec(format!("{SNAPSHOT_IMAGE_FILE} body truncated"))
                    })?;
                    let header: PersistedSnapshotHeader =
                        serde_json::from_slice(meta_bytes).map_err(|err| {
                            RaftClusterError::Codec(format!(
                                "decode {SNAPSHOT_IMAGE_FILE} header: {err}"
                            ))
                        })?;
                    if header.schema != SNAPSHOT_IMAGE_SCHEMA {
                        return Err(RaftClusterError::Codec(format!(
                            "{SNAPSHOT_IMAGE_FILE} schema {} != {SNAPSHOT_IMAGE_SCHEMA}",
                            header.schema
                        )));
                    }
                    let image = SnapshotImage::from_binary_attachment(header.meta, raw_bytes)?;
                    image.verify(&header.application_state_ref)?;
                    Some((header.application_state_ref, Arc::new(image)))
                }
                None => None,
            };
        Ok(Some(LoadedRaftState {
            hard_state,
            entries,
            records,
            snapshot_image,
        }))
    }

    pub(super) fn save_hard_state(
        &self,
        hard_state: &PersistedHardState,
    ) -> Result<(), RaftClusterError> {
        let bytes = serde_json::to_vec(hard_state)
            .map_err(|err| RaftClusterError::Codec(format!("encode {HARD_STATE_FILE}: {err}")))?;
        write_atomic(&self.dir, HARD_STATE_FILE, &bytes)
    }

    pub(super) fn save_log(
        &self,
        entries: &[ReplicatedEntry],
        records: &BTreeMap<String, CommitRecord>,
    ) -> Result<(), RaftClusterError> {
        let log = PersistedLog {
            schema: LOG_SCHEMA.to_owned(),
            entries: entries.iter().map(WireEntry::from).collect(),
            records: records.clone(),
        };
        let bytes = serde_json::to_vec(&log)
            .map_err(|err| RaftClusterError::Codec(format!("encode {LOG_FILE}: {err}")))?;
        if !u64::try_from(bytes.len()).is_ok_and(|len| len <= MAX_LOG_FILE_BYTES) {
            return Err(RaftClusterError::Codec(format!(
                "{LOG_FILE} encoded size {} bytes exceeds {MAX_LOG_FILE_BYTES}-byte durability bound; compact before appending",
                bytes.len()
            )));
        }
        write_atomic(&self.dir, LOG_FILE, &bytes)
    }

    pub(super) fn save_snapshot_image(
        &self,
        application_state_ref: &str,
        image: &SnapshotImage,
    ) -> Result<(), RaftClusterError> {
        let mut raw_attachment = Vec::with_capacity(image.sqlite_bytes.len());
        let meta = image.write_binary_attachment(&mut raw_attachment);
        let header = PersistedSnapshotHeader {
            schema: SNAPSHOT_IMAGE_SCHEMA.to_owned(),
            application_state_ref: application_state_ref.to_owned(),
            meta,
        };
        let header_bytes = serde_json::to_vec(&header).map_err(|err| {
            RaftClusterError::Codec(format!("encode {SNAPSHOT_IMAGE_FILE} header: {err}"))
        })?;
        let header_len = u32::try_from(header_bytes.len()).map_err(|_| {
            RaftClusterError::Codec(format!("{SNAPSHOT_IMAGE_FILE} header exceeds u32"))
        })?;
        let total = 4usize
            .saturating_add(header_bytes.len())
            .saturating_add(raw_attachment.len());
        if !u64::try_from(total).is_ok_and(|len| len <= MAX_SNAPSHOT_FILE_BYTES) {
            return Err(RaftClusterError::Codec(format!(
                "{SNAPSHOT_IMAGE_FILE} {total} bytes exceeds {MAX_SNAPSHOT_FILE_BYTES}-byte bound"
            )));
        }
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(&header_len.to_be_bytes());
        out.extend_from_slice(&header_bytes);
        out.extend_from_slice(&raw_attachment);
        write_atomic(&self.dir, SNAPSHOT_IMAGE_FILE, &out)
    }
}

fn read_bounded(path: &Path, max_bytes: u64) -> Result<Option<Vec<u8>>, RaftClusterError> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(RaftClusterError::Io(format!(
                "stat {}: {err}",
                path.display()
            )));
        }
    };
    if meta.file_type().is_symlink() {
        return Err(RaftClusterError::InvalidConfig(format!(
            "raft state file {} must not be a symlink",
            path.display()
        )));
    }
    if !meta.is_file() {
        return Err(RaftClusterError::InvalidConfig(format!(
            "raft state file {} must be a regular file",
            path.display()
        )));
    }
    if meta.len() > max_bytes {
        return Err(RaftClusterError::Codec(format!(
            "raft state file {} exceeds {max_bytes}-byte bound",
            path.display()
        )));
    }
    let mut file = std::fs::File::open(path)
        .map_err(|err| RaftClusterError::Io(format!("open {}: {err}", path.display())))?;
    let mut buf = Vec::new();
    Read::take(&mut file, max_bytes.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|err| RaftClusterError::Io(format!("read {}: {err}", path.display())))?;
    if !u64::try_from(buf.len()).is_ok_and(|len| len <= max_bytes) {
        return Err(RaftClusterError::Codec(format!(
            "raft state file {} exceeds {max_bytes}-byte bound",
            path.display()
        )));
    }
    Ok(Some(buf))
}

/// Portable atomic write-and-rename + `sync_all()` without `std::os::unix`.
pub(super) fn write_atomic(
    dir: &Path,
    filename: &str,
    bytes: &[u8],
) -> Result<(), RaftClusterError> {
    std::fs::create_dir_all(dir)
        .map_err(|err| RaftClusterError::Io(format!("create dir {}: {err}", dir.display())))?;
    let final_path = dir.join(filename);
    if let Ok(meta) = std::fs::symlink_metadata(&final_path)
        && meta.file_type().is_symlink()
    {
        return Err(RaftClusterError::InvalidConfig(format!(
            "raft state file {} must not be a symlink",
            final_path.display()
        )));
    }
    let tmp_path = dir.join(format!(".{filename}.tmp"));
    let mut file = std::fs::File::create(&tmp_path)
        .map_err(|err| RaftClusterError::Io(format!("create {}: {err}", tmp_path.display())))?;
    file.write_all(bytes)
        .map_err(|err| RaftClusterError::Io(format!("write {}: {err}", tmp_path.display())))?;
    file.sync_all()
        .map_err(|err| RaftClusterError::Io(format!("sync {}: {err}", tmp_path.display())))?;
    drop(file);
    std::fs::rename(&tmp_path, &final_path).map_err(|err| {
        RaftClusterError::Io(format!(
            "rename {} -> {}: {err}",
            tmp_path.display(),
            final_path.display()
        ))
    })?;
    if let Ok(parent_dir) = std::fs::File::open(dir) {
        let _ = parent_dir.sync_all();
    }
    Ok(())
}
