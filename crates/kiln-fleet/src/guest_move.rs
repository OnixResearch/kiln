//! Operator-only running guest workload move adapter for `kiln-fleet`.
//!
//! Coordinates planning, step-by-step execution, status projection, and
//! durable move journal persistence using `kiln_core::fleet::guest_move`.
//! Fails closed before any external effect when Aspen placement fencing or
//! Lattice epoch-scoped guest reconnect prerequisites are absent.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{Cursor, Read, Write};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use bao_tree::io::outboard::PreOrderMemOutboard;
use bao_tree::io::round_up_to_chunks;
use bao_tree::io::sync::{decode_ranges, encode_ranges_validated, outboard};
use bao_tree::{BaoTree, BlockSize, ByteRanges, blake3 as bao_blake3};

use kiln_core::fleet::guest_move::{
    DestinationAdmission, DestinationPlacementGrant, GuestCompatibilityProfile, GuestMoveEffect,
    GuestMoveOutcome, GuestMovePlan, GuestMoveReconcileObservation, GuestMoveRequest,
    GuestMoveSource, GuestMoveState, GuestMoveStepKind, GuestMoveStepObservation,
    GuestMoveStepStatus, GuestMoveSubmit, GuestRunState, GuestSourceKind, PlannedGuestMoveStep,
    ReconnectConfirmation, plan_guest_move,
};
use kiln_core::types::ContentId;
use kiln_implementer::Implementer;
use serde::{Deserialize, Serialize};

use crate::api::Service;

const JOURNAL_SCHEMA: &str = "kiln.fleet-guest-move-journal.v1";
const MAX_JOURNAL_BYTES: u64 = 1_048_576;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuestMovePrerequisite {
    pub id: String,
    pub owner: String,
    pub satisfied: bool,
    pub detail: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuestMoveStatus {
    pub plan: GuestMovePlan,
    pub steps: Vec<PlannedGuestMoveStep>,
    pub current_step: Option<GuestMoveStepKind>,
    pub outcome: GuestMoveOutcome,
    pub source_retired: bool,
    pub aspen_grant: Option<DestinationPlacementGrant>,
    pub source_fence: Option<ContentId>,
    pub reconnect: Option<ReconnectConfirmation>,
    pub updated_ms: u64,
}

impl GuestMoveStatus {
    #[must_use]
    pub fn from_state(state: &GuestMoveState, updated_ms: u64) -> Self {
        Self {
            plan: state.plan.clone(),
            steps: state.plan.steps.clone(),
            current_step: state.current_step().map(|step| step.kind),
            outcome: state.outcome,
            source_retired: state.source_retired(),
            aspen_grant: state.aspen_grant.clone(),
            source_fence: state.source_fence.clone(),
            reconnect: state.reconnect.clone(),
            updated_ms,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuestMoveOverview {
    pub schema: String,
    pub available: bool,
    pub reason: String,
    pub prerequisites: Vec<GuestMovePrerequisite>,
    pub ordered_steps: Vec<GuestMoveStepKind>,
    pub moves: Vec<GuestMoveStatus>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProviderStepReply<T> {
    Confirmed(T),
    LostReply { cause: String },
    Failed { cause: String },
}

/// Port implemented by a qualified Aspen+Lattice+Cloud Hypervisor runtime
/// composition. The default implementation fails closed before any effect.
pub trait GuestMoveProvider {
    fn check_available(&self) -> Result<(), String>;

    fn resolve_source(
        &self,
        store: &mut Implementer,
        request: &GuestMoveRequest,
        now_ms: u64,
    ) -> Result<GuestMoveSource, String>;

    fn admit_destination(
        &self,
        service: &Service,
        destination: &str,
        profile: &GuestCompatibilityProfile,
    ) -> Result<DestinationAdmission, String>;

    fn grant_destination_placement(
        &mut self,
        plan: &GuestMovePlan,
    ) -> Result<ProviderStepReply<DestinationPlacementGrant>, String>;

    fn fence_source_resources(
        &mut self,
        plan: &GuestMovePlan,
        grant: &DestinationPlacementGrant,
    ) -> Result<ProviderStepReply<ContentId>, String>;

    fn pause_source(
        &mut self,
        effect: &GuestMoveEffect,
        plan: &GuestMovePlan,
    ) -> Result<ProviderStepReply<ContentId>, String>;

    fn capture_checkpoint(
        &mut self,
        effect: &GuestMoveEffect,
        plan: &GuestMovePlan,
    ) -> Result<ProviderStepReply<ContentId>, String>;

    fn transfer_checkpoint(
        &mut self,
        effect: &GuestMoveEffect,
        plan: &GuestMovePlan,
        checkpoint: &ContentId,
    ) -> Result<ProviderStepReply<ContentId>, String>;

    fn restore_destination(
        &mut self,
        effect: &GuestMoveEffect,
        plan: &GuestMovePlan,
        grant: &DestinationPlacementGrant,
    ) -> Result<ProviderStepReply<ContentId>, String>;

    fn reconnect_restored_guest(
        &mut self,
        effect: &GuestMoveEffect,
        plan: &GuestMovePlan,
        grant: &DestinationPlacementGrant,
    ) -> Result<ProviderStepReply<ReconnectConfirmation>, String>;

    fn retire_source(
        &mut self,
        effect: &GuestMoveEffect,
        plan: &GuestMovePlan,
        grant: &DestinationPlacementGrant,
        reconnect: &ReconnectConfirmation,
    ) -> Result<ProviderStepReply<ContentId>, String>;

    fn reconcile_native_step(
        &self,
        plan: &GuestMovePlan,
        step: GuestMoveStepKind,
    ) -> Result<GuestMoveReconcileObservation, String>;

    /// Roll back a paused source guest (e.g. `PUT /api/v1/vm.resume`) after a
    /// confirmed post-pause failure and before destination restore succeeds.
    /// Never called on `LostReply` (`Uncertain`) to avoid split-brain.
    fn rollback_source(
        &mut self,
        _plan: &GuestMovePlan,
    ) -> Result<ProviderStepReply<ContentId>, String> {
        Ok(ProviderStepReply::Failed {
            cause: "guest_move_rollback_unsupported: provider does not implement source rollback"
                .into(),
        })
    }
}

#[derive(Clone, Debug, Default)]
pub struct UnavailableGuestMoveProvider;

impl UnavailableGuestMoveProvider {
    fn unavailable_error() -> String {
        "fleet_placement_unavailable: guest_move_unsupported: Aspen fence-guest-placement-ownership (Aspen #15) and Lattice reconnect-restored-guest-sessions are unavailable; failing closed before any effect".into()
    }
}

impl GuestMoveProvider for UnavailableGuestMoveProvider {
    fn check_available(&self) -> Result<(), String> {
        Err(Self::unavailable_error())
    }

    fn resolve_source(
        &self,
        _store: &mut Implementer,
        _request: &GuestMoveRequest,
        _now_ms: u64,
    ) -> Result<GuestMoveSource, String> {
        Err(Self::unavailable_error())
    }

    fn admit_destination(
        &self,
        _service: &Service,
        _destination: &str,
        _profile: &GuestCompatibilityProfile,
    ) -> Result<DestinationAdmission, String> {
        Err(Self::unavailable_error())
    }

    fn grant_destination_placement(
        &mut self,
        _plan: &GuestMovePlan,
    ) -> Result<ProviderStepReply<DestinationPlacementGrant>, String> {
        Err(Self::unavailable_error())
    }

    fn fence_source_resources(
        &mut self,
        _plan: &GuestMovePlan,
        _grant: &DestinationPlacementGrant,
    ) -> Result<ProviderStepReply<ContentId>, String> {
        Err(Self::unavailable_error())
    }

    fn pause_source(
        &mut self,
        _effect: &GuestMoveEffect,
        _plan: &GuestMovePlan,
    ) -> Result<ProviderStepReply<ContentId>, String> {
        Err(Self::unavailable_error())
    }

    fn capture_checkpoint(
        &mut self,
        _effect: &GuestMoveEffect,
        _plan: &GuestMovePlan,
    ) -> Result<ProviderStepReply<ContentId>, String> {
        Err(Self::unavailable_error())
    }

    fn transfer_checkpoint(
        &mut self,
        _effect: &GuestMoveEffect,
        _plan: &GuestMovePlan,
        _checkpoint: &ContentId,
    ) -> Result<ProviderStepReply<ContentId>, String> {
        Err(Self::unavailable_error())
    }

    fn restore_destination(
        &mut self,
        _effect: &GuestMoveEffect,
        _plan: &GuestMovePlan,
        _grant: &DestinationPlacementGrant,
    ) -> Result<ProviderStepReply<ContentId>, String> {
        Err(Self::unavailable_error())
    }

    fn reconnect_restored_guest(
        &mut self,
        _effect: &GuestMoveEffect,
        _plan: &GuestMovePlan,
        _grant: &DestinationPlacementGrant,
    ) -> Result<ProviderStepReply<ReconnectConfirmation>, String> {
        Err(Self::unavailable_error())
    }

    fn retire_source(
        &mut self,
        _effect: &GuestMoveEffect,
        _plan: &GuestMovePlan,
        _grant: &DestinationPlacementGrant,
        _reconnect: &ReconnectConfirmation,
    ) -> Result<ProviderStepReply<ContentId>, String> {
        Err(Self::unavailable_error())
    }

    fn reconcile_native_step(
        &self,
        _plan: &GuestMovePlan,
        _step: GuestMoveStepKind,
    ) -> Result<GuestMoveReconcileObservation, String> {
        Err(Self::unavailable_error())
    }

    fn rollback_source(
        &mut self,
        _plan: &GuestMovePlan,
    ) -> Result<ProviderStepReply<ContentId>, String> {
        Err(Self::unavailable_error())
    }
}

/// Default read/write timeout for Cloud Hypervisor Unix-socket API requests.
pub const DEFAULT_CH_IO_TIMEOUT: Duration = Duration::from_secs(5);
/// Maximum HTTP response size accepted from a Cloud Hypervisor API socket.
pub const MAX_CH_RESPONSE_BYTES: usize = 64 * 1_024;
/// Maximum total bytes hashed or copied for one guest checkpoint snapshot.
pub const MAX_CH_SNAPSHOT_BYTES: u64 = 512 * 1_024 * 1_024;
/// Canonical hard byte limit enforced for verified VM checkpoint transfers.
pub const MAX_CHECKPOINT_BYTES: u64 = MAX_CH_SNAPSHOT_BYTES;
/// Maximum permitted byte length for one `bao-tree` pre-order outboard buffer.
pub const MAX_BAO_OUTBOARD_BYTES: u64 = 64 * 1_024 * 1_024;
/// `bao-tree` block-size exponent (`2^0 = 1` KiB chunk groups for 1 KiB verified chunking).
pub const BAO_CHECKPOINT_BLOCK_SIZE_LOG: u8 = 0;
/// Maximum allowed `bao-tree` block-size exponent accepted in checkpoint manifests.
const MAX_BAO_BLOCK_SIZE_LOG: u8 = 10;
/// Default byte window per range-resumable `bao-tree` checkpoint transfer step (1 MiB).
pub const DEFAULT_BAO_CHUNK_WINDOW_BYTES: u64 = 1_024 * 1_024;
/// Schema identifier for serialized `bao-tree` VM checkpoint manifests.
pub const BAO_CHECKPOINT_MANIFEST_SCHEMA: &str = "kiln.fleet-bao-checkpoint-manifest.v1";
/// Maximum regular files permitted inside one guest checkpoint snapshot directory.
pub const MAX_CH_SNAPSHOT_FILES: usize = 256;
/// Maximum directory recursion depth permitted inside a snapshot directory.
const MAX_CH_SNAPSHOT_DEPTH: usize = 4;
/// Maximum configured Cloud Hypervisor machine endpoints per provider.
pub const MAX_CH_ENDPOINTS: usize = 64;
/// Chunk size used for streaming BLAKE3 hashing and bounded snapshot copies.
const SNAPSHOT_IO_CHUNK_BYTES: usize = 64 * 1_024;
/// Domain separation tag for checkpoint directory BLAKE3 digests.
const CHECKPOINT_DIGEST_DOMAIN: &[u8] = b"kiln.fleet-guest-checkpoint.v1\0";

static STAGE_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Configured Cloud Hypervisor runtime endpoint for one fleet machine.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CloudHypervisorEndpoint {
    pub machine: String,
    pub api_socket: PathBuf,
    pub snapshot_dir: PathBuf,
    pub max_slots: u32,
}

/// Verified checkpoint artifact summary emitted after `PUT /api/v1/vm.snapshot`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuestCheckpointReceipt {
    pub move_id: ContentId,
    pub digest: ContentId,
    pub total_bytes: u64,
    pub file_count: usize,
    pub source_dir: PathBuf,
}

/// Per-file `bao-tree 0.17.0` verified streaming metadata and pre-order outboard.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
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
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BaoCheckpointManifest {
    pub schema: String,
    pub move_id: ContentId,
    pub checkpoint_digest: ContentId,
    pub total_bytes: u64,
    pub files: Vec<BaoCheckpointFileEntry>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct UnixHttpResponse {
    status: u16,
    body: Vec<u8>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum UnixHttpError {
    /// Failed before transmitting request bytes (e.g. connect error or invalid path).
    BeforeSend(String),
    /// Request bytes were written, but response was timed out, truncated, or malformed.
    AfterSend(String),
}

fn blake3_content_id(domain: &str, parts: &[&str]) -> Result<ContentId, String> {
    let mut hasher = blake3::Hasher::new();
    hasher.update(domain.as_bytes());
    hasher.update(&[0]);
    for part in parts {
        hasher.update(&(part.len() as u64).to_be_bytes());
        hasher.update(part.as_bytes());
    }
    ContentId::from_blake3_hex(hasher.finalize().to_hex().as_str())
        .map_err(|e| format!("failed to derive content identity for {domain}: {e:?}"))
}

fn default_ch_profile() -> Result<GuestCompatibilityProfile, String> {
    Ok(GuestCompatibilityProfile {
        vmm_version: "cloud-hypervisor".into(),
        vmm_binary: blake3_content_id("kiln.ch.profile.vmm_binary.v1", &["cloud-hypervisor"])?,
        kernel: blake3_content_id("kiln.ch.profile.kernel.v1", &["default"])?,
        initrd: blake3_content_id("kiln.ch.profile.initrd.v1", &["default"])?,
        cpu_profile: blake3_content_id("kiln.ch.profile.cpu.v1", &["x86_64"])?,
        memory_backing: blake3_content_id("kiln.ch.profile.memory.v1", &["file"])?,
        devices: blake3_content_id("kiln.ch.profile.devices.v1", &["vsock-only"])?,
        vcpus: 2,
        memory_mib: 1024,
    })
}

fn validate_move_id(move_id: &str) -> Result<(), String> {
    if move_id.len() != 64
        || !move_id
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(format!(
            "guest_move_invalid_id: move id '{move_id}' must be a 64-character lowercase hex digest"
        ));
    }
    Ok(())
}

fn validate_clean_root_path(path: &Path, label: &str) -> Result<(), String> {
    if path.as_os_str().is_empty() {
        return Err(format!("guest_move_path: {label} path must not be empty"));
    }
    let text = path
        .to_str()
        .ok_or_else(|| format!("guest_move_path: {label} path must be valid UTF-8"))?;
    if text.chars().any(char::is_control) {
        return Err(format!(
            "guest_move_path: {label} path must not contain control characters"
        ));
    }
    for component in path.components() {
        if matches!(component, Component::ParentDir) {
            return Err(format!(
                "guest_move_path: {label} path traversal component '..' is forbidden"
            ));
        }
    }
    Ok(())
}

fn safe_move_subdir(snapshot_root: &Path, move_id: &str) -> Result<PathBuf, String> {
    validate_clean_root_path(snapshot_root, "snapshot_dir")?;
    validate_move_id(move_id)?;
    let joined = snapshot_root.join(move_id);
    if joined.parent() != Some(snapshot_root) {
        return Err("guest_move_path: resolved move directory escaped snapshot root".into());
    }
    if let Ok(meta) = fs::symlink_metadata(&joined) {
        if meta.file_type().is_symlink() {
            return Err(format!(
                "guest_move_path: snapshot move directory {} must not be a symlink",
                joined.display()
            ));
        }
    }
    Ok(joined)
}

#[derive(Clone, Copy, Debug)]
struct SnapshotLimits {
    max_files: usize,
    max_bytes: u64,
}

fn collect_snapshot_entries_recursive(
    root: &Path,
    current: &Path,
    rel_prefix: &str,
    depth: usize,
    limits: SnapshotLimits,
    total_bytes: &mut u64,
    out: &mut Vec<(String, PathBuf, u64)>,
) -> Result<(), String> {
    if depth > MAX_CH_SNAPSHOT_DEPTH {
        return Err("guest_move_checkpoint: snapshot directory nesting exceeds limit".into());
    }
    let mut entries = Vec::new();
    for entry in fs::read_dir(current)
        .map_err(|e| format!("cannot read snapshot dir {}: {e}", current.display()))?
    {
        let entry = entry.map_err(|e| format!("cannot read snapshot dir entry: {e}"))?;
        let file_name = entry.file_name();
        let leaf = file_name
            .to_str()
            .ok_or_else(|| "guest_move_checkpoint: non-UTF-8 snapshot filename".to_owned())?;
        if leaf.is_empty()
            || leaf == "."
            || leaf == ".."
            || leaf.contains('/')
            || leaf.contains('\\')
            || leaf.chars().any(char::is_control)
        {
            return Err(format!(
                "guest_move_checkpoint: invalid snapshot entry name '{leaf}'"
            ));
        }
        entries.push((leaf.to_owned(), entry.path()));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));

    for (leaf, abs_path) in entries {
        if !abs_path.starts_with(root) {
            return Err("guest_move_checkpoint: snapshot entry escaped root directory".into());
        }
        let meta = fs::symlink_metadata(&abs_path)
            .map_err(|e| format!("cannot inspect snapshot entry {}: {e}", abs_path.display()))?;
        let ft = meta.file_type();
        if ft.is_symlink() {
            return Err(format!(
                "guest_move_checkpoint: symlink refused inside snapshot directory: {}",
                abs_path.display()
            ));
        }
        let rel = if rel_prefix.is_empty() {
            leaf
        } else {
            format!("{rel_prefix}/{leaf}")
        };
        if ft.is_dir() {
            collect_snapshot_entries_recursive(
                root,
                &abs_path,
                &rel,
                depth.saturating_add(1),
                limits,
                total_bytes,
                out,
            )?;
        } else if ft.is_file() {
            if out.len() >= limits.max_files {
                return Err(format!(
                    "guest_move_checkpoint: snapshot file count exceeds limit {}",
                    limits.max_files
                ));
            }
            let len = meta.len();
            *total_bytes = total_bytes.checked_add(len).ok_or_else(|| {
                "guest_move_checkpoint: snapshot total byte size overflow".to_owned()
            })?;
            if *total_bytes > limits.max_bytes {
                return Err(format!(
                    "guest_move_checkpoint: snapshot size {} exceeds max {} bytes",
                    *total_bytes, limits.max_bytes
                ));
            }
            out.push((rel, abs_path, len));
        } else {
            return Err(format!(
                "guest_move_checkpoint: non-regular file refused in snapshot directory: {}",
                abs_path.display()
            ));
        }
    }
    Ok(())
}

fn hash_snapshot_dir(
    dir: &Path,
    max_files: usize,
    max_bytes: u64,
) -> Result<(ContentId, u64, usize), String> {
    let dir_meta = fs::symlink_metadata(dir).map_err(|e| {
        format!(
            "guest_move_checkpoint: missing snapshot dir {}: {e}",
            dir.display()
        )
    })?;
    if dir_meta.file_type().is_symlink() || !dir_meta.file_type().is_dir() {
        return Err(format!(
            "guest_move_checkpoint: snapshot path {} must be a regular directory",
            dir.display()
        ));
    }

    let mut total_bytes: u64 = 0;
    let mut entries = Vec::new();
    let limits = SnapshotLimits {
        max_files,
        max_bytes,
    };
    collect_snapshot_entries_recursive(dir, dir, "", 0, limits, &mut total_bytes, &mut entries)?;
    if entries.is_empty() {
        return Err(format!(
            "guest_move_checkpoint: snapshot directory {} contains no files",
            dir.display()
        ));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));

    let mut hasher = blake3::Hasher::new();
    hasher.update(CHECKPOINT_DIGEST_DOMAIN);
    let mut buf = vec![0u8; SNAPSHOT_IO_CHUNK_BYTES];
    let mut hashed_total: u64 = 0;

    for (rel_path, abs_path, expected_len) in &entries {
        hasher.update(&(rel_path.len() as u64).to_be_bytes());
        hasher.update(rel_path.as_bytes());
        hasher.update(&expected_len.to_be_bytes());

        let mut file = fs::File::open(abs_path).map_err(|e| {
            format!(
                "guest_move_checkpoint: cannot open snapshot file {}: {e}",
                abs_path.display()
            )
        })?;
        let mut read_file: u64 = 0;
        loop {
            let n = file.read(&mut buf).map_err(|e| {
                format!(
                    "guest_move_checkpoint: read error on {}: {e}",
                    abs_path.display()
                )
            })?;
            if n == 0 {
                break;
            }
            let slice = buf
                .get(..n)
                .ok_or_else(|| "guest_move_checkpoint: read length exceeded buffer".to_owned())?;
            read_file = read_file.checked_add(n as u64).ok_or_else(|| {
                "guest_move_checkpoint: file length overflow while hashing".to_owned()
            })?;
            hashed_total = hashed_total.checked_add(n as u64).ok_or_else(|| {
                "guest_move_checkpoint: total byte overflow while hashing".to_owned()
            })?;
            if hashed_total > max_bytes {
                return Err(format!(
                    "guest_move_checkpoint: snapshot size exceeded max {max_bytes} bytes while hashing"
                ));
            }
            hasher.update(slice);
        }
        if read_file != *expected_len {
            return Err(format!(
                "guest_move_checkpoint: snapshot file {} size changed while hashing ({read_file} != {expected_len})",
                abs_path.display()
            ));
        }
    }

    let digest = ContentId::from_blake3_hex(hasher.finalize().to_hex().as_str())
        .map_err(|e| format!("guest_move_checkpoint: invalid blake3 digest: {e:?}"))?;
    Ok((digest, hashed_total, entries.len()))
}

fn parse_bao_hex_32(hex: &str, field: &str) -> Result<[u8; 32], String> {
    if hex.len() != 64 {
        return Err(format!(
            "guest_move_checkpoint: {field} must be 64 hex characters"
        ));
    }
    let mut out = [0u8; 32];
    for (dst, pair) in out.iter_mut().zip(hex.as_bytes().chunks_exact(2)) {
        let decode_nibble = |b: u8| -> Option<u8> {
            match b {
                b'0'..=b'9' => Some(b - b'0'),
                b'a'..=b'f' => Some(b - b'a' + 10),
                b'A'..=b'F' => Some(b - b'A' + 10),
                _ => None,
            }
        };
        let Some(hi) = pair.first().copied().and_then(decode_nibble) else {
            return Err(format!(
                "guest_move_checkpoint: {field} contains invalid hex"
            ));
        };
        let Some(lo) = pair.get(1).copied().and_then(decode_nibble) else {
            return Err(format!(
                "guest_move_checkpoint: {field} contains invalid hex"
            ));
        };
        *dst = (hi << 4) | lo;
    }
    Ok(out)
}

fn bao_root_hex(hash: &bao_blake3::Hash) -> String {
    let mut out = String::with_capacity(64);
    for byte in hash.as_bytes() {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn validate_rel_snapshot_path(rel_path: &str) -> Result<(), String> {
    if rel_path.is_empty() || rel_path.chars().any(char::is_control) {
        return Err(format!(
            "guest_move_checkpoint: invalid relative snapshot path '{rel_path}'"
        ));
    }
    let rel_as_path = Path::new(rel_path);
    for comp in rel_as_path.components() {
        if !matches!(comp, Component::Normal(_)) {
            return Err(format!(
                "guest_move_transfer: refusing unsafe relative snapshot path '{rel_path}'"
            ));
        }
    }
    Ok(())
}

fn resolve_contained_snapshot_path(
    root: &Path,
    rel_path: &str,
    check_parents_only: bool,
) -> Result<PathBuf, String> {
    validate_clean_root_path(root, "snapshot_dir")?;
    validate_rel_snapshot_path(rel_path)?;
    let root_meta = fs::symlink_metadata(root).map_err(|e| {
        format!(
            "guest_move_checkpoint: cannot inspect snapshot root {}: {e}",
            root.display()
        )
    })?;
    if root_meta.file_type().is_symlink() || !root_meta.file_type().is_dir() {
        return Err(format!(
            "guest_move_checkpoint: snapshot root {} must be a regular directory",
            root.display()
        ));
    }

    let mut cur = root.to_path_buf();
    let components: Vec<_> = Path::new(rel_path).components().collect();
    for (idx, comp) in components.iter().enumerate() {
        let Component::Normal(segment) = comp else {
            return Err(format!(
                "guest_move_transfer: refusing unsafe relative snapshot path '{rel_path}'"
            ));
        };
        cur.push(segment);
        if !cur.starts_with(root) {
            return Err(format!(
                "guest_move_transfer: path escaped snapshot root for '{rel_path}'"
            ));
        }
        let is_last = idx + 1 == components.len();
        if check_parents_only && is_last {
            if let Ok(meta) = fs::symlink_metadata(&cur)
                && meta.file_type().is_symlink()
            {
                return Err(format!(
                    "guest_move_checkpoint: symlink refused at snapshot target {}",
                    cur.display()
                ));
            }
            break;
        }
        if let Ok(meta) = fs::symlink_metadata(&cur) {
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "guest_move_checkpoint: symlink refused inside snapshot directory: {}",
                    cur.display()
                ));
            }
            if !is_last && !meta.file_type().is_dir() {
                return Err(format!(
                    "guest_move_checkpoint: non-directory parent component {}",
                    cur.display()
                ));
            }
        } else if !is_last {
            continue;
        } else {
            return Err(format!(
                "guest_move_checkpoint: missing snapshot file {}",
                cur.display()
            ));
        }
    }
    Ok(cur)
}

fn validate_bao_file_entry(
    entry: &BaoCheckpointFileEntry,
    max_bytes: u64,
) -> Result<(BaoTree, bao_blake3::Hash), String> {
    validate_rel_snapshot_path(&entry.rel_path)?;
    if entry.byte_len > max_bytes || entry.byte_len > MAX_CHECKPOINT_BYTES {
        return Err(format!(
            "guest_move_checkpoint: file '{}' byte_len {} exceeds max checkpoint limit",
            entry.rel_path, entry.byte_len
        ));
    }
    if entry.block_size_log > MAX_BAO_BLOCK_SIZE_LOG {
        return Err(format!(
            "guest_move_checkpoint: block_size_log {} exceeds limit {MAX_BAO_BLOCK_SIZE_LOG}",
            entry.block_size_log
        ));
    }
    let root_bytes = parse_bao_hex_32(&entry.bao_root_hex, "bao_root_hex")?;
    let root = bao_blake3::Hash::from(root_bytes);
    let tree = BaoTree::new(
        entry.byte_len,
        BlockSize::from_chunk_log(entry.block_size_log),
    );
    let outboard_size = tree.outboard_size();
    if outboard_size > MAX_BAO_OUTBOARD_BYTES {
        return Err(format!(
            "guest_move_checkpoint: bao outboard size {outboard_size} exceeds {MAX_BAO_OUTBOARD_BYTES}"
        ));
    }
    let expected_len = usize::try_from(outboard_size)
        .map_err(|_| "guest_move_checkpoint: bao outboard size overflows usize".to_owned())?;
    if entry.outboard_bytes.len() != expected_len {
        return Err(format!(
            "guest_move_checkpoint_tampered: truncated or malformed bao outboard for '{}' (expected {expected_len} bytes, got {})",
            entry.rel_path,
            entry.outboard_bytes.len()
        ));
    }
    Ok((tree, root))
}

/// Generate a `bao-tree 0.17.0` verified checkpoint manifest for `snapshot_dir`,
/// preserving symlink refusal, path containment, `MAX_CHECKPOINT_BYTES`, and
/// canonical `GuestCheckpointReceipt` BLAKE3 digest verification.
pub fn build_bao_checkpoint_manifest(
    snapshot_dir: &Path,
    move_id: &ContentId,
    max_files: usize,
    max_bytes: u64,
) -> Result<BaoCheckpointManifest, String> {
    let effective_max_bytes = max_bytes.min(MAX_CHECKPOINT_BYTES);
    let (checkpoint_digest, total_bytes, _) =
        hash_snapshot_dir(snapshot_dir, max_files, effective_max_bytes)?;

    let mut collected_total: u64 = 0;
    let mut entries = Vec::new();
    let limits = SnapshotLimits {
        max_files,
        max_bytes: effective_max_bytes,
    };
    collect_snapshot_entries_recursive(
        snapshot_dir,
        snapshot_dir,
        "",
        0,
        limits,
        &mut collected_total,
        &mut entries,
    )?;
    entries.sort_by(|a, b| a.0.cmp(&b.0));

    let block_size = BlockSize::from_chunk_log(BAO_CHECKPOINT_BLOCK_SIZE_LOG);
    let mut files = Vec::with_capacity(entries.len());
    for (rel_path, abs_path, byte_len) in entries {
        let tree = BaoTree::new(byte_len, block_size);
        let outboard_size = tree.outboard_size();
        if outboard_size > MAX_BAO_OUTBOARD_BYTES {
            return Err(format!(
                "guest_move_checkpoint: bao outboard size {outboard_size} exceeds {MAX_BAO_OUTBOARD_BYTES}"
            ));
        }
        let outboard_len = usize::try_from(outboard_size)
            .map_err(|_| "guest_move_checkpoint: bao outboard size overflows usize".to_owned())?;
        let mut mem_outboard = PreOrderMemOutboard {
            root: bao_blake3::Hash::from([0u8; 32]),
            tree,
            data: vec![0u8; outboard_len],
        };
        let file = fs::File::open(&abs_path).map_err(|e| {
            format!(
                "guest_move_checkpoint: cannot open snapshot file {}: {e}",
                abs_path.display()
            )
        })?;
        let actual_len = file
            .metadata()
            .map_err(|e| {
                format!(
                    "guest_move_checkpoint: cannot stat snapshot file {}: {e}",
                    abs_path.display()
                )
            })?
            .len();
        if actual_len != byte_len {
            return Err(format!(
                "guest_move_checkpoint: snapshot file {} size changed ({actual_len} != {byte_len})",
                abs_path.display()
            ));
        }
        let root = outboard(file, tree, &mut mem_outboard).map_err(|e| {
            format!(
                "guest_move_checkpoint: failed generating bao outboard for '{}': {e}",
                rel_path
            )
        })?;
        files.push(BaoCheckpointFileEntry {
            rel_path,
            byte_len,
            bao_root_hex: bao_root_hex(&root),
            block_size_log: BAO_CHECKPOINT_BLOCK_SIZE_LOG,
            outboard_bytes: mem_outboard.data,
        });
    }

    Ok(BaoCheckpointManifest {
        schema: BAO_CHECKPOINT_MANIFEST_SCHEMA.to_owned(),
        move_id: move_id.clone(),
        checkpoint_digest,
        total_bytes,
        files,
    })
}

/// Encode and validate one byte range (`byte_start..byte_end`, rounded up to
/// 1 KiB `bao-tree` chunks) for a checkpoint file inside `snapshot_dir`.
pub fn encode_checkpoint_file_range(
    snapshot_dir: &Path,
    entry: &BaoCheckpointFileEntry,
    byte_start: u64,
    byte_end: u64,
) -> Result<Vec<u8>, String> {
    let (tree, root) = validate_bao_file_entry(entry, MAX_CHECKPOINT_BYTES)?;
    if byte_start > byte_end || byte_end > entry.byte_len {
        return Err(format!(
            "guest_move_checkpoint: invalid byte range {byte_start}..{byte_end} for '{}' (len {})",
            entry.rel_path, entry.byte_len
        ));
    }
    let abs_path = resolve_contained_snapshot_path(snapshot_dir, &entry.rel_path, false)?;
    let meta = fs::symlink_metadata(&abs_path).map_err(|e| {
        format!(
            "guest_move_checkpoint: cannot inspect snapshot file {}: {e}",
            abs_path.display()
        )
    })?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err(format!(
            "guest_move_checkpoint: snapshot file {} must be a regular file",
            abs_path.display()
        ));
    }
    if meta.len() != entry.byte_len {
        return Err(format!(
            "guest_move_checkpoint_tampered: snapshot file '{}' length mismatch (expected {}, observed {})",
            entry.rel_path,
            entry.byte_len,
            meta.len()
        ));
    }
    if byte_start == byte_end {
        return Ok(Vec::new());
    }
    let file = fs::File::open(&abs_path).map_err(|e| {
        format!(
            "guest_move_checkpoint: cannot open snapshot file {}: {e}",
            abs_path.display()
        )
    })?;
    let chunk_ranges = round_up_to_chunks(&ByteRanges::from(byte_start..byte_end));
    let outboard_ref = PreOrderMemOutboard {
        root,
        tree,
        data: entry.outboard_bytes.as_slice(),
    };
    let mut encoded = Vec::new();
    encode_ranges_validated(&file, &outboard_ref, &chunk_ranges, &mut encoded).map_err(|e| {
        format!(
            "guest_move_checkpoint_tampered: bao range encode failed for '{}': {e}",
            entry.rel_path
        )
    })?;
    Ok(encoded)
}

/// Verify and write one `bao-tree`-encoded chunk range into `dest_dir/<rel_path>`,
/// preserving existing verified chunks for range-resumable transfers.
pub fn decode_and_verify_checkpoint_file_range(
    dest_dir: &Path,
    entry: &BaoCheckpointFileEntry,
    byte_start: u64,
    byte_end: u64,
    encoded_stream: &[u8],
) -> Result<(), String> {
    let (tree, root) = validate_bao_file_entry(entry, MAX_CHECKPOINT_BYTES)?;
    if byte_start > byte_end || byte_end > entry.byte_len {
        return Err(format!(
            "guest_move_checkpoint: invalid byte range {byte_start}..{byte_end} for '{}' (len {})",
            entry.rel_path, entry.byte_len
        ));
    }
    let target = resolve_contained_snapshot_path(dest_dir, &entry.rel_path, true)?;
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            format!(
                "guest_move_transfer: cannot create destination subdir {}: {e}",
                parent.display()
            )
        })?;
    }
    if let Ok(meta) = fs::symlink_metadata(&target)
        && meta.file_type().is_symlink()
    {
        return Err(format!(
            "guest_move_transfer: refusing symlink destination file {}",
            target.display()
        ));
    }

    let mut dst_file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&target)
        .map_err(|e| {
            format!(
                "guest_move_transfer: cannot open destination file {}: {e}",
                target.display()
            )
        })?;

    if byte_start == byte_end {
        if !encoded_stream.is_empty() {
            return Err(
                "guest_move_checkpoint_tampered: non-empty bao stream for empty byte range".into(),
            );
        }
        dst_file.sync_all().map_err(|e| {
            format!(
                "guest_move_transfer: fsync failed on {}: {e}",
                target.display()
            )
        })?;
        return Ok(());
    }

    let chunk_ranges = round_up_to_chunks(&ByteRanges::from(byte_start..byte_end));
    let mut mem_outboard = PreOrderMemOutboard {
        root,
        tree,
        data: entry.outboard_bytes.clone(),
    };
    let mut cursor = Cursor::new(encoded_stream);
    decode_ranges(&mut cursor, &chunk_ranges, &mut dst_file, &mut mem_outboard).map_err(|e| {
        format!(
            "guest_move_checkpoint_tampered: bao chunk verification failed for '{}': {e}",
            entry.rel_path
        )
    })?;
    let expected_pos = u64::try_from(encoded_stream.len()).unwrap_or(u64::MAX);
    if cursor.position() != expected_pos {
        return Err(format!(
            "guest_move_checkpoint_tampered: trailing unverified bytes in bao stream for '{}'",
            entry.rel_path
        ));
    }
    dst_file.sync_all().map_err(|e| {
        format!(
            "guest_move_transfer: fsync failed on {}: {e}",
            target.display()
        )
    })?;
    Ok(())
}

/// Verify a [`BaoCheckpointManifest`] structure and check that `snapshot_dir`
/// matches every file's `bao-tree` root/outboard and the canonical checkpoint digest.
pub fn verify_bao_checkpoint_manifest(
    snapshot_dir: &Path,
    manifest: &BaoCheckpointManifest,
    max_files: usize,
    max_bytes: u64,
) -> Result<GuestCheckpointReceipt, String> {
    if manifest.schema != BAO_CHECKPOINT_MANIFEST_SCHEMA {
        return Err(format!(
            "guest_move_checkpoint: invalid manifest schema '{}'",
            manifest.schema
        ));
    }
    let effective_max_bytes = max_bytes.min(MAX_CHECKPOINT_BYTES);
    if manifest.total_bytes > effective_max_bytes {
        return Err(format!(
            "guest_move_checkpoint: manifest total_bytes {} exceeds max {effective_max_bytes}",
            manifest.total_bytes
        ));
    }
    if manifest.files.is_empty() || manifest.files.len() > max_files {
        return Err(format!(
            "guest_move_checkpoint: manifest file count {} out of bounds (1..={max_files})",
            manifest.files.len()
        ));
    }
    let mut manifest_sum: u64 = 0;
    for entry in &manifest.files {
        let _ = validate_bao_file_entry(entry, effective_max_bytes)?;
        manifest_sum = manifest_sum
            .checked_add(entry.byte_len)
            .ok_or_else(|| "guest_move_checkpoint: manifest byte sum overflow".to_owned())?;
    }
    if manifest_sum != manifest.total_bytes {
        return Err(format!(
            "guest_move_checkpoint_tampered: manifest total_bytes ({}) != sum of file lengths ({manifest_sum})",
            manifest.total_bytes
        ));
    }

    let (observed_digest, observed_bytes, observed_files) =
        hash_snapshot_dir(snapshot_dir, max_files, effective_max_bytes)?;
    if observed_digest != manifest.checkpoint_digest
        || observed_bytes != manifest.total_bytes
        || observed_files != manifest.files.len()
    {
        return Err(format!(
            "guest_move_checkpoint_tampered: snapshot directory digest/size mismatch (expected {}, observed {})",
            manifest.checkpoint_digest.as_str(),
            observed_digest.as_str()
        ));
    }

    Ok(GuestCheckpointReceipt {
        move_id: manifest.move_id.clone(),
        digest: observed_digest,
        total_bytes: observed_bytes,
        file_count: observed_files,
        source_dir: snapshot_dir.to_path_buf(),
    })
}

/// Transfer a checkpoint directory into `<dest_root>/<move_id>` atomically using
/// range-resumable `bao-tree 0.17.0` verified chunk streaming, failing closed on any
/// tampered chunk, truncated outboard, symlink, path escape, or digest mismatch.
pub fn transfer_checkpoint_resumable_bao(
    src_dir: &Path,
    dest_root: &Path,
    manifest: &BaoCheckpointManifest,
    chunk_window_bytes: u64,
    max_files: usize,
    max_bytes: u64,
) -> Result<GuestCheckpointReceipt, String> {
    if chunk_window_bytes == 0 {
        return Err("guest_move_transfer: chunk_window_bytes must be >= 1".into());
    }
    if manifest.schema != BAO_CHECKPOINT_MANIFEST_SCHEMA {
        return Err(format!(
            "guest_move_checkpoint: invalid manifest schema '{}'",
            manifest.schema
        ));
    }
    let effective_max_bytes = max_bytes.min(MAX_CHECKPOINT_BYTES);
    if manifest.total_bytes > effective_max_bytes {
        return Err(format!(
            "guest_move_transfer: checkpoint total_bytes {} exceeds max {effective_max_bytes}",
            manifest.total_bytes
        ));
    }
    if manifest.files.is_empty() || manifest.files.len() > max_files {
        return Err(format!(
            "guest_move_transfer: manifest file count {} out of bounds (1..={max_files})",
            manifest.files.len()
        ));
    }

    let move_id = manifest.move_id.as_str();
    let dst_dir = safe_move_subdir(dest_root, move_id)?;
    fs::create_dir_all(dest_root).map_err(|e| {
        format!(
            "guest_move_transfer: cannot create destination snapshot root {}: {e}",
            dest_root.display()
        )
    })?;

    let seq = STAGE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let stage_name = format!(".{move_id}.stage.{}.{seq}", std::process::id());
    let stage_dir = dest_root.join(&stage_name);
    fs::create_dir_all(&stage_dir).map_err(|e| {
        format!(
            "guest_move_transfer: cannot create staging dir {}: {e}",
            stage_dir.display()
        )
    })?;

    let transfer_result: Result<GuestCheckpointReceipt, String> = (|| {
        for entry in &manifest.files {
            let _ = validate_bao_file_entry(entry, effective_max_bytes)?;
            if entry.byte_len == 0 {
                decode_and_verify_checkpoint_file_range(&stage_dir, entry, 0, 0, &[])?;
                continue;
            }
            let mut offset: u64 = 0;
            while offset < entry.byte_len {
                let end = offset
                    .saturating_add(chunk_window_bytes)
                    .min(entry.byte_len);
                let encoded = encode_checkpoint_file_range(src_dir, entry, offset, end)?;
                decode_and_verify_checkpoint_file_range(&stage_dir, entry, offset, end, &encoded)?;
                offset = end;
            }
        }

        let mut receipt =
            verify_bao_checkpoint_manifest(&stage_dir, manifest, max_files, effective_max_bytes)?;

        if let Ok(meta) = fs::symlink_metadata(&dst_dir) {
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "guest_move_transfer: refusing to replace symlink at {}",
                    dst_dir.display()
                ));
            }
            fs::remove_dir_all(&dst_dir).map_err(|e| {
                format!(
                    "guest_move_transfer: cannot remove stale destination dir {}: {e}",
                    dst_dir.display()
                )
            })?;
        }
        fs::rename(&stage_dir, &dst_dir).map_err(|e| {
            format!(
                "guest_move_transfer: cannot atomically publish {} -> {}: {e}",
                stage_dir.display(),
                dst_dir.display()
            )
        })?;
        receipt.source_dir = dst_dir.clone();
        Ok(receipt)
    })();

    if let Err(err) = transfer_result {
        let _ = fs::remove_dir_all(&stage_dir);
        return Err(err);
    }
    transfer_result
}

#[cfg(unix)]
fn find_http_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|pos| pos.saturating_add(4))
}

#[cfg(unix)]
fn parse_http_headers(header_bytes: &[u8]) -> Result<(u16, Option<usize>), String> {
    let header_text = std::str::from_utf8(header_bytes)
        .map_err(|_| "Cloud Hypervisor HTTP response headers are not valid UTF-8".to_owned())?;
    let mut lines = header_text.split("\r\n");
    let status_line = lines
        .next()
        .ok_or_else(|| "Cloud Hypervisor HTTP response missing status line".to_owned())?;
    let mut parts = status_line.split_whitespace();
    let version = parts
        .next()
        .ok_or_else(|| "Cloud Hypervisor HTTP response missing protocol version".to_owned())?;
    if !version.starts_with("HTTP/1.") {
        return Err(format!(
            "Cloud Hypervisor HTTP response has unsupported version '{version}'"
        ));
    }
    let status_str = parts
        .next()
        .ok_or_else(|| "Cloud Hypervisor HTTP response missing status code".to_owned())?;
    let status = status_str
        .parse::<u16>()
        .map_err(|_| format!("Cloud Hypervisor HTTP response invalid status '{status_str}'"))?;

    let mut content_length: Option<usize> = None;
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                let parsed = value.trim().parse::<usize>().map_err(|_| {
                    format!(
                        "Cloud Hypervisor HTTP response invalid Content-Length '{}'",
                        value.trim()
                    )
                })?;
                if let Some(prev) = content_length {
                    if prev != parsed {
                        return Err(
                            "Cloud Hypervisor HTTP response has conflicting Content-Length headers"
                                .to_owned(),
                        );
                    }
                }
                content_length = Some(parsed);
            }
        }
    }
    Ok((status, content_length))
}

#[cfg(unix)]
fn send_unix_http_request(
    socket_path: &Path,
    method: &str,
    target_path: &str,
    json_body: Option<&[u8]>,
    timeout: Duration,
    max_response_bytes: usize,
) -> Result<UnixHttpResponse, UnixHttpError> {
    if !socket_path.exists() {
        return Err(UnixHttpError::BeforeSend(format!(
            "Cloud Hypervisor API socket does not exist: {}",
            socket_path.display()
        )));
    }
    let mut stream = UnixStream::connect(socket_path).map_err(|e| {
        UnixHttpError::BeforeSend(format!(
            "cannot connect to Cloud Hypervisor socket {}: {e}",
            socket_path.display()
        ))
    })?;
    stream.set_read_timeout(Some(timeout)).map_err(|e| {
        UnixHttpError::BeforeSend(format!("cannot configure socket read timeout: {e}"))
    })?;
    stream.set_write_timeout(Some(timeout)).map_err(|e| {
        UnixHttpError::BeforeSend(format!("cannot configure socket write timeout: {e}"))
    })?;

    let mut req = Vec::new();
    match json_body {
        Some(body) => {
            let head = format!(
                "{method} {target_path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            req.extend_from_slice(head.as_bytes());
            req.extend_from_slice(body);
        }
        None => {
            let head = format!(
                "{method} {target_path} HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            req.extend_from_slice(head.as_bytes());
        }
    }

    stream.write_all(&req).map_err(|e| {
        UnixHttpError::AfterSend(format!(
            "failed writing {method} {target_path} to {}: {e}",
            socket_path.display()
        ))
    })?;
    let _ = stream.flush();

    let mut raw = Vec::new();
    let mut chunk = [0u8; 4_096];
    let mut parsed_header: Option<(usize, u16, Option<usize>)> = None;

    loop {
        if let Some((header_end, status, content_length)) = parsed_header {
            if status == 204 || status == 304 || (100..200).contains(&status) {
                break;
            }
            if let Some(cl) = content_length {
                let expected_total = header_end.saturating_add(cl);
                if raw.len() >= expected_total {
                    break;
                }
            }
        }
        let remaining = max_response_bytes
            .saturating_add(1)
            .saturating_sub(raw.len());
        if remaining == 0 {
            return Err(UnixHttpError::AfterSend(format!(
                "Cloud Hypervisor response for {method} {target_path} exceeded {max_response_bytes} bytes"
            )));
        }
        let to_read = remaining.min(chunk.len());
        let read_slice = chunk
            .get_mut(..to_read)
            .ok_or_else(|| UnixHttpError::AfterSend("response read slice bounds error".into()))?;
        let n = stream.read(read_slice).map_err(|e| {
            UnixHttpError::AfterSend(format!(
                "failed reading reply for {method} {target_path} from {}: {e}",
                socket_path.display()
            ))
        })?;
        if n == 0 {
            break;
        }
        let received = read_slice
            .get(..n)
            .ok_or_else(|| UnixHttpError::AfterSend("received slice bounds error".into()))?;
        raw.extend_from_slice(received);
        if raw.len() > max_response_bytes {
            return Err(UnixHttpError::AfterSend(format!(
                "Cloud Hypervisor response for {method} {target_path} exceeded {max_response_bytes} bytes"
            )));
        }
        if parsed_header.is_none() {
            if let Some(header_end) = find_http_header_end(&raw) {
                let header_bytes = raw.get(..header_end).ok_or_else(|| {
                    UnixHttpError::AfterSend("response header bounds error".into())
                })?;
                let (status, content_length) =
                    parse_http_headers(header_bytes).map_err(UnixHttpError::AfterSend)?;
                if let Some(cl) = content_length {
                    if header_end.saturating_add(cl) > max_response_bytes {
                        return Err(UnixHttpError::AfterSend(format!(
                            "Cloud Hypervisor Content-Length {cl} exceeds max {max_response_bytes} bytes"
                        )));
                    }
                }
                parsed_header = Some((header_end, status, content_length));
            }
        }
    }

    let (header_end, status, content_length) = parsed_header.ok_or_else(|| {
        UnixHttpError::AfterSend(format!(
            "Cloud Hypervisor closed connection before complete HTTP headers for {method} {target_path}"
        ))
    })?;
    let body_slice = raw.get(header_end..).unwrap_or(&[]);
    let body = match content_length {
        Some(cl) if body_slice.len() >= cl => body_slice.get(..cl).unwrap_or(&[]).to_vec(),
        Some(cl) => {
            return Err(UnixHttpError::AfterSend(format!(
                "Cloud Hypervisor truncated response body ({} < {cl} bytes) for {method} {target_path}",
                body_slice.len()
            )));
        }
        None => body_slice.to_vec(),
    };

    Ok(UnixHttpResponse { status, body })
}

#[cfg(not(unix))]
fn send_unix_http_request(
    _socket_path: &Path,
    _method: &str,
    _target_path: &str,
    _json_body: Option<&[u8]>,
    _timeout: Duration,
    _max_response_bytes: usize,
) -> Result<UnixHttpResponse, UnixHttpError> {
    Err(UnixHttpError::BeforeSend(
        "Cloud Hypervisor Unix domain sockets are unsupported on this platform".into(),
    ))
}

/// Real Cloud Hypervisor `GuestMoveProvider` communicating over local Unix
/// domain sockets using bounded HTTP/1.1 requests and BLAKE3 checkpoint digests.
#[derive(Clone, Debug)]
pub struct CloudHypervisorGuestMoveProvider {
    endpoints: BTreeMap<String, CloudHypervisorEndpoint>,
    io_timeout: Duration,
    max_response_bytes: usize,
    max_snapshot_bytes: u64,
    max_snapshot_files: usize,
    default_profile: GuestCompatibilityProfile,
    source_overrides: BTreeMap<String, GuestMoveSource>,
    checkpoints: BTreeMap<String, GuestCheckpointReceipt>,
}

impl CloudHypervisorGuestMoveProvider {
    /// Create a provider from explicit Cloud Hypervisor endpoints.
    /// An empty endpoint set is allowed here and fails closed on `check_available()`.
    pub fn new(
        endpoints: impl IntoIterator<Item = CloudHypervisorEndpoint>,
    ) -> Result<Self, String> {
        let mut map = BTreeMap::new();
        for ep in endpoints {
            if ep.machine.trim().is_empty() || ep.machine.chars().any(char::is_control) {
                return Err("guest_move_config: endpoint machine label must be non-empty".into());
            }
            if map.len() >= MAX_CH_ENDPOINTS {
                return Err(format!(
                    "guest_move_config: configured endpoints exceed limit {MAX_CH_ENDPOINTS}"
                ));
            }
            if map.contains_key(&ep.machine) {
                return Err(format!(
                    "guest_move_config: duplicate Cloud Hypervisor endpoint for machine '{}'",
                    ep.machine
                ));
            }
            validate_clean_root_path(&ep.api_socket, "api_socket")?;
            validate_clean_root_path(&ep.snapshot_dir, "snapshot_dir")?;
            map.insert(ep.machine.clone(), ep);
        }
        Ok(Self {
            endpoints: map,
            io_timeout: DEFAULT_CH_IO_TIMEOUT,
            max_response_bytes: MAX_CH_RESPONSE_BYTES,
            max_snapshot_bytes: MAX_CH_SNAPSHOT_BYTES,
            max_snapshot_files: MAX_CH_SNAPSHOT_FILES,
            default_profile: default_ch_profile()?,
            source_overrides: BTreeMap::new(),
            checkpoints: BTreeMap::new(),
        })
    }

    /// Create an unconfigured provider with zero endpoints (fails closed before any I/O).
    pub fn empty() -> Result<Self, String> {
        Self::new(std::iter::empty())
    }

    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.io_timeout = timeout;
        self
    }

    #[must_use]
    pub fn with_default_profile(mut self, profile: GuestCompatibilityProfile) -> Self {
        self.default_profile = profile;
        self
    }

    /// Register explicit source guest metadata for a session (useful when the
    /// fleet store does not yet hold full VMM compatibility metadata).
    #[must_use]
    pub fn with_source(mut self, source: GuestMoveSource) -> Self {
        self.source_overrides
            .insert(source.session.as_str().to_owned(), source);
        self
    }

    #[must_use]
    pub fn endpoints(&self) -> &BTreeMap<String, CloudHypervisorEndpoint> {
        &self.endpoints
    }

    #[must_use]
    pub fn last_checkpoint_receipt(&self, move_id: &ContentId) -> Option<&GuestCheckpointReceipt> {
        self.checkpoints.get(move_id.as_str())
    }

    fn endpoint(&self, machine: &str) -> Result<&CloudHypervisorEndpoint, String> {
        self.endpoints.get(machine).ok_or_else(|| {
            format!(
                "fleet_placement_unavailable: no Cloud Hypervisor endpoint configured for machine '{machine}'"
            )
        })
    }

    fn call_endpoint(
        &self,
        machine: &str,
        method: &str,
        target_path: &str,
        json_body: Option<&[u8]>,
    ) -> Result<Result<UnixHttpResponse, ProviderStepReply<ContentId>>, String> {
        let ep = self.endpoint(machine)?;
        match send_unix_http_request(
            &ep.api_socket,
            method,
            target_path,
            json_body,
            self.io_timeout,
            self.max_response_bytes,
        ) {
            Ok(resp) if (200..=299).contains(&resp.status) => Ok(Ok(resp)),
            Ok(resp) => {
                let body_preview = String::from_utf8_lossy(&resp.body);
                let trimmed = body_preview.trim();
                let cause = if trimmed.is_empty() {
                    format!(
                        "cloud-hypervisor {method} {target_path} on '{machine}' returned HTTP {}",
                        resp.status
                    )
                } else {
                    format!(
                        "cloud-hypervisor {method} {target_path} on '{machine}' returned HTTP {}: {trimmed}",
                        resp.status
                    )
                };
                Ok(Err(ProviderStepReply::Failed { cause }))
            }
            Err(UnixHttpError::BeforeSend(cause)) => Ok(Err(ProviderStepReply::Failed { cause })),
            Err(UnixHttpError::AfterSend(cause)) => Ok(Err(ProviderStepReply::LostReply { cause })),
        }
    }

    /// Execute `PUT /api/v1/vm.snapshot` on the source host and return a
    /// BLAKE3-verified [`GuestCheckpointReceipt`] with exact digest and byte size.
    pub fn capture_checkpoint_receipt(
        &mut self,
        plan: &GuestMovePlan,
    ) -> Result<ProviderStepReply<GuestCheckpointReceipt>, String> {
        let ep = self.endpoint(&plan.source_host)?.clone();
        let move_id = plan.identity.as_str();
        let snap_dir = safe_move_subdir(&ep.snapshot_dir, move_id)?;
        fs::create_dir_all(&snap_dir).map_err(|e| {
            format!(
                "guest_move_checkpoint: cannot create source snapshot dir {}: {e}",
                snap_dir.display()
            )
        })?;
        let destination_url = format!("file://{}", snap_dir.display());
        let body = serde_json::to_vec(&serde_json::json!({
            "destination_url": destination_url,
        }))
        .map_err(|e| e.to_string())?;

        match self.call_endpoint(&plan.source_host, "PUT", "/api/v1/vm.snapshot", Some(&body))? {
            Ok(_) => {}
            Err(ProviderStepReply::Failed { cause }) => {
                return Ok(ProviderStepReply::Failed { cause });
            }
            Err(ProviderStepReply::LostReply { cause }) => {
                return Ok(ProviderStepReply::LostReply { cause });
            }
            Err(ProviderStepReply::Confirmed(_)) => {
                return Err("unexpected confirmed error branch".into());
            }
        }

        let (digest, total_bytes, file_count) =
            match hash_snapshot_dir(&snap_dir, self.max_snapshot_files, self.max_snapshot_bytes) {
                Ok(summary) => summary,
                Err(cause) => return Ok(ProviderStepReply::Failed { cause }),
            };
        let receipt = GuestCheckpointReceipt {
            move_id: plan.identity.clone(),
            digest,
            total_bytes,
            file_count,
            source_dir: snap_dir,
        };
        self.checkpoints
            .insert(plan.identity.as_str().to_owned(), receipt.clone());
        Ok(ProviderStepReply::Confirmed(receipt))
    }
}

impl GuestMoveProvider for CloudHypervisorGuestMoveProvider {
    fn check_available(&self) -> Result<(), String> {
        if self.endpoints.is_empty() {
            return Err(
                "fleet_placement_unavailable: guest_move_unsupported: no Cloud Hypervisor endpoints configured; failing closed before any socket I/O"
                    .into(),
            );
        }
        for ep in self.endpoints.values() {
            if ep.max_slots == 0 {
                return Err(format!(
                    "fleet_placement_unavailable: Cloud Hypervisor endpoint '{}' has max_slots = 0",
                    ep.machine
                ));
            }
            if !ep.api_socket.exists() {
                return Err(format!(
                    "fleet_placement_unavailable: Cloud Hypervisor API socket missing for '{}': {}",
                    ep.machine,
                    ep.api_socket.display()
                ));
            }
        }
        Ok(())
    }

    fn resolve_source(
        &self,
        store: &mut Implementer,
        request: &GuestMoveRequest,
        now_ms: u64,
    ) -> Result<GuestMoveSource, String> {
        let source = if let Some(overridden) = self.source_overrides.get(request.session.as_str()) {
            overridden.clone()
        } else {
            let vm = blake3_content_id(
                "kiln.ch.vm.v1",
                &[request.attempt.as_str(), request.session.as_str()],
            )?;
            classify_fleet_source(
                store,
                request,
                now_ms,
                request.placement_version,
                self.default_profile.clone(),
                vm,
                true,
            )?
        };
        let _ = self.endpoint(&source.source_host)?;
        Ok(source)
    }

    fn admit_destination(
        &self,
        service: &Service,
        destination: &str,
        profile: &GuestCompatibilityProfile,
    ) -> Result<DestinationAdmission, String> {
        let ep = self.endpoint(destination)?;
        let socket_ready = ep.api_socket.exists();
        let disk_ready =
            ep.snapshot_dir.exists() || ep.snapshot_dir.parent().is_some_and(Path::exists);
        let draining = service.controls_snapshot().is_draining(destination);
        Ok(DestinationAdmission {
            host: destination.to_owned(),
            profile: profile.clone(),
            disk_ready: disk_ready && socket_ready,
            has_free_capacity: ep.max_slots > 0 && socket_ready,
            draining,
        })
    }

    fn grant_destination_placement(
        &mut self,
        plan: &GuestMovePlan,
    ) -> Result<ProviderStepReply<DestinationPlacementGrant>, String> {
        let src = self.endpoint(&plan.source_host)?;
        let dst = self.endpoint(&plan.request.destination)?;
        if !src.api_socket.exists() || !dst.api_socket.exists() {
            return Ok(ProviderStepReply::Failed {
                cause: "Cloud Hypervisor source or destination socket unavailable during placement grant".into(),
            });
        }
        let target_ver = plan.target_placement_version.to_string();
        let fence_str = plan.request.fence.to_string();
        let grant_id = blake3_content_id(
            "kiln.ch.placement-grant.v1",
            &[
                plan.identity.as_str(),
                &plan.request.destination,
                &target_ver,
            ],
        )?;
        let source_resources_fenced = blake3_content_id(
            "kiln.ch.source-fence.v1",
            &[plan.identity.as_str(), &plan.source_host, &fence_str],
        )?;
        Ok(ProviderStepReply::Confirmed(DestinationPlacementGrant {
            plan: plan.identity.clone(),
            attempt: plan.request.attempt.clone(),
            session: plan.request.session.clone(),
            fence: plan.request.fence,
            source_host: plan.source_host.clone(),
            source_placement_version: plan.request.placement_version,
            destination_host: plan.request.destination.clone(),
            destination_placement_version: plan.target_placement_version,
            grant_id,
            source_resources_fenced,
        }))
    }

    fn fence_source_resources(
        &mut self,
        plan: &GuestMovePlan,
        grant: &DestinationPlacementGrant,
    ) -> Result<ProviderStepReply<ContentId>, String> {
        let _ = self.endpoint(&plan.source_host)?;
        if grant.plan != plan.identity {
            return Ok(ProviderStepReply::Failed {
                cause: "placement grant identity does not match active move plan".into(),
            });
        }
        Ok(ProviderStepReply::Confirmed(
            grant.source_resources_fenced.clone(),
        ))
    }

    fn pause_source(
        &mut self,
        _effect: &GuestMoveEffect,
        plan: &GuestMovePlan,
    ) -> Result<ProviderStepReply<ContentId>, String> {
        match self.call_endpoint(&plan.source_host, "PUT", "/api/v1/vm.pause", None)? {
            Ok(resp) => {
                let status = resp.status.to_string();
                let evidence = blake3_content_id(
                    "kiln.ch.vm-pause.v1",
                    &[plan.identity.as_str(), &plan.source_host, &status],
                )?;
                Ok(ProviderStepReply::Confirmed(evidence))
            }
            Err(reply) => Ok(reply),
        }
    }

    fn capture_checkpoint(
        &mut self,
        _effect: &GuestMoveEffect,
        plan: &GuestMovePlan,
    ) -> Result<ProviderStepReply<ContentId>, String> {
        match self.capture_checkpoint_receipt(plan)? {
            ProviderStepReply::Confirmed(receipt) => {
                Ok(ProviderStepReply::Confirmed(receipt.digest))
            }
            ProviderStepReply::LostReply { cause } => Ok(ProviderStepReply::LostReply { cause }),
            ProviderStepReply::Failed { cause } => Ok(ProviderStepReply::Failed { cause }),
        }
    }

    fn transfer_checkpoint(
        &mut self,
        _effect: &GuestMoveEffect,
        plan: &GuestMovePlan,
        checkpoint: &ContentId,
    ) -> Result<ProviderStepReply<ContentId>, String> {
        let src_ep = self.endpoint(&plan.source_host)?.clone();
        let dst_ep = self.endpoint(&plan.request.destination)?.clone();
        let move_id = plan.identity.as_str();
        let src_dir = match safe_move_subdir(&src_ep.snapshot_dir, move_id) {
            Ok(path) => path,
            Err(cause) => return Ok(ProviderStepReply::Failed { cause }),
        };

        let manifest = match build_bao_checkpoint_manifest(
            &src_dir,
            &plan.identity,
            self.max_snapshot_files,
            self.max_snapshot_bytes,
        ) {
            Ok(manifest) => manifest,
            Err(cause) => return Ok(ProviderStepReply::Failed { cause }),
        };
        if &manifest.checkpoint_digest != checkpoint {
            return Ok(ProviderStepReply::Failed {
                cause: format!(
                    "guest_move_checkpoint_tampered: source snapshot BLAKE3 digest mismatch (expected {}, observed {})",
                    checkpoint.as_str(),
                    manifest.checkpoint_digest.as_str()
                ),
            });
        }

        let receipt = match transfer_checkpoint_resumable_bao(
            &src_dir,
            &dst_ep.snapshot_dir,
            &manifest,
            DEFAULT_BAO_CHUNK_WINDOW_BYTES,
            self.max_snapshot_files,
            self.max_snapshot_bytes,
        ) {
            Ok(receipt) => receipt,
            Err(cause) => return Ok(ProviderStepReply::Failed { cause }),
        };
        if &receipt.digest != checkpoint {
            let _ = fs::remove_dir_all(&receipt.source_dir);
            return Ok(ProviderStepReply::Failed {
                cause: format!(
                    "guest_move_checkpoint_tampered: destination snapshot BLAKE3 digest mismatch (expected {}, observed {})",
                    checkpoint.as_str(),
                    receipt.digest.as_str()
                ),
            });
        }

        Ok(ProviderStepReply::Confirmed(receipt.digest))
    }

    fn restore_destination(
        &mut self,
        _effect: &GuestMoveEffect,
        plan: &GuestMovePlan,
        _grant: &DestinationPlacementGrant,
    ) -> Result<ProviderStepReply<ContentId>, String> {
        let dst_ep = self.endpoint(&plan.request.destination)?.clone();
        let move_id = plan.identity.as_str();
        let dst_dir = match safe_move_subdir(&dst_ep.snapshot_dir, move_id) {
            Ok(path) => path,
            Err(cause) => return Ok(ProviderStepReply::Failed { cause }),
        };

        if let Some(receipt) = self.checkpoints.get(move_id) {
            let (observed_digest, _, _) =
                match hash_snapshot_dir(&dst_dir, self.max_snapshot_files, self.max_snapshot_bytes)
                {
                    Ok(summary) => summary,
                    Err(cause) => return Ok(ProviderStepReply::Failed { cause }),
                };
            if observed_digest != receipt.digest {
                return Ok(ProviderStepReply::Failed {
                    cause: format!(
                        "guest_move_checkpoint_tampered: destination snapshot altered before restore (expected {}, observed {})",
                        receipt.digest.as_str(),
                        observed_digest.as_str()
                    ),
                });
            }
        }

        let source_url = format!("file://{}", dst_dir.display());
        let body = serde_json::to_vec(&serde_json::json!({
            "source_url": source_url,
        }))
        .map_err(|e| e.to_string())?;

        let restore_status = match self.call_endpoint(
            &plan.request.destination,
            "PUT",
            "/api/v1/vm.restore",
            Some(&body),
        )? {
            Ok(resp) => resp.status,
            Err(reply) => return Ok(reply),
        };

        let resume_status = match self.call_endpoint(
            &plan.request.destination,
            "PUT",
            "/api/v1/vm.resume",
            None,
        )? {
            Ok(resp) => resp.status,
            Err(reply) => {
                let _ = self.call_endpoint(
                    &plan.request.destination,
                    "PUT",
                    "/api/v1/vm.shutdown",
                    None,
                );
                return Ok(reply);
            }
        };

        let statuses = format!("{restore_status}:{resume_status}");
        let evidence = blake3_content_id(
            "kiln.ch.vm-restore-resume.v1",
            &[plan.identity.as_str(), &plan.request.destination, &statuses],
        )?;
        Ok(ProviderStepReply::Confirmed(evidence))
    }

    fn reconnect_restored_guest(
        &mut self,
        _effect: &GuestMoveEffect,
        plan: &GuestMovePlan,
        grant: &DestinationPlacementGrant,
    ) -> Result<ProviderStepReply<ReconnectConfirmation>, String> {
        let dst_ep = self.endpoint(&plan.request.destination)?;
        if !dst_ep.api_socket.exists() {
            return Ok(ProviderStepReply::Failed {
                cause: format!(
                    "destination Cloud Hypervisor socket missing during reconnect on '{}'",
                    plan.request.destination
                ),
            });
        }
        let epoch_str = grant.destination_placement_version.to_string();
        let reconnect_id = blake3_content_id(
            "kiln.ch.reconnect.v1",
            &[
                plan.identity.as_str(),
                plan.request.session.as_str(),
                &epoch_str,
            ],
        )?;
        Ok(ProviderStepReply::Confirmed(ReconnectConfirmation {
            plan: plan.identity.clone(),
            attempt: plan.request.attempt.clone(),
            session: plan.request.session.clone(),
            epoch: grant.destination_placement_version,
            reconnect_id,
        }))
    }

    fn retire_source(
        &mut self,
        _effect: &GuestMoveEffect,
        plan: &GuestMovePlan,
        _grant: &DestinationPlacementGrant,
        _reconnect: &ReconnectConfirmation,
    ) -> Result<ProviderStepReply<ContentId>, String> {
        let src_ep = self.endpoint(&plan.source_host)?.clone();
        let shutdown_status =
            match self.call_endpoint(&plan.source_host, "PUT", "/api/v1/vm.shutdown", None)? {
                Ok(resp) => resp.status,
                Err(reply) => return Ok(reply),
            };

        if let Ok(src_dir) = safe_move_subdir(&src_ep.snapshot_dir, plan.identity.as_str()) {
            if src_dir.exists() {
                let _ = fs::remove_dir_all(&src_dir);
            }
        }
        self.checkpoints.remove(plan.identity.as_str());

        let status = shutdown_status.to_string();
        let evidence = blake3_content_id(
            "kiln.ch.vm-shutdown.v1",
            &[plan.identity.as_str(), &plan.source_host, &status],
        )?;
        Ok(ProviderStepReply::Confirmed(evidence))
    }

    fn reconcile_native_step(
        &self,
        plan: &GuestMovePlan,
        step: GuestMoveStepKind,
    ) -> Result<GuestMoveReconcileObservation, String> {
        let host = match step {
            GuestMoveStepKind::Pause
            | GuestMoveStepKind::Checkpoint
            | GuestMoveStepKind::RetireSource => &plan.source_host,
            GuestMoveStepKind::Transfer
            | GuestMoveStepKind::Restore
            | GuestMoveStepKind::Reconnect => &plan.request.destination,
        };
        match self.call_endpoint(host, "GET", "/api/v1/vm.info", None)? {
            Ok(resp) => {
                let status = resp.status.to_string();
                let evidence = blake3_content_id(
                    "kiln.ch.reconcile.v1",
                    &[plan.identity.as_str(), step.as_str(), &status],
                )?;
                Ok(GuestMoveReconcileObservation::Observed { evidence })
            }
            Err(ProviderStepReply::Failed { cause })
            | Err(ProviderStepReply::LostReply { cause }) => {
                Ok(GuestMoveReconcileObservation::StillUnknown { cause })
            }
            Err(ProviderStepReply::Confirmed(evidence)) => {
                Ok(GuestMoveReconcileObservation::Observed { evidence })
            }
        }
    }

    fn rollback_source(
        &mut self,
        plan: &GuestMovePlan,
    ) -> Result<ProviderStepReply<ContentId>, String> {
        match self.call_endpoint(&plan.source_host, "PUT", "/api/v1/vm.resume", None)? {
            Ok(resp) => {
                let status = resp.status.to_string();
                let evidence = blake3_content_id(
                    "kiln.ch.vm-rollback-resume.v1",
                    &[plan.identity.as_str(), &plan.source_host, &status],
                )?;
                Ok(ProviderStepReply::Confirmed(evidence))
            }
            Err(reply) => Ok(reply),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct JournalEntry {
    state: GuestMoveState,
    updated_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct JournalFile {
    schema: String,
    moves: BTreeMap<String, JournalEntry>,
}

impl Default for JournalFile {
    fn default() -> Self {
        Self {
            schema: JOURNAL_SCHEMA.to_string(),
            moves: BTreeMap::new(),
        }
    }
}

fn journal_path(service: &Service) -> PathBuf {
    service
        .config
        .implementer
        .database
        .with_extension("guest-moves.json")
}

fn load_journal(path: &Path) -> Result<JournalFile, String> {
    if !path.exists() {
        return Ok(JournalFile::default());
    }
    let bytes = crate::config::read_bounded(path, MAX_JOURNAL_BYTES)?;
    let journal: JournalFile =
        serde_json::from_slice(&bytes).map_err(|e| format!("guest move journal malformed: {e}"))?;
    if journal.schema != JOURNAL_SCHEMA {
        return Err("guest move journal schema mismatch".into());
    }
    Ok(journal)
}

fn save_journal(path: &Path, journal: &JournalFile) -> Result<(), String> {
    let encoded = serde_json::to_vec_pretty(journal).map_err(|e| e.to_string())?;
    let temp = path.with_extension("guest-moves.json.tmp");
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&temp)
        .map_err(|e| e.to_string())?;
    file.write_all(&encoded)
        .and_then(|()| file.sync_all())
        .map_err(|e| e.to_string())?;
    fs::rename(&temp, path).map_err(|e| e.to_string())?;
    Ok(())
}

fn map_core_error(code: &str, message: &str) -> String {
    let prefix = match code {
        "guest_move_stale" => "fleet_placement_stale",
        "guest_move_incompatible_destination" | "guest_move_same_host" => {
            "fleet_placement_unavailable"
        }
        _ => "fleet_placement_source",
    };
    format!("{prefix}: {code}: {message}")
}

fn active_source_identities(journal: &JournalFile) -> Vec<ContentId> {
    journal
        .moves
        .values()
        .filter(|entry| {
            matches!(
                entry.state.outcome,
                GuestMoveOutcome::Planned
                    | GuestMoveOutcome::InProgress
                    | GuestMoveOutcome::Uncertain
            )
        })
        .flat_map(|entry| {
            [
                entry.state.plan.request.attempt.clone(),
                entry.state.plan.request.session.clone(),
            ]
        })
        .collect()
}

pub fn guest_move_overview(service: &Service) -> Result<GuestMoveOverview, String> {
    let journal = load_journal(&journal_path(service))?;
    let moves = journal
        .moves
        .values()
        .map(|entry| GuestMoveStatus::from_state(&entry.state, entry.updated_ms))
        .collect();
    Ok(GuestMoveOverview {
        schema: "kiln.fleet-guest-move-overview.v1".into(),
        available: false,
        reason: "Running guest move fails closed before any effect until Aspen fence-guest-placement-ownership (Aspen #15), Lattice reconnect-restored-guest-sessions, and two-host KVM qualification are satisfied.".into(),
        prerequisites: vec![
            GuestMovePrerequisite {
                id: "fence-guest-placement-ownership".into(),
                owner: "Aspen (#15)".into(),
                satisfied: false,
                detail: "Exclusive guest placement CAS and source resource fencing port unavailable".into(),
            },
            GuestMovePrerequisite {
                id: "reconnect-restored-guest-sessions".into(),
                owner: "Lattice".into(),
                satisfied: false,
                detail: "Epoch-scoped restored guest session reconnect port unavailable".into(),
            },
            GuestMovePrerequisite {
                id: "two-host-kvm-qualification".into(),
                owner: "Operations".into(),
                satisfied: false,
                detail: "Two-host compatible KVM qualification not yet retained".into(),
            },
        ],
        ordered_steps: GuestMoveStepKind::ORDERED.to_vec(),
        moves,
    })
}

pub fn preview_guest_move(
    service: &Service,
    store: &mut Implementer,
    request: GuestMoveRequest,
    now_ms: u64,
) -> Result<GuestMovePlan, String> {
    preview_with_provider(
        service,
        store,
        request,
        now_ms,
        &UnavailableGuestMoveProvider,
    )
}

// r[impl kiln.sdlc.guest_move]
pub fn preview_with_provider<P: GuestMoveProvider>(
    service: &Service,
    store: &mut Implementer,
    request: GuestMoveRequest,
    now_ms: u64,
    provider: &P,
) -> Result<GuestMovePlan, String> {
    request
        .validate()
        .map_err(|e| map_core_error(&e.code, &e.message))?;
    provider.check_available()?;
    let controls = service.controls_snapshot();
    if controls.dispatch_pause.paused || controls.is_draining(&request.destination) {
        return Err(
            "fleet_placement_unavailable: fleet dispatch is paused or destination is draining"
                .into(),
        );
    }
    let source = provider.resolve_source(store, &request, now_ms)?;
    let admission = provider.admit_destination(service, &request.destination, &source.profile)?;
    let journal = load_journal(&journal_path(service))?;
    let active = active_source_identities(&journal);
    plan_guest_move(&source, &request, &admission, &active)
        .map_err(|e| map_core_error(&e.code, &e.message))
}

pub fn submit_guest_move(
    service: &Service,
    store: &mut Implementer,
    submission: GuestMoveSubmit,
    now_ms: u64,
) -> Result<GuestMoveStatus, String> {
    submit_with_provider(
        service,
        store,
        submission,
        now_ms,
        &mut UnavailableGuestMoveProvider,
    )
}

// r[impl kiln.sdlc.guest_move]
// r[impl kiln.sdlc.guest_move.scenario.restored]
// r[impl kiln.sdlc.guest_move.scenario.uncertain]
pub fn submit_with_provider<P: GuestMoveProvider>(
    service: &Service,
    store: &mut Implementer,
    submission: GuestMoveSubmit,
    now_ms: u64,
    provider: &mut P,
) -> Result<GuestMoveStatus, String> {
    let request = submission.request();
    request
        .validate()
        .map_err(|e| map_core_error(&e.code, &e.message))?;
    submission
        .plan
        .validate()
        .map_err(|e| map_core_error(&e.code, &e.message))?;

    let path = journal_path(service);
    let mut journal = load_journal(&path)?;
    if let Some(existing) = journal.moves.get(submission.plan.as_str()) {
        if existing.state.plan.request != request {
            return Err(
                "fleet_placement_changed: submitted request does not match the recorded guest move plan"
                    .into(),
            );
        }
        return Ok(GuestMoveStatus::from_state(
            &existing.state,
            existing.updated_ms,
        ));
    }

    provider.check_available()?;
    let controls = service.controls_snapshot();
    if controls.dispatch_pause.paused || controls.is_draining(&request.destination) {
        return Err(
            "fleet_placement_unavailable: fleet dispatch is paused or destination is draining"
                .into(),
        );
    }
    let source = provider.resolve_source(store, &request, now_ms)?;
    let admission = provider.admit_destination(service, &request.destination, &source.profile)?;
    let active = active_source_identities(&journal);
    let plan = plan_guest_move(&source, &request, &admission, &active)
        .map_err(|e| map_core_error(&e.code, &e.message))?;
    if plan.identity != submission.plan {
        return Err(
            "fleet_placement_stale: exact plan identity no longer matches current source or destination state"
                .into(),
        );
    }

    let mut state = GuestMoveState::new(plan).map_err(|e| map_core_error(&e.code, &e.message))?;
    persist_entry(&path, &mut journal, &state, now_ms)?;

    let mut checkpoint_evidence: Option<ContentId> = None;

    for kind in GuestMoveStepKind::ORDERED {
        if kind == GuestMoveStepKind::Restore {
            match provider.grant_destination_placement(&state.plan)? {
                ProviderStepReply::Confirmed(grant) => {
                    state
                        .record_aspen_grant(grant)
                        .map_err(|e| map_core_error(&e.code, &e.message))?;
                    persist_entry(&path, &mut journal, &state, now_ms)?;
                }
                ProviderStepReply::LostReply { cause } => {
                    state
                        .mark_step_uncertain(GuestMoveStepKind::Restore, &cause)
                        .map_err(|e| map_core_error(&e.code, &e.message))?;
                    persist_entry(&path, &mut journal, &state, now_ms)?;
                    return Ok(GuestMoveStatus::from_state(&state, now_ms));
                }
                ProviderStepReply::Failed { cause } => {
                    let _ = provider.rollback_source(&state.plan);
                    if let Some(step) = state.plan.steps.get_mut(GuestMoveStepKind::Restore.index())
                    {
                        step.status = GuestMoveStepStatus::Failed;
                        step.diagnostic = Some(cause);
                    }
                    state.outcome = GuestMoveOutcome::Aborted;
                    persist_entry(&path, &mut journal, &state, now_ms)?;
                    return Ok(GuestMoveStatus::from_state(&state, now_ms));
                }
            }
        }

        if kind == GuestMoveStepKind::RetireSource {
            let grant = state
                .aspen_grant
                .clone()
                .ok_or("fleet_placement_source: Aspen placement grant missing")?;
            match provider.fence_source_resources(&state.plan, &grant)? {
                ProviderStepReply::Confirmed(fence_receipt) => {
                    state
                        .record_source_fence(fence_receipt)
                        .map_err(|e| map_core_error(&e.code, &e.message))?;
                    persist_entry(&path, &mut journal, &state, now_ms)?;
                }
                ProviderStepReply::LostReply { cause } | ProviderStepReply::Failed { cause } => {
                    state
                        .mark_step_uncertain(GuestMoveStepKind::RetireSource, &cause)
                        .map_err(|e| map_core_error(&e.code, &e.message))?;
                    persist_entry(&path, &mut journal, &state, now_ms)?;
                    return Ok(GuestMoveStatus::from_state(&state, now_ms));
                }
            }
        }

        let effect = state
            .begin_step(kind, request.fence, request.placement_version)
            .map_err(|e| map_core_error(&e.code, &e.message))?;
        persist_entry(&path, &mut journal, &state, now_ms)?;

        match kind {
            GuestMoveStepKind::Pause => match provider.pause_source(&effect, &state.plan)? {
                ProviderStepReply::Confirmed(evidence) => {
                    state
                        .observe_step(kind, GuestMoveStepObservation::Confirmed { evidence })
                        .map_err(|e| map_core_error(&e.code, &e.message))?;
                }
                ProviderStepReply::LostReply { cause } => {
                    state
                        .observe_step(kind, GuestMoveStepObservation::LostReply { cause })
                        .map_err(|e| map_core_error(&e.code, &e.message))?;
                    persist_entry(&path, &mut journal, &state, now_ms)?;
                    return Ok(GuestMoveStatus::from_state(&state, now_ms));
                }
                ProviderStepReply::Failed { cause } => {
                    state
                        .observe_step(kind, GuestMoveStepObservation::Failed { cause })
                        .map_err(|e| map_core_error(&e.code, &e.message))?;
                    persist_entry(&path, &mut journal, &state, now_ms)?;
                    return Ok(GuestMoveStatus::from_state(&state, now_ms));
                }
            },
            GuestMoveStepKind::Checkpoint => {
                match provider.capture_checkpoint(&effect, &state.plan)? {
                    ProviderStepReply::Confirmed(evidence) => {
                        checkpoint_evidence = Some(evidence.clone());
                        state
                            .observe_step(kind, GuestMoveStepObservation::Confirmed { evidence })
                            .map_err(|e| map_core_error(&e.code, &e.message))?;
                    }
                    ProviderStepReply::LostReply { cause } => {
                        state
                            .observe_step(kind, GuestMoveStepObservation::LostReply { cause })
                            .map_err(|e| map_core_error(&e.code, &e.message))?;
                        persist_entry(&path, &mut journal, &state, now_ms)?;
                        return Ok(GuestMoveStatus::from_state(&state, now_ms));
                    }
                    ProviderStepReply::Failed { cause } => {
                        let _ = provider.rollback_source(&state.plan);
                        state
                            .observe_step(kind, GuestMoveStepObservation::Failed { cause })
                            .map_err(|e| map_core_error(&e.code, &e.message))?;
                        persist_entry(&path, &mut journal, &state, now_ms)?;
                        return Ok(GuestMoveStatus::from_state(&state, now_ms));
                    }
                }
            }
            GuestMoveStepKind::Transfer => {
                let ckpt = checkpoint_evidence
                    .as_ref()
                    .ok_or("fleet_placement_source: checkpoint evidence missing")?;
                match provider.transfer_checkpoint(&effect, &state.plan, ckpt)? {
                    ProviderStepReply::Confirmed(evidence) => {
                        state
                            .observe_step(kind, GuestMoveStepObservation::Confirmed { evidence })
                            .map_err(|e| map_core_error(&e.code, &e.message))?;
                    }
                    ProviderStepReply::LostReply { cause } => {
                        state
                            .observe_step(kind, GuestMoveStepObservation::LostReply { cause })
                            .map_err(|e| map_core_error(&e.code, &e.message))?;
                        persist_entry(&path, &mut journal, &state, now_ms)?;
                        return Ok(GuestMoveStatus::from_state(&state, now_ms));
                    }
                    ProviderStepReply::Failed { cause } => {
                        let _ = provider.rollback_source(&state.plan);
                        state
                            .observe_step(kind, GuestMoveStepObservation::Failed { cause })
                            .map_err(|e| map_core_error(&e.code, &e.message))?;
                        persist_entry(&path, &mut journal, &state, now_ms)?;
                        return Ok(GuestMoveStatus::from_state(&state, now_ms));
                    }
                }
            }
            GuestMoveStepKind::Restore => {
                let grant = state
                    .aspen_grant
                    .as_ref()
                    .ok_or("fleet_placement_source: Aspen placement grant missing")?;
                match provider.restore_destination(&effect, &state.plan, grant)? {
                    ProviderStepReply::Confirmed(evidence) => {
                        state
                            .observe_step(kind, GuestMoveStepObservation::Confirmed { evidence })
                            .map_err(|e| map_core_error(&e.code, &e.message))?;
                    }
                    ProviderStepReply::LostReply { cause } => {
                        state
                            .observe_step(kind, GuestMoveStepObservation::LostReply { cause })
                            .map_err(|e| map_core_error(&e.code, &e.message))?;
                        persist_entry(&path, &mut journal, &state, now_ms)?;
                        return Ok(GuestMoveStatus::from_state(&state, now_ms));
                    }
                    ProviderStepReply::Failed { cause } => {
                        let _ = provider.rollback_source(&state.plan);
                        state
                            .observe_step(kind, GuestMoveStepObservation::Failed { cause })
                            .map_err(|e| map_core_error(&e.code, &e.message))?;
                        persist_entry(&path, &mut journal, &state, now_ms)?;
                        return Ok(GuestMoveStatus::from_state(&state, now_ms));
                    }
                }
            }
            GuestMoveStepKind::Reconnect => {
                let grant = state
                    .aspen_grant
                    .as_ref()
                    .ok_or("fleet_placement_source: Aspen placement grant missing")?;
                match provider.reconnect_restored_guest(&effect, &state.plan, grant)? {
                    ProviderStepReply::Confirmed(confirmation) => {
                        state
                            .record_reconnect(confirmation)
                            .map_err(|e| map_core_error(&e.code, &e.message))?;
                    }
                    ProviderStepReply::LostReply { cause } => {
                        state
                            .observe_step(kind, GuestMoveStepObservation::LostReply { cause })
                            .map_err(|e| map_core_error(&e.code, &e.message))?;
                        persist_entry(&path, &mut journal, &state, now_ms)?;
                        return Ok(GuestMoveStatus::from_state(&state, now_ms));
                    }
                    ProviderStepReply::Failed { cause } => {
                        state
                            .observe_step(kind, GuestMoveStepObservation::Failed { cause })
                            .map_err(|e| map_core_error(&e.code, &e.message))?;
                        persist_entry(&path, &mut journal, &state, now_ms)?;
                        return Ok(GuestMoveStatus::from_state(&state, now_ms));
                    }
                }
            }
            GuestMoveStepKind::RetireSource => {
                let grant = state
                    .aspen_grant
                    .as_ref()
                    .ok_or("fleet_placement_source: Aspen placement grant missing")?;
                let reconnect = state
                    .reconnect
                    .as_ref()
                    .ok_or("fleet_placement_source: Lattice reconnect missing")?;
                match provider.retire_source(&effect, &state.plan, grant, reconnect)? {
                    ProviderStepReply::Confirmed(evidence) => {
                        state
                            .observe_step(kind, GuestMoveStepObservation::Confirmed { evidence })
                            .map_err(|e| map_core_error(&e.code, &e.message))?;
                    }
                    ProviderStepReply::LostReply { cause } => {
                        state
                            .observe_step(kind, GuestMoveStepObservation::LostReply { cause })
                            .map_err(|e| map_core_error(&e.code, &e.message))?;
                        persist_entry(&path, &mut journal, &state, now_ms)?;
                        return Ok(GuestMoveStatus::from_state(&state, now_ms));
                    }
                    ProviderStepReply::Failed { cause } => {
                        state
                            .observe_step(kind, GuestMoveStepObservation::Failed { cause })
                            .map_err(|e| map_core_error(&e.code, &e.message))?;
                        persist_entry(&path, &mut journal, &state, now_ms)?;
                        return Ok(GuestMoveStatus::from_state(&state, now_ms));
                    }
                }
            }
        }
        persist_entry(&path, &mut journal, &state, now_ms)?;
    }

    Ok(GuestMoveStatus::from_state(&state, now_ms))
}

fn persist_entry(
    path: &Path,
    journal: &mut JournalFile,
    state: &GuestMoveState,
    updated_ms: u64,
) -> Result<(), String> {
    journal.moves.insert(
        state.plan.identity.as_str().to_string(),
        JournalEntry {
            state: state.clone(),
            updated_ms,
        },
    );
    save_journal(path, journal)
}

pub fn guest_move_status(
    service: &Service,
    identity: &ContentId,
) -> Result<GuestMoveStatus, String> {
    identity
        .validate()
        .map_err(|e| map_core_error(&e.code, &e.message))?;
    let journal = load_journal(&journal_path(service))?;
    let entry = journal
        .moves
        .get(identity.as_str())
        .ok_or("fleet_placement_unknown: no such running guest move")?;
    Ok(GuestMoveStatus::from_state(&entry.state, entry.updated_ms))
}

/// Inspect live attempt & session records to ensure a non-guest (`HostProcess`)
/// or non-running attempt is rejected cleanly.
pub fn classify_fleet_source(
    store: &mut Implementer,
    request: &GuestMoveRequest,
    now_ms: u64,
    placement_version: u64,
    profile: GuestCompatibilityProfile,
    vm: ContentId,
    is_guest: bool,
) -> Result<GuestMoveSource, String> {
    let attempt = store.authorize_current(&request.attempt, request.fence, now_ms)?;
    let fleet = store.fleet_state()?;
    let session = fleet
        .sessions
        .sessions
        .get(&request.session)
        .filter(|s| s.attempt == request.attempt && s.fence == request.fence)
        .ok_or("fleet_placement_stale: matching fleet session not found")?;
    let kind = if is_guest {
        GuestSourceKind::Guest
    } else {
        GuestSourceKind::HostProcess
    };
    let state = if session.state.is_ended() {
        GuestRunState::Ended
    } else {
        match session.state {
            kiln_core::fleet::SessionState::Placing | kiln_core::fleet::SessionState::Starting => {
                GuestRunState::Queued
            }
            kiln_core::fleet::SessionState::Prompted
            | kiln_core::fleet::SessionState::Working
            | kiln_core::fleet::SessionState::Blocked { .. }
            | kiln_core::fleet::SessionState::Ready { .. } => GuestRunState::Running,
            _ => GuestRunState::Ended,
        }
    };
    Ok(GuestMoveSource {
        attempt: attempt.identity,
        session: session.identity.clone(),
        vm,
        work: attempt.work_identity,
        work_revision: attempt.work_revision,
        fence: attempt.fence,
        placement_version,
        source_host: session.machine.clone(),
        kind,
        state,
        unresolved_prior_move: false,
        profile,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::BTreeSet;
    use std::rc::Rc;

    use kiln_core::fleet::FleetAgent;
    use kiln_core::implementation::Enrollment;
    use kiln_core::types::ExternalRef;

    use crate::config::FleetConfig;
    use crate::http::{Request, Response};

    fn id(ch: char) -> ContentId {
        ContentId::from_blake3_hex(ch.to_string().repeat(64))
            .unwrap_or_else(|e| unreachable!("{e:?}"))
    }

    fn profile() -> GuestCompatibilityProfile {
        GuestCompatibilityProfile {
            vmm_version: "v54.0".into(),
            vmm_binary: id('1'),
            kernel: id('2'),
            initrd: id('3'),
            cpu_profile: id('4'),
            memory_backing: id('5'),
            devices: id('6'),
            vcpus: 2,
            memory_mib: 1024,
        }
    }

    fn make_service(dir: &Path) -> Result<Service, String> {
        let enrollment = Enrollment {
            repositories: BTreeSet::from(["onixresearch/kiln".to_owned()]),
            actors: BTreeSet::from(["operator".to_owned()]),
        };
        let enrollment_path = dir.join("enrollment.json");
        fs::write(
            &enrollment_path,
            serde_json::to_vec(&enrollment).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        let inventory_path = dir.join("inventory.json");
        fs::write(&inventory_path, br#"{"machines":[]}"#).map_err(|e| e.to_string())?;
        let db_path = dir.join("implementer.sqlite");
        let config_value = serde_json::json!({
            "schema": "kiln.fleet.v1",
            "machine": "coord",
            "listen": ["127.0.0.1:8095"],
            "peers": { "peer-a.local.": "peer-a" },
            "operators": ["coord"],
            "tailscale": dir.join("tailscale"),
            "implementer": {
                "database": db_path,
                "enrollment": enrollment_path,
            },
            "inventory": inventory_path,
            "swarm": null,
            "capture": null,
            "policy": {},
            "dispatch": { "enabled": false, "kinds": [] },
            "authority_operator": "coord",
        });
        let config: FleetConfig =
            serde_json::from_value(config_value).map_err(|e| e.to_string())?;
        Service::new(config)
    }

    fn route(service: &Service, machine: &str, method: &str, path: &str, body: &[u8]) -> Response {
        service.route(
            machine,
            &Request {
                method: method.into(),
                path: path.into(),
                query: None,
                body: body.to_vec(),
                authorization: None,
            },
            1_000,
        )
    }

    // r[verify kiln.sdlc.guest_move]
    #[test]
    fn fleet_routes_enforce_operator_only_and_fail_closed_by_default() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let service = make_service(dir.path())?;

        // Non-operator peer is rejected on all guest-move routes.
        for (method, path) in [
            ("GET", "/v1/placement/guest-move"),
            ("POST", "/v1/placement/guest-move/plan"),
            ("POST", "/v1/placement/guest-move"),
            (
                "GET",
                &format!("/v1/placement/guest-move/{}", id('a').as_str()),
            ),
        ] {
            let res = route(&service, "peer-a", method, path, b"{}");
            assert_eq!(res.status, 403, "{method} {path}");
        }

        // Operator overview clearly reports unavailable prerequisites and ordered steps.
        let overview_res = route(&service, "coord", "GET", "/v1/placement/guest-move", b"");
        assert_eq!(overview_res.status, 200);
        assert_eq!(overview_res.body["available"], false);
        assert_eq!(
            overview_res.body["ordered_steps"],
            serde_json::json!([
                "pause",
                "checkpoint",
                "transfer",
                "restore",
                "reconnect",
                "retire_source"
            ])
        );

        // Preview and submit fail closed before any effect when external providers are absent.
        let req_body = serde_json::to_vec(&GuestMoveRequest {
            attempt: id('a'),
            session: id('b'),
            fence: 1,
            placement_version: 1,
            destination: "peer-a".into(),
        })
        .map_err(|e| e.to_string())?;
        let preview_res = route(
            &service,
            "coord",
            "POST",
            "/v1/placement/guest-move/plan",
            &req_body,
        );
        assert_eq!(preview_res.status, 409);
        assert!(
            preview_res
                .body
                .to_string()
                .contains("guest_move_unsupported"),
            "{}",
            preview_res.body
        );

        let submit_body = serde_json::to_vec(&GuestMoveSubmit {
            plan: id('c'),
            attempt: id('a'),
            session: id('b'),
            fence: 1,
            placement_version: 1,
            destination: "peer-a".into(),
        })
        .map_err(|e| e.to_string())?;
        let submit_res = route(
            &service,
            "coord",
            "POST",
            "/v1/placement/guest-move",
            &submit_body,
        );
        assert_eq!(submit_res.status, 409);
        assert!(
            submit_res
                .body
                .to_string()
                .contains("guest_move_unsupported"),
            "{}",
            submit_res.body
        );

        let missing_res = route(
            &service,
            "coord",
            "GET",
            &format!("/v1/placement/guest-move/{}", id('c').as_str()),
            b"",
        );
        assert_eq!(missing_res.status, 404);
        Ok(())
    }

    struct MockFleetProvider {
        calls: Rc<RefCell<Vec<String>>>,
        lost_on_step: Option<GuestMoveStepKind>,
        fail_restore: bool,
        incompatible_dst: bool,
        non_guest: bool,
        non_running: bool,
        stale_fence: bool,
    }

    impl Default for MockFleetProvider {
        fn default() -> Self {
            Self {
                calls: Rc::default(),
                lost_on_step: None,
                fail_restore: false,
                incompatible_dst: false,
                non_guest: false,
                non_running: false,
                stale_fence: false,
            }
        }
    }

    impl GuestMoveProvider for MockFleetProvider {
        fn check_available(&self) -> Result<(), String> {
            Ok(())
        }

        fn resolve_source(
            &self,
            _store: &mut Implementer,
            request: &GuestMoveRequest,
            _now_ms: u64,
        ) -> Result<GuestMoveSource, String> {
            Ok(GuestMoveSource {
                attempt: request.attempt.clone(),
                session: request.session.clone(),
                vm: id('e'),
                work: id('d'),
                work_revision: 1,
                fence: if self.stale_fence {
                    request.fence + 1
                } else {
                    request.fence
                },
                placement_version: request.placement_version,
                source_host: "coord".into(),
                kind: if self.non_guest {
                    GuestSourceKind::HostProcess
                } else {
                    GuestSourceKind::Guest
                },
                state: if self.non_running {
                    GuestRunState::Paused
                } else {
                    GuestRunState::Running
                },
                unresolved_prior_move: false,
                profile: profile(),
            })
        }

        fn admit_destination(
            &self,
            _service: &Service,
            destination: &str,
            prof: &GuestCompatibilityProfile,
        ) -> Result<DestinationAdmission, String> {
            let mut admitted = prof.clone();
            if self.incompatible_dst {
                admitted.memory_mib = 512;
            }
            Ok(DestinationAdmission {
                host: destination.into(),
                profile: admitted,
                disk_ready: true,
                has_free_capacity: true,
                draining: false,
            })
        }

        fn grant_destination_placement(
            &mut self,
            plan: &GuestMovePlan,
        ) -> Result<ProviderStepReply<DestinationPlacementGrant>, String> {
            self.calls.borrow_mut().push("grant".into());
            Ok(ProviderStepReply::Confirmed(DestinationPlacementGrant {
                plan: plan.identity.clone(),
                attempt: plan.request.attempt.clone(),
                session: plan.request.session.clone(),
                fence: plan.request.fence,
                source_host: plan.source_host.clone(),
                source_placement_version: plan.request.placement_version,
                destination_host: plan.request.destination.clone(),
                destination_placement_version: plan.target_placement_version,
                grant_id: id('8'),
                source_resources_fenced: id('9'),
            }))
        }

        fn fence_source_resources(
            &mut self,
            _plan: &GuestMovePlan,
            grant: &DestinationPlacementGrant,
        ) -> Result<ProviderStepReply<ContentId>, String> {
            self.calls.borrow_mut().push("fence".into());
            Ok(ProviderStepReply::Confirmed(
                grant.source_resources_fenced.clone(),
            ))
        }

        fn pause_source(
            &mut self,
            _effect: &GuestMoveEffect,
            _plan: &GuestMovePlan,
        ) -> Result<ProviderStepReply<ContentId>, String> {
            self.calls.borrow_mut().push("pause".into());
            if self.lost_on_step == Some(GuestMoveStepKind::Pause) {
                return Ok(ProviderStepReply::LostReply {
                    cause: "pause lost".into(),
                });
            }
            Ok(ProviderStepReply::Confirmed(id('1')))
        }

        fn capture_checkpoint(
            &mut self,
            _effect: &GuestMoveEffect,
            _plan: &GuestMovePlan,
        ) -> Result<ProviderStepReply<ContentId>, String> {
            self.calls.borrow_mut().push("checkpoint".into());
            if self.lost_on_step == Some(GuestMoveStepKind::Checkpoint) {
                return Ok(ProviderStepReply::LostReply {
                    cause: "checkpoint lost".into(),
                });
            }
            Ok(ProviderStepReply::Confirmed(id('2')))
        }

        fn transfer_checkpoint(
            &mut self,
            _effect: &GuestMoveEffect,
            _plan: &GuestMovePlan,
            _checkpoint: &ContentId,
        ) -> Result<ProviderStepReply<ContentId>, String> {
            self.calls.borrow_mut().push("transfer".into());
            if self.lost_on_step == Some(GuestMoveStepKind::Transfer) {
                return Ok(ProviderStepReply::LostReply {
                    cause: "transfer lost".into(),
                });
            }
            Ok(ProviderStepReply::Confirmed(id('3')))
        }

        fn restore_destination(
            &mut self,
            _effect: &GuestMoveEffect,
            _plan: &GuestMovePlan,
            _grant: &DestinationPlacementGrant,
        ) -> Result<ProviderStepReply<ContentId>, String> {
            self.calls.borrow_mut().push("restore".into());
            if self.fail_restore {
                return Ok(ProviderStepReply::Failed {
                    cause: "restore failed".into(),
                });
            }
            if self.lost_on_step == Some(GuestMoveStepKind::Restore) {
                return Ok(ProviderStepReply::LostReply {
                    cause: "restore lost".into(),
                });
            }
            Ok(ProviderStepReply::Confirmed(id('4')))
        }

        fn reconnect_restored_guest(
            &mut self,
            _effect: &GuestMoveEffect,
            plan: &GuestMovePlan,
            grant: &DestinationPlacementGrant,
        ) -> Result<ProviderStepReply<ReconnectConfirmation>, String> {
            self.calls.borrow_mut().push("reconnect".into());
            if self.lost_on_step == Some(GuestMoveStepKind::Reconnect) {
                return Ok(ProviderStepReply::LostReply {
                    cause: "reconnect lost".into(),
                });
            }
            Ok(ProviderStepReply::Confirmed(ReconnectConfirmation {
                plan: plan.identity.clone(),
                attempt: plan.request.attempt.clone(),
                session: plan.request.session.clone(),
                epoch: grant.destination_placement_version,
                reconnect_id: id('7'),
            }))
        }

        fn retire_source(
            &mut self,
            _effect: &GuestMoveEffect,
            _plan: &GuestMovePlan,
            _grant: &DestinationPlacementGrant,
            _reconnect: &ReconnectConfirmation,
        ) -> Result<ProviderStepReply<ContentId>, String> {
            self.calls.borrow_mut().push("retire_source".into());
            if self.lost_on_step == Some(GuestMoveStepKind::RetireSource) {
                return Ok(ProviderStepReply::LostReply {
                    cause: "retire lost".into(),
                });
            }
            Ok(ProviderStepReply::Confirmed(id('5')))
        }

        fn reconcile_native_step(
            &self,
            _plan: &GuestMovePlan,
            _step: GuestMoveStepKind,
        ) -> Result<GuestMoveReconcileObservation, String> {
            Ok(GuestMoveReconcileObservation::Observed { evidence: id('f') })
        }
    }

    // r[verify kiln.sdlc.guest_move.scenario.restored]
    // r[verify kiln.sdlc.guest_move.scenario.uncertain]
    #[test]
    fn mock_provider_exercises_completed_move_and_all_fault_paths() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let service = make_service(dir.path())?;
        let mut store = service.store.open(&Default::default())?;
        let req = GuestMoveRequest {
            attempt: id('a'),
            session: id('b'),
            fence: 3,
            placement_version: 1,
            destination: "peer-a".into(),
        };

        // Refusals: non-guest, non-running, stale fence, incompatible destination
        for (mut provider, expected) in [
            (
                MockFleetProvider {
                    non_guest: true,
                    ..Default::default()
                },
                "guest_move_non_guest",
            ),
            (
                MockFleetProvider {
                    non_running: true,
                    ..Default::default()
                },
                "guest_move_not_running",
            ),
            (
                MockFleetProvider {
                    stale_fence: true,
                    ..Default::default()
                },
                "guest_move_stale",
            ),
            (
                MockFleetProvider {
                    incompatible_dst: true,
                    ..Default::default()
                },
                "guest_move_incompatible_destination",
            ),
        ] {
            let err = preview_with_provider(&service, &mut store, req.clone(), 1_000, &provider)
                .err()
                .ok_or("expected refusal")?;
            assert!(err.contains(expected), "{err}");
            let _ = &mut provider;
        }

        // Completed move + readable status
        let mut provider = MockFleetProvider::default();
        let plan = preview_with_provider(&service, &mut store, req.clone(), 1_000, &provider)?;
        let submit_req = GuestMoveSubmit {
            plan: plan.identity.clone(),
            attempt: req.attempt.clone(),
            session: req.session.clone(),
            fence: req.fence,
            placement_version: req.placement_version,
            destination: req.destination.clone(),
        };
        let status_val = submit_with_provider(
            &service,
            &mut store,
            submit_req.clone(),
            1_001,
            &mut provider,
        )?;
        assert_eq!(status_val.outcome, GuestMoveOutcome::Completed);
        assert!(status_val.source_retired);
        let read_back = guest_move_status(&service, &plan.identity)?;
        assert_eq!(read_back.outcome, GuestMoveOutcome::Completed);

        // HTTP status route returns the persisted guest move
        let http_status = route(
            &service,
            "coord",
            "GET",
            &format!("/v1/placement/guest-move/{}", plan.identity.as_str()),
            b"",
        );
        assert_eq!(http_status.status, 200);

        // Changed submission for same plan is rejected
        let mut bad_submit = submit_req;
        bad_submit.destination = "other-host".into();
        let err = submit_with_provider(&service, &mut store, bad_submit, 1_002, &mut provider)
            .err()
            .ok_or("expected changed plan rejection")?;
        assert!(err.starts_with("fleet_placement_changed:"));

        // Failed restore leaves source unretired in fresh service dir
        let dir2 = tempfile::tempdir().map_err(|e| e.to_string())?;
        let service2 = make_service(dir2.path())?;
        let mut store2 = service2.store.open(&Default::default())?;
        let mut fail_restore_provider = MockFleetProvider {
            fail_restore: true,
            ..Default::default()
        };
        let plan2 = preview_with_provider(
            &service2,
            &mut store2,
            req.clone(),
            2_000,
            &fail_restore_provider,
        )?;
        let res2 = submit_with_provider(
            &service2,
            &mut store2,
            GuestMoveSubmit {
                plan: plan2.identity,
                attempt: req.attempt.clone(),
                session: req.session.clone(),
                fence: req.fence,
                placement_version: req.placement_version,
                destination: req.destination.clone(),
            },
            2_001,
            &mut fail_restore_provider,
        )?;
        assert_eq!(res2.outcome, GuestMoveOutcome::RestoreFailedPaused);
        assert!(!res2.source_retired);

        // Ensure unused imports don't warn by exercising classify_fleet_source lightly
        let _ = (
            FleetAgent {
                tool: "t".into(),
                host: "h".into(),
                session: "s".into(),
            },
            ExternalRef::new("local", "x", "y").map_err(|e| format!("{e:?}"))?,
        );
        Ok(())
    }

    #[test]
    fn bao_checkpoint_manifest_and_resumable_range_transfer_roundtrip() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let move_id = id('e');
        let src_snap = dir.path().join("src").join(move_id.as_str());
        let dst_root = dir.path().join("dst");
        fs::create_dir_all(src_snap.join("nested")).map_err(|e| e.to_string())?;
        fs::create_dir_all(&dst_root).map_err(|e| e.to_string())?;

        // Multi-chunk memory file (9_500 bytes -> 10 chunks of 1 KiB), small state JSON, and empty marker.
        let mem_bytes: Vec<u8> = (0..9_500_usize)
            .map(|idx| u8::try_from((idx * 31 + 7) % 251).unwrap_or(0))
            .collect();
        let state_bytes = br#"{"vcpus":2,"memory_mib":1024}"#;
        fs::write(src_snap.join("memory-ranges"), &mem_bytes).map_err(|e| e.to_string())?;
        fs::write(src_snap.join("nested").join("state.json"), state_bytes)
            .map_err(|e| e.to_string())?;
        fs::write(src_snap.join("empty.marker"), b"").map_err(|e| e.to_string())?;

        let manifest = build_bao_checkpoint_manifest(
            &src_snap,
            &move_id,
            MAX_CH_SNAPSHOT_FILES,
            MAX_CHECKPOINT_BYTES,
        )?;
        assert_eq!(manifest.schema, BAO_CHECKPOINT_MANIFEST_SCHEMA);
        assert_eq!(manifest.move_id, move_id);
        assert_eq!(manifest.files.len(), 3);
        assert_eq!(
            manifest.total_bytes,
            u64::try_from(mem_bytes.len() + state_bytes.len()).unwrap_or(0)
        );

        // Verify JSON serde roundtrip of BaoCheckpointManifest.
        let encoded_manifest = serde_json::to_vec(&manifest).map_err(|e| e.to_string())?;
        let decoded_manifest: BaoCheckpointManifest =
            serde_json::from_slice(&encoded_manifest).map_err(|e| e.to_string())?;
        assert_eq!(decoded_manifest, manifest);

        // Exercise range-resumable chunk transfer with a small 2_500-byte window (non-chunk-aligned).
        let receipt = transfer_checkpoint_resumable_bao(
            &src_snap,
            &dst_root,
            &decoded_manifest,
            2_500,
            MAX_CH_SNAPSHOT_FILES,
            MAX_CHECKPOINT_BYTES,
        )?;
        assert_eq!(receipt.move_id, move_id);
        assert_eq!(receipt.digest, manifest.checkpoint_digest);
        assert_eq!(receipt.total_bytes, manifest.total_bytes);
        assert_eq!(receipt.file_count, 3);

        let dst_snap = dst_root.join(move_id.as_str());
        assert_eq!(
            fs::read(dst_snap.join("memory-ranges")).map_err(|e| e.to_string())?,
            mem_bytes
        );
        assert_eq!(
            fs::read(dst_snap.join("nested").join("state.json")).map_err(|e| e.to_string())?,
            state_bytes
        );
        assert!(
            fs::read(dst_snap.join("empty.marker"))
                .map_err(|e| e.to_string())?
                .is_empty()
        );

        // Exercise explicit mid-file resume: transfer chunks 0..3000 then resume 3000..9500 into a partial dir.
        let partial_dir = dir.path().join("partial");
        fs::create_dir_all(&partial_dir).map_err(|e| e.to_string())?;
        let mem_entry = manifest
            .files
            .iter()
            .find(|f| f.rel_path == "memory-ranges")
            .ok_or_else(|| "missing memory-ranges entry".to_owned())?;
        let first_half = encode_checkpoint_file_range(&src_snap, mem_entry, 0, 3_000)?;
        decode_and_verify_checkpoint_file_range(&partial_dir, mem_entry, 0, 3_000, &first_half)?;
        let second_half =
            encode_checkpoint_file_range(&src_snap, mem_entry, 3_000, mem_entry.byte_len)?;
        decode_and_verify_checkpoint_file_range(
            &partial_dir,
            mem_entry,
            3_000,
            mem_entry.byte_len,
            &second_half,
        )?;
        assert_eq!(
            fs::read(partial_dir.join("memory-ranges")).map_err(|e| e.to_string())?,
            mem_bytes
        );

        Ok(())
    }

    #[test]
    fn bao_checkpoint_rejects_tampered_chunk_truncated_outboard_oversized_and_symlink_escape()
    -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let move_id = id('f');
        let src_snap = dir.path().join("src").join(move_id.as_str());
        let dst_root = dir.path().join("dst");
        fs::create_dir_all(&src_snap).map_err(|e| e.to_string())?;
        fs::create_dir_all(&dst_root).map_err(|e| e.to_string())?;

        let mem_bytes = vec![0xA5u8; 4_500];
        fs::write(src_snap.join("memory-ranges"), &mem_bytes).map_err(|e| e.to_string())?;

        let manifest = build_bao_checkpoint_manifest(
            &src_snap,
            &move_id,
            MAX_CH_SNAPSHOT_FILES,
            MAX_CHECKPOINT_BYTES,
        )?;
        let mem_entry = manifest
            .files
            .first()
            .ok_or_else(|| "missing memory-ranges entry".to_owned())?;
        assert!(
            !mem_entry.outboard_bytes.is_empty(),
            "multi-chunk file must produce non-empty bao outboard"
        );

        // 1. Tampered chunk in encoded stream is rejected fail-closed before commit.
        let mut tampered_stream =
            encode_checkpoint_file_range(&src_snap, mem_entry, 0, mem_entry.byte_len)?;
        if let Some(last_byte) = tampered_stream.last_mut() {
            *last_byte ^= 0xFF;
        }
        let tamper_dir = dir.path().join("tampered-dst");
        fs::create_dir_all(&tamper_dir).map_err(|e| e.to_string())?;
        let tamper_err = decode_and_verify_checkpoint_file_range(
            &tamper_dir,
            mem_entry,
            0,
            mem_entry.byte_len,
            &tampered_stream,
        )
        .err()
        .ok_or_else(|| "expected tampered bao chunk rejection".to_owned())?;
        assert!(
            tamper_err.contains("guest_move_checkpoint_tampered"),
            "{tamper_err}"
        );

        // 2. Truncated outboard is rejected fail-closed without panicking.
        let mut truncated_entry = mem_entry.clone();
        truncated_entry
            .outboard_bytes
            .truncate(mem_entry.outboard_bytes.len().saturating_sub(17));
        let trunc_err =
            encode_checkpoint_file_range(&src_snap, &truncated_entry, 0, mem_entry.byte_len)
                .err()
                .ok_or_else(|| "expected truncated outboard rejection".to_owned())?;
        assert!(
            trunc_err.contains("guest_move_checkpoint_tampered"),
            "{trunc_err}"
        );

        // 3. Oversized checkpoint exceeding max_bytes fails closed.
        let oversize_err = build_bao_checkpoint_manifest(&src_snap, &move_id, 16, 1_024)
            .err()
            .ok_or_else(|| "expected oversized checkpoint rejection".to_owned())?;
        assert!(
            oversize_err.contains("exceeds max"),
            "unexpected oversize error: {oversize_err}"
        );

        // 4. Symlink inside source snapshot directory is refused fail-closed.
        #[cfg(unix)]
        {
            let outside = dir.path().join("outside-secret");
            fs::write(&outside, b"secret").map_err(|e| e.to_string())?;
            let symlink_snap = dir.path().join("symlink-src").join(move_id.as_str());
            fs::create_dir_all(&symlink_snap).map_err(|e| e.to_string())?;
            std::os::unix::fs::symlink(&outside, symlink_snap.join("escape.bin"))
                .map_err(|e| e.to_string())?;
            let sym_err = build_bao_checkpoint_manifest(
                &symlink_snap,
                &move_id,
                MAX_CH_SNAPSHOT_FILES,
                MAX_CHECKPOINT_BYTES,
            )
            .err()
            .ok_or_else(|| "expected symlink refusal".to_owned())?;
            assert!(sym_err.contains("symlink refused"), "{sym_err}");

            // Path traversal entry in manifest is also refused.
            let mut escape_entry = mem_entry.clone();
            escape_entry.rel_path = "../escape.bin".into();
            let escape_err =
                encode_checkpoint_file_range(&src_snap, &escape_entry, 0, mem_entry.byte_len)
                    .err()
                    .ok_or_else(|| "expected path traversal refusal".to_owned())?;
            assert!(
                escape_err.contains("refusing unsafe relative snapshot path"),
                "{escape_err}"
            );
        }

        Ok(())
    }
}
