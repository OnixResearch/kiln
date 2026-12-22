//! Live Iroh ALPN P2P builder-pool transport, framed bi-stream RPC,
//! pluggable NAR build executors (`NixStoreBuildExecutor` and deterministic in-memory
//! test executor), and fail-closed `QuorumBuildCoordinator`.
//!
//! Builds directly on:
//! - [`crate::nat_dialer`] (`ResilientPeerDialer`, `relay_only_endpoint_addr`,
//!   `DeviceEnrollmentRegistry`)
//! - [`kiln_fleet_core::p2p_builder_pool`] (`LendingCapSpec`, `EquivocationQuarantine`,
//!   `PoolCreditLedger`, `QuorumCheckVerdict`)

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::future::Future;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::pin::Pin;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use iroh::endpoint::{Connection, RecvStream, SendStream, presets};
use iroh::protocol::{AcceptError, ProtocolHandler, Router};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMap, RelayMode, RelayUrl, SecretKey};
use iroh_util::access_limit::AccessLimit;
use kiln_fleet_core::p2p_builder_pool::{
    EquivocationQuarantine, LendingCapError, LendingCapSpec, PoolCreditLedger, QuorumCheckVerdict,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Mutex, Notify, Semaphore};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::timeout;

use onix_fleet_wire_core::hex::{blake3_hash_hex, decode_hex_32_lower, hex_nibble_lower};

use crate::framed_wire::{FramedWireError, read_bounded_json_frame, write_framed_json};
use crate::memo_archive::load_mantle_cas_peers_manifest;
use crate::nat_dialer::{
    DEVICE_LINK_CODE_TTL_SECS, DeviceEnrollmentRegistry, DeviceLinkCode, DialerError,
    LinkCodeError, ResilientPeerDialer, relay_only_endpoint_addr,
};

/// Dedicated Iroh ALPN for the Wave 15 zero-trust P2P builder-pool RPC protocol.
pub const P2P_BUILDER_POOL_ALPN: &[u8] = b"kiln/p2p-builder-pool/1";

/// Length-prefix header size in bytes (big-endian `u32`).
pub const P2P_POOL_FRAME_HEADER_BYTES: usize = 4;

/// Default maximum framed RPC payload size (16 MiB).
pub const DEFAULT_MAX_P2P_POOL_FRAME_BYTES: usize = 16 * 1024 * 1024;

/// Default RPC deadline per framed bi-stream exchange.
pub const DEFAULT_P2P_POOL_RPC_TIMEOUT: Duration = Duration::from_secs(30);

/// Default maximum concurrent RPC streams accepted per pool server.
pub const DEFAULT_MAX_CONCURRENT_POOL_STREAMS: usize = 32;

/// Default maximum concurrent local Unix domain socket connections accepted by the daemon.
const MAX_CONCURRENT_UNIX_SOCKET_CONNS: usize = 32;

/// Strict owner-only mode for the local daemon Unix domain socket.
const DAEMON_UNIX_SOCKET_MODE: u32 = 0o600;

/// Default wall-clock timeout for a single local build subprocess (`nix-store` / `mantle`).
const DEFAULT_BUILD_SUBPROCESS_TIMEOUT: Duration = Duration::from_secs(120);

/// Maximum stderr bytes captured from a build subprocess.
const MAX_BUILD_STDERR_BYTES: usize = 64 * 1024;

/// Maximum stdout bytes captured from control subprocesses (`--import`, `--realise`, `mantle --json`).
const MAX_BUILD_CONTROL_STDOUT_BYTES: usize = 1024 * 1024;

/// Maximum failed `EnrollRedeem` attempts allowed per peer within `ENROLL_RATE_WINDOW_SECS`.
const MAX_ENROLL_FAILED_ATTEMPTS: u32 = 5;

/// Sliding window in seconds for per-peer `EnrollRedeem` failure rate limiting.
const ENROLL_RATE_WINDOW_SECS: u64 = 60;

/// Maximum distinct peer entries tracked in the enrollment rate-limit table.
const MAX_ENROLL_RATE_ENTRIES: usize = 1024;

/// Minimum distinct-owner builders required for fail-closed quorum admission.
pub const MIN_QUORUM_DISTINCT_OWNERS: usize = 2;

/// Canonical schema identifier for remote Bao CAS build dispatch manifests over Iroh QUIC.
pub const BAO_BUILD_MANIFEST_SCHEMA: &str = "kiln.liquid.bao-build-manifest.v1";

/// Canonical schema identifier for remote Bao CAS build output receipts over Iroh QUIC.
pub const BAO_BUILD_RECEIPT_SCHEMA: &str = "kiln.liquid.bao-build-receipt.v1";

/// Maximum input entries carried in one [`BaoBuildDispatchManifest`].
pub const MAX_BAO_MANIFEST_INPUTS: usize = 1_024;

/// Maximum output entries carried in one [`BaoBuildOutputManifest`].
pub const MAX_BAO_MANIFEST_OUTPUTS: usize = 256;

/// Maximum aggregate inline blob payload carried alongside a Bao CAS build manifest (8 MiB).
pub const MAX_BAO_INLINE_PAYLOAD_BYTES: usize = 8 * 1_024 * 1_024;

/// Canonical Bao chunk group granularity (1 KiB) for BLAKE3 outboard Merkle commitment.
pub const BAO_CHUNK_BYTES: usize = 1_024;

const BAO_INPUT_MANIFEST_DOMAIN: &str = "kiln.liquid.bao-build-manifest-digest.v1";
const BAO_OUTPUT_MANIFEST_DOMAIN: &str = "kiln.liquid.bao-build-receipt-digest.v1";
const BAO_OUTBOARD_CHUNK_DOMAIN: &str = "kiln.liquid.bao-outboard-1k.v1";
const MAX_BAO_PATH_BYTES: usize = 1_024;
const MAX_BAO_RECIPE_REF_BYTES: usize = 512;
const MAX_BAO_ACTOR_ID_BYTES: usize = 256;

fn update_len_prefixed(hasher: &mut blake3::Hasher, bytes: &[u8]) {
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    hasher.update(&len.to_le_bytes());
    hasher.update(bytes);
}

fn validate_bao_actor_id(field: &str, value: &str) -> Result<(), P2pPoolError> {
    if value.trim().is_empty()
        || value.len() > MAX_BAO_ACTOR_ID_BYTES
        || value.chars().any(char::is_control)
    {
        return Err(P2pPoolError::InvalidResponse(format!(
            "receipt {field} must be non-empty, <= {MAX_BAO_ACTOR_ID_BYTES} bytes, and free of control characters"
        )));
    }
    Ok(())
}

/// Compile unit ecosystem carried over [`P2P_BUILDER_POOL_ALPN`] without SSH `nix copy`.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BaoBuildUnitKind {
    Cargo,
    Mantle,
    Nix,
}

impl BaoBuildUnitKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cargo => "cargo",
            Self::Mantle => "mantle",
            Self::Nix => "nix",
        }
    }
}

/// Content-addressed Bao CAS entry describing one input or output artifact digest.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BaoCasEntry {
    pub logical_path: String,
    pub blake3_digest: String,
    pub bao_outboard_blake3: String,
    pub byte_len: u64,
}

/// Canonical remote build dispatch manifest carrying Bao CAS input digests over Iroh P2P QUIC.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BaoBuildDispatchManifest {
    pub schema: String,
    pub unit_id: String,
    pub unit_kind: BaoBuildUnitKind,
    pub target_triple: String,
    pub recipe_ref: String,
    pub input_entries: Vec<BaoCasEntry>,
    pub manifest_digest: String,
}

impl BaoBuildDispatchManifest {
    /// Construct and sign-by-digest a canonical [`BaoBuildDispatchManifest`].
    pub fn new(
        unit_id: impl Into<String>,
        unit_kind: BaoBuildUnitKind,
        target_triple: impl Into<String>,
        recipe_ref: impl Into<String>,
        mut input_entries: Vec<BaoCasEntry>,
    ) -> Result<Self, P2pPoolError> {
        let unit_id = unit_id.into();
        let target_triple = target_triple.into();
        let recipe_ref = recipe_ref.into();
        input_entries.sort_by(|a, b| a.logical_path.cmp(&b.logical_path));
        let mut manifest = Self {
            schema: BAO_BUILD_MANIFEST_SCHEMA.to_owned(),
            unit_id,
            unit_kind,
            target_triple,
            recipe_ref,
            input_entries,
            manifest_digest: String::new(),
        };
        manifest.manifest_digest = manifest.compute_digest();
        manifest.validate()?;
        Ok(manifest)
    }

    /// Deterministically compute the domain-separated BLAKE3 digest of this manifest.
    #[must_use]
    pub fn compute_digest(&self) -> String {
        let mut hasher = blake3::Hasher::new();
        update_len_prefixed(&mut hasher, BAO_INPUT_MANIFEST_DOMAIN.as_bytes());
        update_len_prefixed(&mut hasher, self.schema.as_bytes());
        update_len_prefixed(&mut hasher, self.unit_id.as_bytes());
        update_len_prefixed(&mut hasher, self.unit_kind.as_str().as_bytes());
        update_len_prefixed(&mut hasher, self.target_triple.as_bytes());
        update_len_prefixed(&mut hasher, self.recipe_ref.as_bytes());
        let count = u64::try_from(self.input_entries.len()).unwrap_or(u64::MAX);
        hasher.update(&count.to_le_bytes());
        for entry in &self.input_entries {
            hash_bao_cas_entry(&mut hasher, entry);
        }
        hasher.finalize().to_hex().to_string()
    }

    /// Fail-closed validation of schema, target triple, bounds, entry paths/digests, and
    /// `manifest_digest` integrity.
    pub fn validate(&self) -> Result<(), P2pPoolError> {
        if self.schema != BAO_BUILD_MANIFEST_SCHEMA {
            return Err(P2pPoolError::InvalidRequest(format!(
                "expected Bao manifest schema `{BAO_BUILD_MANIFEST_SCHEMA}`, got `{}`",
                self.schema
            )));
        }
        parse_blake3_hex(&self.unit_id).ok_or_else(|| {
            P2pPoolError::InvalidRequest("unit_id must be 64-char lowercase BLAKE3 hex".to_owned())
        })?;
        validate_build_target_triple(&self.target_triple)?;
        if self.recipe_ref.trim().is_empty()
            || self.recipe_ref.len() > MAX_BAO_RECIPE_REF_BYTES
            || self.recipe_ref.chars().any(char::is_control)
        {
            return Err(P2pPoolError::InvalidRequest(
                "recipe_ref must be non-empty, bounded, and free of control characters".to_owned(),
            ));
        }
        if self.input_entries.len() > MAX_BAO_MANIFEST_INPUTS {
            return Err(P2pPoolError::InvalidRequest(format!(
                "input_entries count {} exceeds bound {MAX_BAO_MANIFEST_INPUTS}",
                self.input_entries.len()
            )));
        }
        validate_bao_cas_entries(&self.input_entries)?;
        parse_blake3_hex(&self.manifest_digest).ok_or_else(|| {
            P2pPoolError::InvalidRequest(
                "manifest_digest must be 64-char lowercase BLAKE3 hex".to_owned(),
            )
        })?;
        let computed = self.compute_digest();
        if self.manifest_digest != computed {
            return Err(P2pPoolError::DigestMismatch {
                builder_id: "manifest".to_owned(),
                claimed: self.manifest_digest.clone(),
                computed,
            });
        }
        Ok(())
    }
}

/// Verified Bao CAS build output manifest returned by a remote builder over Iroh P2P QUIC.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BaoBuildOutputManifest {
    pub schema: String,
    pub builder_id: String,
    pub owner_id: String,
    pub unit_id: String,
    pub target_triple: String,
    pub input_manifest_digest: String,
    pub output_entries: Vec<BaoCasEntry>,
    pub output_manifest_digest: String,
}

impl BaoBuildOutputManifest {
    /// Construct a canonical [`BaoBuildOutputManifest`] bound to `input_manifest_digest`.
    pub fn new(
        builder_id: impl Into<String>,
        owner_id: impl Into<String>,
        unit_id: impl Into<String>,
        target_triple: impl Into<String>,
        input_manifest_digest: impl Into<String>,
        mut output_entries: Vec<BaoCasEntry>,
    ) -> Result<Self, P2pPoolError> {
        let builder_id = builder_id.into();
        let owner_id = owner_id.into();
        let unit_id = unit_id.into();
        let target_triple = target_triple.into();
        let input_manifest_digest = input_manifest_digest.into();
        validate_bao_actor_id("builder_id", &builder_id)?;
        validate_bao_actor_id("owner_id", &owner_id)?;
        output_entries.sort_by(|a, b| a.logical_path.cmp(&b.logical_path));
        let mut receipt = Self {
            schema: BAO_BUILD_RECEIPT_SCHEMA.to_owned(),
            builder_id,
            owner_id,
            unit_id,
            target_triple,
            input_manifest_digest,
            output_entries,
            output_manifest_digest: String::new(),
        };
        receipt.output_manifest_digest = receipt.compute_digest();
        receipt.validate_self()?;
        Ok(receipt)
    }

    /// Deterministically compute the domain-separated BLAKE3 digest of this output receipt.
    #[must_use]
    pub fn compute_digest(&self) -> String {
        let mut hasher = blake3::Hasher::new();
        update_len_prefixed(&mut hasher, BAO_OUTPUT_MANIFEST_DOMAIN.as_bytes());
        update_len_prefixed(&mut hasher, self.schema.as_bytes());
        update_len_prefixed(&mut hasher, self.builder_id.as_bytes());
        update_len_prefixed(&mut hasher, self.owner_id.as_bytes());
        update_len_prefixed(&mut hasher, self.unit_id.as_bytes());
        update_len_prefixed(&mut hasher, self.target_triple.as_bytes());
        update_len_prefixed(&mut hasher, self.input_manifest_digest.as_bytes());
        let count = u64::try_from(self.output_entries.len()).unwrap_or(u64::MAX);
        hasher.update(&count.to_le_bytes());
        for entry in &self.output_entries {
            hash_bao_cas_entry(&mut hasher, entry);
        }
        hasher.finalize().to_hex().to_string()
    }

    fn validate_self(&self) -> Result<(), P2pPoolError> {
        if self.schema != BAO_BUILD_RECEIPT_SCHEMA {
            return Err(P2pPoolError::InvalidResponse(format!(
                "expected Bao receipt schema `{BAO_BUILD_RECEIPT_SCHEMA}`, got `{}`",
                self.schema
            )));
        }
        validate_bao_actor_id("builder_id", &self.builder_id)?;
        validate_bao_actor_id("owner_id", &self.owner_id)?;
        parse_blake3_hex(&self.unit_id).ok_or_else(|| {
            P2pPoolError::InvalidResponse("receipt unit_id is not canonical BLAKE3 hex".to_owned())
        })?;
        validate_build_target_triple(&self.target_triple)
            .map_err(|err| P2pPoolError::InvalidResponse(err.to_string()))?;
        parse_blake3_hex(&self.input_manifest_digest).ok_or_else(|| {
            P2pPoolError::InvalidResponse(
                "receipt input_manifest_digest is not canonical BLAKE3 hex".to_owned(),
            )
        })?;
        if self.output_entries.len() > MAX_BAO_MANIFEST_OUTPUTS {
            return Err(P2pPoolError::InvalidResponse(format!(
                "output_entries count {} exceeds bound {MAX_BAO_MANIFEST_OUTPUTS}",
                self.output_entries.len()
            )));
        }
        validate_bao_cas_entries(&self.output_entries)
            .map_err(|err| P2pPoolError::InvalidResponse(err.to_string()))?;
        parse_blake3_hex(&self.output_manifest_digest).ok_or_else(|| {
            P2pPoolError::InvalidResponse(
                "receipt output_manifest_digest is not canonical BLAKE3 hex".to_owned(),
            )
        })?;
        let computed = self.compute_digest();
        if self.output_manifest_digest != computed {
            return Err(P2pPoolError::DigestMismatch {
                builder_id: self.builder_id.clone(),
                claimed: self.output_manifest_digest.clone(),
                computed,
            });
        }
        Ok(())
    }

    /// Fail-closed verification that this output manifest matches `request` and has not been
    /// tampered with in transit.
    pub fn validate_for_request(
        &self,
        request: &BaoBuildDispatchManifest,
    ) -> Result<(), P2pPoolError> {
        self.validate_self()?;
        if self.unit_id != request.unit_id {
            return Err(P2pPoolError::InvalidResponse(format!(
                "receipt unit_id `{}` does not match dispatched `{}`",
                self.unit_id, request.unit_id
            )));
        }
        if self.target_triple != request.target_triple {
            return Err(P2pPoolError::InvalidResponse(format!(
                "receipt target_triple `{}` does not match dispatched `{}`",
                self.target_triple, request.target_triple
            )));
        }
        if self.input_manifest_digest != request.manifest_digest {
            return Err(P2pPoolError::DigestMismatch {
                builder_id: self.builder_id.clone(),
                claimed: self.input_manifest_digest.clone(),
                computed: request.manifest_digest.clone(),
            });
        }
        Ok(())
    }
}

/// Complete remote Bao CAS build response returned over Iroh P2P QUIC.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BaoManifestBuildResult {
    pub receipt: BaoBuildOutputManifest,
    #[serde(default)]
    pub inline_output_blobs: BTreeMap<String, Vec<u8>>,
}

/// Compute a canonical 1 KiB-chunked BLAKE3 Bao-tree outboard hash over `bytes`.
#[must_use]
pub fn compute_bao_outboard_blake3(bytes: &[u8]) -> String {
    let mut tree = blake3::Hasher::new();
    tree.update(BAO_OUTBOARD_CHUNK_DOMAIN.as_bytes());
    tree.update(&[0]);
    let byte_len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    tree.update(&byte_len.to_le_bytes());
    if bytes.is_empty() {
        let empty_chunk = blake3::hash(b"");
        tree.update(empty_chunk.as_bytes());
    } else {
        for (chunk_idx, chunk) in bytes.chunks(BAO_CHUNK_BYTES).enumerate() {
            let idx_u64 = u64::try_from(chunk_idx).unwrap_or(u64::MAX);
            tree.update(&idx_u64.to_le_bytes());
            let chunk_hash = blake3::hash(chunk);
            tree.update(chunk_hash.as_bytes());
        }
    }
    tree.finalize().to_hex().to_string()
}

/// Construct a verified [`BaoCasEntry`] directly from `(logical_path, bytes)`.
pub fn compute_bao_cas_entry(
    logical_path: impl Into<String>,
    bytes: &[u8],
) -> Result<BaoCasEntry, P2pPoolError> {
    let logical_path = logical_path.into();
    validate_bao_logical_path(&logical_path)?;
    let byte_len = u64::try_from(bytes.len())
        .map_err(|_| P2pPoolError::InvalidRequest("artifact size overflow".to_owned()))?;
    Ok(BaoCasEntry {
        logical_path,
        blake3_digest: blake3_hash_hex(bytes),
        bao_outboard_blake3: compute_bao_outboard_blake3(bytes),
        byte_len,
    })
}

fn hash_bao_cas_entry(hasher: &mut blake3::Hasher, entry: &BaoCasEntry) {
    let path_len = u64::try_from(entry.logical_path.len()).unwrap_or(u64::MAX);
    hasher.update(&path_len.to_le_bytes());
    hasher.update(entry.logical_path.as_bytes());
    hasher.update(&[0]);
    hasher.update(entry.blake3_digest.as_bytes());
    hasher.update(&[0]);
    hasher.update(entry.bao_outboard_blake3.as_bytes());
    hasher.update(&entry.byte_len.to_le_bytes());
}

fn validate_build_target_triple(target: &str) -> Result<(), P2pPoolError> {
    match target {
        "x86_64-linux" | "aarch64-linux" | "aarch64-darwin" => Ok(()),
        other => Err(P2pPoolError::InvalidRequest(format!(
            "unsupported build target triple `{other}`"
        ))),
    }
}

fn validate_bao_logical_path(path: &str) -> Result<(), P2pPoolError> {
    if path.is_empty()
        || path.len() > MAX_BAO_PATH_BYTES
        || path.starts_with('/')
        || path.ends_with('/')
        || path.contains('\\')
        || path.chars().any(char::is_control)
    {
        return Err(P2pPoolError::InvalidRequest(format!(
            "invalid Bao CAS logical_path `{path}`"
        )));
    }
    for segment in path.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." || segment.contains(':') {
            return Err(P2pPoolError::InvalidRequest(format!(
                "traversal, empty, or colon-bearing segment rejected in Bao CAS logical_path `{path}`"
            )));
        }
    }
    Ok(())
}

fn validate_bao_cas_entries(entries: &[BaoCasEntry]) -> Result<(), P2pPoolError> {
    let mut seen_paths = BTreeSet::new();
    let mut seen_digests: BTreeMap<&str, (&str, u64)> = BTreeMap::new();
    for entry in entries {
        validate_bao_logical_path(&entry.logical_path)?;
        if !seen_paths.insert(entry.logical_path.as_str()) {
            return Err(P2pPoolError::InvalidRequest(format!(
                "duplicate Bao CAS logical_path `{}`",
                entry.logical_path
            )));
        }
        parse_blake3_hex(&entry.blake3_digest).ok_or_else(|| {
            P2pPoolError::InvalidRequest(format!(
                "non-canonical blake3_digest on `{}`",
                entry.logical_path
            ))
        })?;
        parse_blake3_hex(&entry.bao_outboard_blake3).ok_or_else(|| {
            P2pPoolError::InvalidRequest(format!(
                "non-canonical bao_outboard_blake3 on `{}`",
                entry.logical_path
            ))
        })?;
        if let Some(&(prev_outboard, prev_len)) = seen_digests.get(entry.blake3_digest.as_str()) {
            if prev_outboard != entry.bao_outboard_blake3.as_str() || prev_len != entry.byte_len {
                return Err(P2pPoolError::InvalidRequest(format!(
                    "contradictory Bao CAS metadata for shared blake3_digest `{}` on `{}`",
                    entry.blake3_digest, entry.logical_path
                )));
            }
        } else {
            seen_digests.insert(
                entry.blake3_digest.as_str(),
                (entry.bao_outboard_blake3.as_str(), entry.byte_len),
            );
        }
    }
    Ok(())
}

fn verify_inline_bao_blobs(
    entries: &[BaoCasEntry],
    inline_blobs: &BTreeMap<String, Vec<u8>>,
    owner_label: &str,
) -> Result<(), P2pPoolError> {
    let mut expected_by_digest: BTreeMap<&str, Vec<&BaoCasEntry>> = BTreeMap::new();
    for entry in entries {
        expected_by_digest
            .entry(entry.blake3_digest.as_str())
            .or_default()
            .push(entry);
    }

    let mut total_bytes: usize = 0;
    for (claimed_digest, bytes) in inline_blobs {
        total_bytes = total_bytes.saturating_add(bytes.len());
        if total_bytes > MAX_BAO_INLINE_PAYLOAD_BYTES {
            return Err(P2pPoolError::FrameTooLarge {
                len: total_bytes,
                max: MAX_BAO_INLINE_PAYLOAD_BYTES,
            });
        }
        let Some(matching_entries) = expected_by_digest.get(claimed_digest.as_str()) else {
            return Err(P2pPoolError::InvalidRequest(format!(
                "inline blob `{claimed_digest}` is not referenced by manifest entries"
            )));
        };
        let actual_digest = blake3_hash_hex(bytes);
        if actual_digest != *claimed_digest {
            return Err(P2pPoolError::DigestMismatch {
                builder_id: owner_label.to_owned(),
                claimed: claimed_digest.clone(),
                computed: actual_digest,
            });
        }
        let actual_len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        let actual_outboard = compute_bao_outboard_blake3(bytes);
        for entry in matching_entries {
            if actual_len != entry.byte_len {
                return Err(P2pPoolError::DigestMismatch {
                    builder_id: owner_label.to_owned(),
                    claimed: format!("{} ({} bytes)", entry.blake3_digest, entry.byte_len),
                    computed: format!("{actual_digest} ({actual_len} bytes)"),
                });
            }
            if actual_outboard != entry.bao_outboard_blake3 {
                return Err(P2pPoolError::DigestMismatch {
                    builder_id: owner_label.to_owned(),
                    claimed: entry.bao_outboard_blake3.clone(),
                    computed: actual_outboard,
                });
            }
        }
    }
    Ok(())
}

/// Structured wire error codes returned by the P2P builder-pool RPC server.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum P2pPoolErrorCode {
    InvalidRequest,
    Unauthorized,
    RateLimited,
    LinkCodeRejected,
    BuildFailed,
    Quarantined,
    FrameTooLarge,
    Internal,
}

/// Framed bi-stream RPC requests exchanged over [`P2P_BUILDER_POOL_ALPN`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum P2pPoolRequest {
    EnrollRedeem {
        code: String,
        device_id: String,
    },
    BuildDispatch {
        drv_hash: String,
        drv_path: String,
        nar_input_bytes: Vec<u8>,
    },
    BaoManifestBuildDispatch {
        manifest: BaoBuildDispatchManifest,
        #[serde(default)]
        inline_input_blobs: BTreeMap<String, Vec<u8>>,
    },
    PoolStatus,
}

/// Realized NAR build artifact returned by a remote builder over Iroh QUIC.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct BuildArtifact {
    pub builder_id: String,
    pub owner_id: String,
    pub output_path: String,
    pub nar_bytes: Vec<u8>,
    pub blake3_digest: String,
}

/// Serializable snapshot of [`LendingCapSpec`] including computed systemd `CPUQuota`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LendingCapSnapshot {
    pub cpus: u16,
    pub memory_mib: u32,
    pub max_jobs: u16,
    pub systemd_cpu_quota_percent: Option<u32>,
}

impl From<LendingCapSpec> for LendingCapSnapshot {
    fn from(spec: LendingCapSpec) -> Self {
        Self {
            cpus: spec.cpus,
            memory_mib: spec.memory_mib,
            max_jobs: spec.max_jobs,
            systemd_cpu_quota_percent: spec.systemd_cpu_quota_percent(),
        }
    }
}

/// Summary of one peer known to a builder-pool node.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PeerStatusSnapshot {
    pub builder_id: String,
    pub owner_id: String,
    pub endpoint_id: String,
    pub quarantined: bool,
}

/// Snapshot returned by [`P2pPoolRequest::PoolStatus`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PoolStatusSnapshot {
    pub builder_id: String,
    pub owner_id: String,
    pub active_peers: Vec<PeerStatusSnapshot>,
    pub quarantined_builders: Vec<String>,
    pub lending_cap: LendingCapSnapshot,
    pub credit_ledger: BTreeMap<String, i64>,
}

/// Framed bi-stream RPC responses returned over [`P2P_BUILDER_POOL_ALPN`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum P2pPoolResponse {
    EnrollRedeemed {
        member_id: String,
        device_id: String,
    },
    BuildArtifact(BuildArtifact),
    BaoManifestBuildResult(BaoManifestBuildResult),
    PoolStatus(PoolStatusSnapshot),
    Error {
        code: P2pPoolErrorCode,
        message: String,
    },
}

/// Fail-closed transport, enrollment, execution, and quorum verification errors.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum P2pPoolError {
    InvalidLendingCap(LendingCapError),
    InvalidQuorumThreshold {
        requested: usize,
        minimum: usize,
    },
    InvalidRequest(String),
    InvalidResponse(String),
    FrameTooLarge {
        len: usize,
        max: usize,
    },
    Dialer(DialerError),
    Transport(String),
    Deadline,
    RemoteError {
        code: P2pPoolErrorCode,
        message: String,
    },
    LinkCode(LinkCodeError),
    ExecutorFailed(String),
    QuarantinedBuilder {
        builder_id: String,
    },
    InsufficientDistinctOwners {
        required: usize,
        available: usize,
    },
    SameBuilderRejected,
    IdentityMismatch {
        expected_builder: String,
        actual_builder: String,
        expected_owner: String,
        actual_owner: String,
    },
    DigestMismatch {
        builder_id: String,
        claimed: String,
        computed: String,
    },
    EquivocationDetected {
        builder_a: String,
        builder_b: String,
    },
}

impl fmt::Display for P2pPoolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidLendingCap(err) => write!(f, "invalid lending cap: {err:?}"),
            Self::InvalidQuorumThreshold { requested, minimum } => {
                write!(
                    f,
                    "quorum min_distinct_owners {requested} is below fail-closed minimum {minimum}"
                )
            }
            Self::InvalidRequest(msg) => write!(f, "invalid p2p pool request: {msg}"),
            Self::InvalidResponse(msg) => write!(f, "invalid p2p pool response: {msg}"),
            Self::FrameTooLarge { len, max } => {
                write!(f, "p2p pool frame length {len} exceeds maximum {max}")
            }
            Self::Dialer(err) => write!(f, "p2p pool dialer failed: {err:?}"),
            Self::Transport(msg) => write!(f, "p2p pool transport error: {msg}"),
            Self::Deadline => write!(f, "p2p pool RPC deadline expired"),
            Self::RemoteError { code, message } => {
                write!(f, "remote pool error ({code:?}): {message}")
            }
            Self::LinkCode(err) => write!(f, "device link code rejected: {err:?}"),
            Self::ExecutorFailed(msg) => write!(f, "NAR build executor failed: {msg}"),
            Self::QuarantinedBuilder { builder_id } => {
                write!(
                    f,
                    "builder '{builder_id}' is quarantined and blocked from dispatch"
                )
            }
            Self::InsufficientDistinctOwners {
                required,
                available,
            } => write!(
                f,
                "insufficient distinct-owner builders: required {required}, available {available}"
            ),
            Self::SameBuilderRejected => {
                write!(f, "quorum rejected duplicate attestation from same builder")
            }
            Self::IdentityMismatch {
                expected_builder,
                actual_builder,
                expected_owner,
                actual_owner,
            } => write!(
                f,
                "builder identity mismatch: expected ({expected_builder}, {expected_owner}), got ({actual_builder}, {actual_owner})"
            ),
            Self::DigestMismatch {
                builder_id,
                claimed,
                computed,
            } => write!(
                f,
                "builder '{builder_id}' returned NAR digest mismatch: claimed {claimed}, computed {computed}"
            ),
            Self::EquivocationDetected {
                builder_a,
                builder_b,
            } => write!(
                f,
                "bit-for-bit equivocation detected between '{builder_a}' and '{builder_b}'; both quarantined"
            ),
        }
    }
}

impl std::error::Error for P2pPoolError {}

impl From<DialerError> for P2pPoolError {
    fn from(value: DialerError) -> Self {
        Self::Dialer(value)
    }
}

impl From<LinkCodeError> for P2pPoolError {
    fn from(value: LinkCodeError) -> Self {
        Self::LinkCode(value)
    }
}

impl From<LendingCapError> for P2pPoolError {
    fn from(value: LendingCapError) -> Self {
        Self::InvalidLendingCap(value)
    }
}

/// Output produced by a [`NarBuildExecutor`] before wrapping into [`BuildArtifact`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExecutedNarBuild {
    pub output_path: String,
    pub nar_bytes: Vec<u8>,
}

/// Pluggable executor backend for realizing a derivation and exporting its NAR payload.
pub trait NarBuildExecutor: Send + Sync + fmt::Debug + 'static {
    fn execute_build<'a>(
        &'a self,
        drv_hash: &'a str,
        drv_path: &'a str,
        nar_input_bytes: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = Result<ExecutedNarBuild, P2pPoolError>> + Send + 'a>>;
}

/// Real Nix store shell adapter invoking `nix-store --import`, `--realise`, and `--export`.
#[derive(Clone, Debug)]
pub struct NixStoreBuildExecutor {
    nix_store_bin: PathBuf,
    max_export_bytes: usize,
    build_timeout: Duration,
}

impl Default for NixStoreBuildExecutor {
    fn default() -> Self {
        Self::new()
    }
}

impl NixStoreBuildExecutor {
    pub fn new() -> Self {
        Self {
            nix_store_bin: PathBuf::from("nix-store"),
            max_export_bytes: DEFAULT_MAX_P2P_POOL_FRAME_BYTES,
            build_timeout: DEFAULT_BUILD_SUBPROCESS_TIMEOUT,
        }
    }

    pub fn with_binary(mut self, nix_store_bin: impl Into<PathBuf>) -> Self {
        self.nix_store_bin = nix_store_bin.into();
        self
    }

    pub fn with_max_export_bytes(mut self, max_export_bytes: usize) -> Self {
        self.max_export_bytes = max_export_bytes;
        self
    }

    pub fn with_build_timeout(mut self, build_timeout: Duration) -> Self {
        self.build_timeout = build_timeout.max(Duration::from_millis(50));
        self
    }

    /// Import a verified NAR export stream into the local Nix store via `nix-store --import`.
    pub async fn import_nar(&self, nar_bytes: &[u8]) -> Result<Vec<String>, P2pPoolError> {
        let bin = self.nix_store_bin.clone();
        let bytes = nar_bytes.to_vec();
        let build_timeout = self.build_timeout;
        tokio::task::spawn_blocking(move || run_nix_store_import(&bin, &bytes, build_timeout))
            .await
            .map_err(|err| P2pPoolError::ExecutorFailed(format!("import task join error: {err}")))?
    }
}

impl NarBuildExecutor for NixStoreBuildExecutor {
    fn execute_build<'a>(
        &'a self,
        drv_hash: &'a str,
        drv_path: &'a str,
        nar_input_bytes: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = Result<ExecutedNarBuild, P2pPoolError>> + Send + 'a>> {
        let bin = self.nix_store_bin.clone();
        let max_export_bytes = self.max_export_bytes;
        let build_timeout = self.build_timeout;
        let drv_hash = drv_hash.to_owned();
        let drv_path = drv_path.to_owned();
        let nar_input_bytes = nar_input_bytes.to_vec();
        Box::pin(async move {
            if drv_hash.is_empty() || drv_path.is_empty() {
                return Err(P2pPoolError::InvalidRequest(
                    "drv_hash and drv_path must be non-empty".to_owned(),
                ));
            }
            if drv_path.starts_with('-') || drv_path.contains('\0') {
                return Err(P2pPoolError::InvalidRequest(
                    "drv_path must not start with '-' or contain NUL".to_owned(),
                ));
            }
            crate::fleet_state_sync::validate_nix_store_path(&drv_path, "drv_path").map_err(
                |err| P2pPoolError::InvalidRequest(format!("invalid Nix store drv_path: {err}")),
            )?;
            tokio::task::spawn_blocking(move || {
                if !nar_input_bytes.is_empty() {
                    let _imported = run_nix_store_import(&bin, &nar_input_bytes, build_timeout)?;
                }
                let output_path = run_nix_store_realise(&bin, &drv_path, build_timeout)?;
                let nar_bytes =
                    run_nix_store_export(&bin, &output_path, max_export_bytes, build_timeout)?;
                Ok(ExecutedNarBuild {
                    output_path,
                    nar_bytes,
                })
            })
            .await
            .map_err(|err| P2pPoolError::ExecutorFailed(format!("build task join error: {err}")))?
        })
    }
}

fn spawn_retry_etxtbsy(cmd: &mut Command) -> std::io::Result<Child> {
    for attempt in 0..8u32 {
        match cmd.spawn() {
            Ok(child) => return Ok(child),
            Err(err) if err.raw_os_error() == Some(libc::ETXTBSY) && attempt < 7 => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(err) => return Err(err),
        }
    }
    cmd.spawn()
}

struct ChildKillOnDropGuard {
    child: Option<Child>,
}

impl ChildKillOnDropGuard {
    fn new(child: Child) -> Self {
        Self { child: Some(child) }
    }

    fn as_mut(&mut self) -> Option<&mut Child> {
        self.child.as_mut()
    }

    fn disarm(&mut self) {
        self.child = None;
    }

    fn kill_and_reap(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for ChildKillOnDropGuard {
    fn drop(&mut self) {
        self.kill_and_reap();
    }
}

struct BoundedCommandOutput {
    status: ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

fn read_stream_incrementally(
    mut reader: impl Read,
    max_bytes: usize,
    exceeded: &Arc<AtomicBool>,
) -> std::io::Result<Vec<u8>> {
    const CHUNK_BYTES: usize = 16 * 1024;
    let mut out = Vec::with_capacity(max_bytes.min(CHUNK_BYTES));
    let mut buf = [0u8; CHUNK_BYTES];
    loop {
        let read = reader.read(&mut buf)?;
        if read == 0 {
            break;
        }
        let remaining = max_bytes.saturating_sub(out.len());
        if read > remaining {
            exceeded.store(true, Ordering::Release);
            break;
        }
        out.extend_from_slice(&buf[..read]);
    }
    Ok(out)
}

fn run_command_bounded_io(
    cmd: &mut Command,
    label: &str,
    stdin_bytes: Option<Vec<u8>>,
    max_stdout_bytes: usize,
    max_stderr_bytes: usize,
    build_timeout: Duration,
) -> Result<BoundedCommandOutput, P2pPoolError> {
    if stdin_bytes.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

    let mut child = spawn_retry_etxtbsy(cmd)
        .map_err(|err| P2pPoolError::ExecutorFailed(format!("spawn {label}: {err}")))?;
    let stdin_pipe = child.stdin.take();
    let stdout_pipe = child
        .stdout
        .take()
        .ok_or_else(|| P2pPoolError::ExecutorFailed(format!("{label} missing stdout pipe")))?;
    let stderr_pipe = child
        .stderr
        .take()
        .ok_or_else(|| P2pPoolError::ExecutorFailed(format!("{label} missing stderr pipe")))?;

    let mut guard = ChildKillOnDropGuard::new(child);
    let stdout_exceeded = Arc::new(AtomicBool::new(false));
    let stderr_exceeded = Arc::new(AtomicBool::new(false));

    let stdin_handle = if let (Some(mut pipe), Some(bytes)) = (stdin_pipe, stdin_bytes) {
        Some(std::thread::spawn(move || pipe.write_all(&bytes)))
    } else {
        None
    };
    let stdout_flag = Arc::clone(&stdout_exceeded);
    let stdout_handle = std::thread::spawn(move || {
        read_stream_incrementally(stdout_pipe, max_stdout_bytes, &stdout_flag)
    });
    let stderr_flag = Arc::clone(&stderr_exceeded);
    let stderr_handle = std::thread::spawn(move || {
        read_stream_incrementally(stderr_pipe, max_stderr_bytes, &stderr_flag)
    });

    let deadline = Instant::now() + build_timeout;
    let status = loop {
        if stdout_exceeded.load(Ordering::Acquire) {
            guard.kill_and_reap();
            let _ = stdout_handle.join();
            let _ = stderr_handle.join();
            if let Some(handle) = stdin_handle {
                let _ = handle.join();
            }
            return Err(P2pPoolError::FrameTooLarge {
                len: max_stdout_bytes.saturating_add(1),
                max: max_stdout_bytes,
            });
        }
        let Some(child_ref) = guard.as_mut() else {
            return Err(P2pPoolError::ExecutorFailed(format!(
                "{label} child missing during wait"
            )));
        };
        match child_ref.try_wait() {
            Ok(Some(status)) => {
                guard.disarm();
                break status;
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    guard.kill_and_reap();
                    let _ = stdout_handle.join();
                    let _ = stderr_handle.join();
                    if let Some(handle) = stdin_handle {
                        let _ = handle.join();
                    }
                    return Err(P2pPoolError::Deadline);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(err) => {
                guard.kill_and_reap();
                let _ = stdout_handle.join();
                let _ = stderr_handle.join();
                if let Some(handle) = stdin_handle {
                    let _ = handle.join();
                }
                return Err(P2pPoolError::ExecutorFailed(format!("wait {label}: {err}")));
            }
        }
    };

    if let Some(handle) = stdin_handle {
        match handle.join() {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                let _ = stdout_handle.join();
                let _ = stderr_handle.join();
                return Err(P2pPoolError::ExecutorFailed(format!(
                    "write {label} stdin: {err}"
                )));
            }
            Err(_) => {
                let _ = stdout_handle.join();
                let _ = stderr_handle.join();
                return Err(P2pPoolError::ExecutorFailed(format!(
                    "{label} stdin writer thread panicked"
                )));
            }
        }
    }

    let stdout = stdout_handle
        .join()
        .map_err(|_| P2pPoolError::ExecutorFailed(format!("{label} stdout reader panicked")))?
        .map_err(|err| P2pPoolError::ExecutorFailed(format!("read {label} stdout: {err}")))?;
    let stderr = stderr_handle
        .join()
        .map_err(|_| P2pPoolError::ExecutorFailed(format!("{label} stderr reader panicked")))?
        .map_err(|err| P2pPoolError::ExecutorFailed(format!("read {label} stderr: {err}")))?;

    if stdout_exceeded.load(Ordering::Acquire) {
        return Err(P2pPoolError::FrameTooLarge {
            len: max_stdout_bytes.saturating_add(1),
            max: max_stdout_bytes,
        });
    }

    Ok(BoundedCommandOutput {
        status,
        stdout,
        stderr,
    })
}

fn run_nix_store_import(
    bin: &PathBuf,
    nar_bytes: &[u8],
    build_timeout: Duration,
) -> Result<Vec<String>, P2pPoolError> {
    let mut cmd = Command::new(bin);
    cmd.arg("--import");
    let output = run_command_bounded_io(
        &mut cmd,
        "nix-store --import",
        Some(nar_bytes.to_vec()),
        MAX_BUILD_CONTROL_STDOUT_BYTES,
        MAX_BUILD_STDERR_BYTES,
        build_timeout,
    )?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(P2pPoolError::ExecutorFailed(format!(
            "nix-store --import failed ({}): {}",
            output.status,
            stderr.trim()
        )));
    }
    let stdout = String::from_utf8(output.stdout).map_err(|_| {
        P2pPoolError::ExecutorFailed("nix-store --import emitted non-UTF-8 stdout".to_owned())
    })?;
    Ok(stdout
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(ToOwned::to_owned)
        .collect())
}

fn run_nix_store_realise(
    bin: &PathBuf,
    drv_path: &str,
    build_timeout: Duration,
) -> Result<String, P2pPoolError> {
    let mut cmd = Command::new(bin);
    cmd.arg("--realise").arg(drv_path);
    let output = run_command_bounded_io(
        &mut cmd,
        "nix-store --realise",
        None,
        MAX_BUILD_CONTROL_STDOUT_BYTES,
        MAX_BUILD_STDERR_BYTES,
        build_timeout,
    )?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(P2pPoolError::ExecutorFailed(format!(
            "nix-store --realise failed ({}): {}",
            output.status,
            stderr.trim()
        )));
    }
    let stdout = String::from_utf8(output.stdout).map_err(|_| {
        P2pPoolError::ExecutorFailed("nix-store --realise emitted non-UTF-8 stdout".to_owned())
    })?;
    let output_path = stdout
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(ToOwned::to_owned)
        .ok_or_else(|| {
            P2pPoolError::ExecutorFailed("nix-store --realise emitted no output path".to_owned())
        })?;
    crate::fleet_state_sync::validate_nix_store_path(&output_path, "output_path").map_err(
        |err| {
            P2pPoolError::ExecutorFailed(format!(
                "nix-store --realise returned unsafe output path: {err}"
            ))
        },
    )?;
    Ok(output_path)
}

fn run_nix_store_export(
    bin: &PathBuf,
    output_path: &str,
    max_export_bytes: usize,
    build_timeout: Duration,
) -> Result<Vec<u8>, P2pPoolError> {
    crate::fleet_state_sync::validate_nix_store_path(output_path, "output_path").map_err(
        |err| {
            P2pPoolError::ExecutorFailed(format!(
                "nix-store --export refused unsafe output path: {err}"
            ))
        },
    )?;
    let mut cmd = Command::new(bin);
    cmd.arg("--export").arg(output_path);
    let output = run_command_bounded_io(
        &mut cmd,
        "nix-store --export",
        None,
        max_export_bytes,
        MAX_BUILD_STDERR_BYTES,
        build_timeout,
    )?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(P2pPoolError::ExecutorFailed(format!(
            "nix-store --export failed ({}): {}",
            output.status,
            stderr.trim()
        )));
    }
    Ok(output.stdout)
}

/// Build executor selection for `kiln pool daemon`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum P2pPoolExecutorKind {
    #[default]
    Auto,
    Mantle,
    Nix,
}

impl P2pPoolExecutorKind {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "auto" => Ok(Self::Auto),
            "mantle" => Ok(Self::Mantle),
            "nix" => Ok(Self::Nix),
            other => Err(format!(
                "invalid --executor '{other}': expected auto, mantle, or nix"
            )),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Mantle => "mantle",
            Self::Nix => "nix",
        }
    }
}

/// Serialize a realized filesystem entry (regular file, executable file, symlink, or
/// recursively lexicographically sorted directory tree) into pure canonical Nix
/// `nix-archive-1` NAR bytes (zero timestamps, zero uid/gid, bounded by `max_bytes`).
pub fn encode_canonical_nar(root: &Path, max_bytes: usize) -> Result<Vec<u8>, P2pPoolError> {
    let mut out = Vec::new();
    write_nar_str(&mut out, b"nix-archive-1", max_bytes)?;
    encode_nar_node(&mut out, root, max_bytes)?;
    Ok(out)
}

fn write_nar_str(out: &mut Vec<u8>, data: &[u8], max_bytes: usize) -> Result<(), P2pPoolError> {
    let pad = (8 - (data.len() % 8)) % 8;
    let needed = 8usize
        .checked_add(data.len())
        .and_then(|n| n.checked_add(pad))
        .ok_or(P2pPoolError::FrameTooLarge {
            len: usize::MAX,
            max: max_bytes,
        })?;
    let next_len = out
        .len()
        .checked_add(needed)
        .ok_or(P2pPoolError::FrameTooLarge {
            len: usize::MAX,
            max: max_bytes,
        })?;
    if next_len > max_bytes {
        return Err(P2pPoolError::FrameTooLarge {
            len: next_len,
            max: max_bytes,
        });
    }
    let data_len_u64 = u64::try_from(data.len()).map_err(|_| P2pPoolError::FrameTooLarge {
        len: data.len(),
        max: max_bytes,
    })?;
    out.extend_from_slice(&data_len_u64.to_le_bytes());
    out.extend_from_slice(data);
    if pad > 0 {
        out.resize(out.len().saturating_add(pad), 0u8);
    }
    Ok(())
}

fn encode_nar_node(out: &mut Vec<u8>, path: &Path, max_bytes: usize) -> Result<(), P2pPoolError> {
    let meta = fs::symlink_metadata(path).map_err(|err| {
        P2pPoolError::ExecutorFailed(format!("stat realized output {}: {err}", path.display()))
    })?;
    write_nar_str(out, b"(", max_bytes)?;
    write_nar_str(out, b"type", max_bytes)?;
    let ft = meta.file_type();
    if ft.is_file() {
        write_nar_str(out, b"regular", max_bytes)?;
        if meta.permissions().mode() & 0o111 != 0 {
            write_nar_str(out, b"executable", max_bytes)?;
            write_nar_str(out, b"", max_bytes)?;
        }
        write_nar_str(out, b"contents", max_bytes)?;
        let declared_len = usize::try_from(meta.len()).unwrap_or(usize::MAX);
        let projected = out.len().saturating_add(8).saturating_add(declared_len);
        if projected > max_bytes {
            return Err(P2pPoolError::FrameTooLarge {
                len: projected,
                max: max_bytes,
            });
        }
        let contents = fs::read(path).map_err(|err| {
            P2pPoolError::ExecutorFailed(format!("read realized file {}: {err}", path.display()))
        })?;
        write_nar_str(out, &contents, max_bytes)?;
    } else if ft.is_symlink() {
        write_nar_str(out, b"symlink", max_bytes)?;
        write_nar_str(out, b"target", max_bytes)?;
        let target = fs::read_link(path).map_err(|err| {
            P2pPoolError::ExecutorFailed(format!("readlink {}: {err}", path.display()))
        })?;
        write_nar_str(out, target.as_os_str().as_bytes(), max_bytes)?;
    } else if ft.is_dir() {
        write_nar_str(out, b"directory", max_bytes)?;
        let read_dir = fs::read_dir(path).map_err(|err| {
            P2pPoolError::ExecutorFailed(format!("readdir {}: {err}", path.display()))
        })?;
        let mut entries: Vec<(Vec<u8>, PathBuf)> = Vec::new();
        for entry_res in read_dir {
            let entry = entry_res.map_err(|err| {
                P2pPoolError::ExecutorFailed(format!("readdir entry {}: {err}", path.display()))
            })?;
            entries.push((entry.file_name().as_bytes().to_vec(), entry.path()));
        }
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        for (name_bytes, entry_path) in entries {
            write_nar_str(out, b"entry", max_bytes)?;
            write_nar_str(out, b"(", max_bytes)?;
            write_nar_str(out, b"name", max_bytes)?;
            write_nar_str(out, &name_bytes, max_bytes)?;
            write_nar_str(out, b"node", max_bytes)?;
            encode_nar_node(out, &entry_path, max_bytes)?;
            write_nar_str(out, b")", max_bytes)?;
        }
    } else {
        return Err(P2pPoolError::ExecutorFailed(format!(
            "unsupported special file type in realized output {}",
            path.display()
        )));
    }
    write_nar_str(out, b")", max_bytes)?;
    Ok(())
}

static MANTLE_EXEC_WORK_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempWorkDirGuard(PathBuf);

impl Drop for TempWorkDirGuard {
    fn drop(&mut self) {
        make_tree_writable(&self.0);
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn make_tree_writable(path: &Path) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if meta.file_type().is_symlink() {
        return;
    }
    if meta.is_dir() {
        let mode = meta.permissions().mode();
        if mode & 0o700 != 0o700 {
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode | 0o700));
        }
        if let Ok(entries) = fs::read_dir(path) {
            for entry in entries.flatten() {
                make_tree_writable(&entry.path());
            }
        }
    }
}

#[derive(Deserialize)]
struct MantleBuildReportJson {
    schema: String,
    #[serde(default)]
    outcomes: Vec<MantleBuildOutcomeJson>,
    #[serde(default)]
    failed: Vec<MantleBuildFailureJson>,
}

#[derive(Deserialize)]
struct MantleBuildOutcomeJson {
    #[serde(default)]
    outputs: Vec<MantleBuildOutputJson>,
}

#[derive(Deserialize)]
struct MantleBuildOutputJson {
    path: String,
    #[serde(default)]
    artifact_attestation: Option<MantleArtifactAttestationJson>,
}

#[derive(Deserialize)]
struct MantleArtifactAttestationJson {
    #[serde(default)]
    logical_path: Option<String>,
}

#[derive(Deserialize)]
struct MantleBuildFailureJson {
    #[serde(default)]
    message: Option<String>,
}

/// Zero-Nix build executor invoking `mantle --state-dir <work>/state --store <work>/store build --json`
/// and exporting the realized output as canonical deterministic `nix-archive-1` NAR bytes.
#[derive(Clone, Debug)]
pub struct MantleBuildExecutor {
    mantle_bin: PathBuf,
    max_export_bytes: usize,
    build_timeout: Duration,
    allowed_recipe_roots: Vec<PathBuf>,
}

impl Default for MantleBuildExecutor {
    fn default() -> Self {
        Self::new()
    }
}

impl MantleBuildExecutor {
    pub fn new() -> Self {
        Self {
            mantle_bin: PathBuf::from("mantle"),
            max_export_bytes: DEFAULT_MAX_P2P_POOL_FRAME_BYTES,
            build_timeout: DEFAULT_BUILD_SUBPROCESS_TIMEOUT,
            allowed_recipe_roots: Vec::new(),
        }
    }

    pub fn with_binary(mut self, mantle_bin: impl Into<PathBuf>) -> Self {
        self.mantle_bin = mantle_bin.into();
        self
    }

    pub fn with_max_export_bytes(mut self, max_export_bytes: usize) -> Self {
        self.max_export_bytes = max_export_bytes;
        self
    }

    pub fn with_build_timeout(mut self, build_timeout: Duration) -> Self {
        self.build_timeout = build_timeout.max(Duration::from_millis(50));
        self
    }

    /// Admit a host directory root from which local `.ncl` recipe paths may be read when
    /// `nar_input_bytes` is empty. When no roots are configured, arbitrary host `.ncl` paths
    /// are rejected fail-closed.
    pub fn with_allowed_recipe_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.allowed_recipe_roots.push(root.into());
        self
    }
}

impl NarBuildExecutor for MantleBuildExecutor {
    fn execute_build<'a>(
        &'a self,
        drv_hash: &'a str,
        drv_path: &'a str,
        nar_input_bytes: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = Result<ExecutedNarBuild, P2pPoolError>> + Send + 'a>> {
        let bin = self.mantle_bin.clone();
        let max_export_bytes = self.max_export_bytes;
        let build_timeout = self.build_timeout;
        let allowed_recipe_roots = self.allowed_recipe_roots.clone();
        let drv_hash = drv_hash.to_owned();
        let drv_path = drv_path.to_owned();
        let nar_input_bytes = nar_input_bytes.to_vec();
        Box::pin(async move {
            if drv_hash.is_empty() || drv_path.is_empty() {
                return Err(P2pPoolError::InvalidRequest(
                    "drv_hash and drv_path must be non-empty".to_owned(),
                ));
            }
            if drv_path.starts_with('-') || drv_path.contains('\0') {
                return Err(P2pPoolError::InvalidRequest(
                    "drv_path must not start with '-' or contain NUL".to_owned(),
                ));
            }
            tokio::task::spawn_blocking(move || {
                run_mantle_build_isolated(
                    &bin,
                    &drv_path,
                    &nar_input_bytes,
                    max_export_bytes,
                    build_timeout,
                    &allowed_recipe_roots,
                )
            })
            .await
            .map_err(|err| {
                P2pPoolError::ExecutorFailed(format!("mantle build task join error: {err}"))
            })?
        })
    }
}

fn resolve_admitted_mantle_ncl_path(
    drv_path: &str,
    allowed_recipe_roots: &[PathBuf],
) -> Result<PathBuf, P2pPoolError> {
    if allowed_recipe_roots.is_empty() {
        return Err(P2pPoolError::InvalidRequest(format!(
            "mantle executor rejects local host .ncl path '{drv_path}' without admitted recipe roots; supply inline nar_input_bytes"
        )));
    }
    let candidate_raw = drv_path.strip_prefix("mantle:").unwrap_or(drv_path);
    if candidate_raw.is_empty()
        || candidate_raw.starts_with('-')
        || candidate_raw.contains('\0')
        || !candidate_raw.ends_with(".ncl")
    {
        return Err(P2pPoolError::InvalidRequest(format!(
            "mantle executor requires non-empty nar_input_bytes or a confined .ncl drv_path (got '{drv_path}')"
        )));
    }
    let candidate = Path::new(candidate_raw);
    for comp in candidate.components() {
        if matches!(comp, Component::ParentDir) {
            return Err(P2pPoolError::InvalidRequest(format!(
                "mantle .ncl path must not contain parent traversal '..': {drv_path}"
            )));
        }
    }
    let symlink_meta = fs::symlink_metadata(candidate).map_err(|_| {
        P2pPoolError::InvalidRequest(format!(
            "mantle derivation file does not exist: {}",
            candidate.display()
        ))
    })?;
    if symlink_meta.file_type().is_symlink() || !symlink_meta.is_file() {
        return Err(P2pPoolError::InvalidRequest(format!(
            "mantle derivation path must be a regular non-symlink .ncl file: {}",
            candidate.display()
        )));
    }
    let canonical_candidate = fs::canonicalize(candidate).map_err(|err| {
        P2pPoolError::InvalidRequest(format!(
            "cannot canonicalize mantle derivation path {}: {err}",
            candidate.display()
        ))
    })?;
    if canonical_candidate.extension().and_then(|e| e.to_str()) != Some("ncl") {
        return Err(P2pPoolError::InvalidRequest(format!(
            "canonical mantle derivation path must end with .ncl: {}",
            canonical_candidate.display()
        )));
    }
    for root in allowed_recipe_roots {
        if let Ok(canonical_root) = fs::canonicalize(root)
            && canonical_candidate.starts_with(&canonical_root)
        {
            return Ok(canonical_candidate);
        }
    }
    Err(P2pPoolError::InvalidRequest(format!(
        "mantle derivation path '{}' escapes admitted recipe roots",
        candidate.display()
    )))
}

fn derive_mantle_work_dir_suffix(
    entropy: Result<[u8; 32], P2pPoolError>,
) -> Result<String, P2pPoolError> {
    let bytes = entropy?;
    Ok(blake3_hash_hex(&bytes).chars().take(12).collect())
}

fn run_mantle_build_isolated(
    bin: &Path,
    drv_path: &str,
    nar_input_bytes: &[u8],
    max_export_bytes: usize,
    build_timeout: Duration,
    allowed_recipe_roots: &[PathBuf],
) -> Result<ExecutedNarBuild, P2pPoolError> {
    let seq = MANTLE_EXEC_WORK_SEQ.fetch_add(1, Ordering::Relaxed);
    let suffix = derive_mantle_work_dir_suffix(read_system_entropy_32())?;
    let work_dir = std::env::temp_dir().join(format!(
        "kiln-mantle-p2p-{}-{seq}-{suffix}",
        std::process::id()
    ));
    let state_dir = work_dir.join("state");
    let store_dir = work_dir.join("store");
    fs::create_dir_all(&state_dir).map_err(|err| {
        P2pPoolError::ExecutorFailed(format!(
            "create mantle state dir {}: {err}",
            state_dir.display()
        ))
    })?;
    let _work_guard = TempWorkDirGuard(work_dir.clone());
    fs::create_dir_all(&store_dir).map_err(|err| {
        P2pPoolError::ExecutorFailed(format!(
            "create mantle store dir {}: {err}",
            store_dir.display()
        ))
    })?;

    let ncl_file = if !nar_input_bytes.is_empty() {
        let input_path = work_dir.join("input.ncl");
        fs::write(&input_path, nar_input_bytes).map_err(|err| {
            P2pPoolError::ExecutorFailed(format!(
                "write mantle input.ncl {}: {err}",
                input_path.display()
            ))
        })?;
        input_path
    } else {
        resolve_admitted_mantle_ncl_path(drv_path, allowed_recipe_roots)?
    };

    let mut cmd = Command::new(bin);
    cmd.arg("--state-dir")
        .arg(&state_dir)
        .arg("--store")
        .arg(&store_dir)
        .arg("build")
        .arg("--json")
        .arg(&ncl_file);
    let output = run_command_bounded_io(
        &mut cmd,
        &format!("mantle build ({})", bin.display()),
        None,
        MAX_BUILD_CONTROL_STDOUT_BYTES,
        MAX_BUILD_STDERR_BYTES,
        build_timeout,
    )?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let failed_msg = serde_json::from_slice::<MantleBuildReportJson>(&output.stdout)
            .ok()
            .and_then(|r| r.failed.into_iter().find_map(|f| f.message));
        let detail = match (failed_msg, stderr.trim()) {
            (Some(msg), "") => msg,
            (Some(msg), err_txt) => format!("{msg}; stderr: {err_txt}"),
            (None, err_txt) if !err_txt.is_empty() => err_txt.to_owned(),
            (None, _) => String::from_utf8_lossy(&output.stdout).trim().to_owned(),
        };
        return Err(P2pPoolError::ExecutorFailed(format!(
            "mantle build failed ({}): {detail}",
            output.status
        )));
    }

    let report: MantleBuildReportJson = serde_json::from_slice(&output.stdout).map_err(|err| {
        P2pPoolError::ExecutorFailed(format!("parse mantle build --json report: {err}"))
    })?;
    if report.schema != "crunch-build-report-v1" {
        return Err(P2pPoolError::ExecutorFailed(format!(
            "unexpected mantle build report schema '{}'; expected 'crunch-build-report-v1'",
            report.schema
        )));
    }
    let first_output = report
        .outcomes
        .first()
        .and_then(|outcome| outcome.outputs.first())
        .ok_or_else(|| {
            P2pPoolError::ExecutorFailed(
                "mantle build report contained no realized output in outcomes[0].outputs[0]"
                    .to_owned(),
            )
        })?;
    if first_output.path.trim().is_empty() {
        return Err(P2pPoolError::ExecutorFailed(
            "mantle build report returned empty physical output path".to_owned(),
        ));
    }
    let physical_path = PathBuf::from(&first_output.path);
    if !physical_path.exists() {
        return Err(P2pPoolError::ExecutorFailed(format!(
            "realized mantle output path does not exist on disk: {}",
            physical_path.display()
        )));
    }
    let logical_path = first_output
        .artifact_attestation
        .as_ref()
        .and_then(|att| att.logical_path.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&first_output.path)
        .to_owned();

    let nar_bytes = encode_canonical_nar(&physical_path, max_export_bytes)?;
    Ok(ExecutedNarBuild {
        output_path: logical_path,
        nar_bytes,
    })
}

fn starts_with_nix_nar_magic(bytes: &[u8]) -> bool {
    // Raw `nix-archive-1` NAR header: u64 LE length 13 + "nix-archive-1"
    const RAW_NAR_PREFIX: &[u8] = b"\x0d\x00\x00\x00\x00\x00\x00\x00nix-archive-1";
    // `nix-store --export` stream header: u64 LE 1 + raw NAR header
    const EXPORT_NAR_PREFIX: &[u8] =
        b"\x01\x00\x00\x00\x00\x00\x00\x00\x0d\x00\x00\x00\x00\x00\x00\x00nix-archive-1";
    bytes.starts_with(EXPORT_NAR_PREFIX) || bytes.starts_with(RAW_NAR_PREFIX)
}

fn is_mantle_derivation(drv_path: &str, nar_input_bytes: &[u8]) -> bool {
    !starts_with_nix_nar_magic(nar_input_bytes)
        && (drv_path.ends_with(".ncl") || drv_path.starts_with("mantle:"))
}

/// Hybrid auto-routing executor for `--executor auto`.
///
/// Routes `.ncl` / `mantle:` derivations directly to [`MantleBuildExecutor`] (zero `nix-store`
/// dependency on zero-Nix OnixOS hosts) and legacy Nix `.drv` builds to [`NixStoreBuildExecutor`].
#[derive(Clone, Debug, Default)]
pub struct HybridBuildExecutor {
    mantle: MantleBuildExecutor,
    nix_store: NixStoreBuildExecutor,
}

impl HybridBuildExecutor {
    pub fn new(mantle: MantleBuildExecutor, nix_store: NixStoreBuildExecutor) -> Self {
        Self { mantle, nix_store }
    }

    pub fn mantle(&self) -> &MantleBuildExecutor {
        &self.mantle
    }

    pub fn nix_store(&self) -> &NixStoreBuildExecutor {
        &self.nix_store
    }
}

impl NarBuildExecutor for HybridBuildExecutor {
    fn execute_build<'a>(
        &'a self,
        drv_hash: &'a str,
        drv_path: &'a str,
        nar_input_bytes: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = Result<ExecutedNarBuild, P2pPoolError>> + Send + 'a>> {
        if is_mantle_derivation(drv_path, nar_input_bytes) {
            self.mantle
                .execute_build(drv_hash, drv_path, nar_input_bytes)
        } else {
            self.nix_store
                .execute_build(drv_hash, drv_path, nar_input_bytes)
        }
    }
}

/// Deterministic in-memory NAR build executor for reproducible unit and loopback E2E tests.
///
/// Honest builders using the same `divergence_salt` (default empty) produce bit-for-bit identical
/// synthetic NAR bytes for the same `(drv_hash, drv_path, nar_input_bytes)`. A rogue builder can
/// supply a non-empty `divergence_salt` or per-derivation `overrides` to trigger equivocation.
#[derive(Debug)]
pub struct DeterministicMemoryBuildExecutor {
    divergence_salt: Vec<u8>,
    overrides: BTreeMap<String, Vec<u8>>,
    invocations: AtomicU64,
}

impl Default for DeterministicMemoryBuildExecutor {
    fn default() -> Self {
        Self::honest()
    }
}

impl DeterministicMemoryBuildExecutor {
    pub fn honest() -> Self {
        Self {
            divergence_salt: Vec::new(),
            overrides: BTreeMap::new(),
            invocations: AtomicU64::new(0),
        }
    }

    pub fn with_divergence_salt(salt: impl Into<Vec<u8>>) -> Self {
        Self {
            divergence_salt: salt.into(),
            overrides: BTreeMap::new(),
            invocations: AtomicU64::new(0),
        }
    }

    pub fn with_override(mut self, drv_hash: impl Into<String>, nar_bytes: Vec<u8>) -> Self {
        self.overrides.insert(drv_hash.into(), nar_bytes);
        self
    }

    pub fn invocation_count(&self) -> u64 {
        self.invocations.load(Ordering::SeqCst)
    }
}

impl NarBuildExecutor for DeterministicMemoryBuildExecutor {
    fn execute_build<'a>(
        &'a self,
        drv_hash: &'a str,
        drv_path: &'a str,
        nar_input_bytes: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = Result<ExecutedNarBuild, P2pPoolError>> + Send + 'a>> {
        self.invocations.fetch_add(1, Ordering::SeqCst);
        let nar_bytes = if let Some(overridden) = self.overrides.get(drv_hash) {
            overridden.clone()
        } else {
            let mut payload = Vec::with_capacity(
                64 + drv_hash.len()
                    + drv_path.len()
                    + nar_input_bytes.len()
                    + self.divergence_salt.len(),
            );
            payload.extend_from_slice(b"nix-archive-1:kiln-p2p-pool-v1:");
            payload.extend_from_slice(&(drv_hash.len() as u64).to_le_bytes());
            payload.extend_from_slice(drv_hash.as_bytes());
            payload.extend_from_slice(&(drv_path.len() as u64).to_le_bytes());
            payload.extend_from_slice(drv_path.as_bytes());
            payload.extend_from_slice(&(nar_input_bytes.len() as u64).to_le_bytes());
            payload.extend_from_slice(nar_input_bytes);
            if !self.divergence_salt.is_empty() {
                payload.extend_from_slice(b":salt:");
                payload.extend_from_slice(&self.divergence_salt);
            }
            payload
        };
        let digest = blake3_hash_hex(&nar_bytes);
        let short_hash: String = digest.chars().take(32).collect();
        let output_path = format!("/nix/store/{short_hash}-kiln-p2p-out");
        Box::pin(async move {
            Ok(ExecutedNarBuild {
                output_path,
                nar_bytes,
            })
        })
    }
}

/// Realized Bao CAS output artifacts produced by a [`BaoManifestBuildExecutor`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExecutedBaoManifestBuild {
    pub output_entries: Vec<BaoCasEntry>,
    pub inline_output_blobs: BTreeMap<String, Vec<u8>>,
}

/// Pluggable executor for remote Bao CAS manifest builds over Iroh P2P QUIC (zero SSH `nix copy`).
pub trait BaoManifestBuildExecutor: Send + Sync + fmt::Debug {
    fn execute_bao_manifest<'a>(
        &'a self,
        manifest: &'a BaoBuildDispatchManifest,
        inline_input_blobs: &'a BTreeMap<String, Vec<u8>>,
    ) -> Pin<Box<dyn Future<Output = Result<ExecutedBaoManifestBuild, P2pPoolError>> + Send + 'a>>;
}

/// Deterministic in-memory Bao CAS manifest executor for reproducible unit and loopback Iroh tests.
#[derive(Debug, Default)]
pub struct DeterministicBaoManifestExecutor {
    tamper_output_digest: bool,
    invocations: AtomicU64,
}

impl DeterministicBaoManifestExecutor {
    #[must_use]
    pub fn honest() -> Self {
        Self {
            tamper_output_digest: false,
            invocations: AtomicU64::new(0),
        }
    }

    /// Construct a deliberately faulty executor that emits a corrupted output blob digest to prove
    /// fail-closed client verification over live Iroh QUIC.
    #[must_use]
    pub fn with_tampered_output_digest() -> Self {
        Self {
            tamper_output_digest: true,
            invocations: AtomicU64::new(0),
        }
    }

    pub fn invocation_count(&self) -> u64 {
        self.invocations.load(Ordering::SeqCst)
    }
}

impl BaoManifestBuildExecutor for DeterministicBaoManifestExecutor {
    fn execute_bao_manifest<'a>(
        &'a self,
        manifest: &'a BaoBuildDispatchManifest,
        inline_input_blobs: &'a BTreeMap<String, Vec<u8>>,
    ) -> Pin<Box<dyn Future<Output = Result<ExecutedBaoManifestBuild, P2pPoolError>> + Send + 'a>>
    {
        self.invocations.fetch_add(1, Ordering::SeqCst);
        let mut artifact_bytes = Vec::new();
        artifact_bytes.extend_from_slice(b"bao-liquid-out-v1:");
        artifact_bytes.extend_from_slice(manifest.unit_kind.as_str().as_bytes());
        artifact_bytes.push(b':');
        artifact_bytes.extend_from_slice(manifest.target_triple.as_bytes());
        artifact_bytes.push(b':');
        artifact_bytes.extend_from_slice(manifest.manifest_digest.as_bytes());
        for entry in &manifest.input_entries {
            artifact_bytes.push(b'|');
            artifact_bytes.extend_from_slice(entry.logical_path.as_bytes());
            artifact_bytes.push(b'=');
            artifact_bytes.extend_from_slice(entry.blake3_digest.as_bytes());
            if let Some(inline) = inline_input_blobs.get(&entry.blake3_digest) {
                artifact_bytes.push(b':');
                artifact_bytes.extend_from_slice(inline);
            }
        }
        let logical_path = format!(
            "out/{}/{}/artifact.bin",
            manifest.unit_kind.as_str(),
            manifest.target_triple
        );
        let tamper = self.tamper_output_digest;
        Box::pin(async move {
            let mut entry = compute_bao_cas_entry(logical_path, &artifact_bytes)?;
            let mut blobs = BTreeMap::new();
            if tamper {
                let mut corrupted = artifact_bytes;
                corrupted.push(0xFF);
                blobs.insert(entry.blake3_digest.clone(), corrupted);
                // Keep entry digest pointing at the untampered digest so client catches mismatch.
                entry.byte_len = entry.byte_len.saturating_add(0);
            } else {
                blobs.insert(entry.blake3_digest.clone(), artifact_bytes);
            }
            Ok(ExecutedBaoManifestBuild {
                output_entries: vec![entry],
                inline_output_blobs: blobs,
            })
        })
    }
}

/// Injectable Unix-seconds clock so link-code TTL tests are 100% deterministic.
#[derive(Clone)]
pub struct PoolClock(Arc<dyn Fn() -> u64 + Send + Sync>);

impl fmt::Debug for PoolClock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PoolClock(<fn>)")
    }
}

impl Default for PoolClock {
    fn default() -> Self {
        Self::system()
    }
}

impl PoolClock {
    #[allow(
        unknown_lints,
        ambient_clock,
        reason = "default production clock reads wall-clock Unix seconds; tests inject deterministic clocks via PoolClock::from_fn"
    )]
    pub fn system() -> Self {
        Self(Arc::new(|| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |duration| duration.as_secs())
        }))
    }

    pub fn from_fn(f: impl Fn() -> u64 + Send + Sync + 'static) -> Self {
        Self(Arc::new(f))
    }

    pub fn now_secs(&self) -> u64 {
        (self.0)()
    }
}

/// Registered peer metadata retained in [`P2pPoolState`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RegisteredPeerRecord {
    pub builder_id: String,
    pub owner_id: String,
    pub endpoint_id: EndpointId,
}

#[derive(Clone, Debug, Default)]
struct PeerAuthGateInner {
    authorized_endpoints: BTreeSet<EndpointId>,
    allow_enrollment_connections: bool,
}

#[derive(Clone, Debug, Default)]
struct PeerAuthGate {
    inner: Arc<RwLock<PeerAuthGateInner>>,
}

impl PeerAuthGate {
    fn admits_connection(&self, peer: EndpointId) -> bool {
        let Ok(guard) = self.inner.read() else {
            return false;
        };
        guard.authorized_endpoints.contains(&peer) || guard.allow_enrollment_connections
    }

    fn update(&self, authorized_endpoints: BTreeSet<EndpointId>, allow_enrollment: bool) {
        if let Ok(mut guard) = self.inner.write() {
            guard.authorized_endpoints = authorized_endpoints;
            guard.allow_enrollment_connections = allow_enrollment;
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct EnrollRateWindow {
    window_start_secs: u64,
    failed_attempts: u32,
}

/// Shared governance state for a live P2P builder-pool node.
#[derive(Clone, Debug)]
pub struct P2pPoolState {
    builder_id: String,
    owner_id: String,
    lending_cap: LendingCapSpec,
    enrollment: DeviceEnrollmentRegistry,
    quarantine: EquivocationQuarantine,
    credit_ledger: PoolCreditLedger,
    known_members: BTreeSet<String>,
    peers: BTreeMap<String, RegisteredPeerRecord>,
    authorized_endpoints: BTreeSet<EndpointId>,
    enrolled_device_endpoints: BTreeMap<String, (String, EndpointId)>,
    enroll_rate_limits: BTreeMap<EndpointId, EnrollRateWindow>,
    issued_link_code_count: usize,
    auth_gate: PeerAuthGate,
}

impl P2pPoolState {
    pub fn new(
        builder_id: impl Into<String>,
        owner_id: impl Into<String>,
        lending_cap: LendingCapSpec,
    ) -> Result<Self, P2pPoolError> {
        lending_cap.validate()?;
        let builder_id = builder_id.into();
        let owner_id = owner_id.into();
        if builder_id.is_empty() || owner_id.is_empty() {
            return Err(P2pPoolError::InvalidRequest(
                "builder_id and owner_id must be non-empty".to_owned(),
            ));
        }
        let mut known_members = BTreeSet::new();
        known_members.insert(owner_id.clone());
        Ok(Self {
            builder_id,
            owner_id,
            lending_cap,
            enrollment: DeviceEnrollmentRegistry::new(),
            quarantine: EquivocationQuarantine::new(),
            credit_ledger: PoolCreditLedger::new(),
            known_members,
            peers: BTreeMap::new(),
            authorized_endpoints: BTreeSet::new(),
            enrolled_device_endpoints: BTreeMap::new(),
            enroll_rate_limits: BTreeMap::new(),
            issued_link_code_count: 0,
            auth_gate: PeerAuthGate::default(),
        })
    }

    fn effective_authorized_endpoints(&self) -> BTreeSet<EndpointId> {
        let mut allowed = self.authorized_endpoints.clone();
        for peer in self.peers.values() {
            if !self.quarantine.is_quarantined(&peer.builder_id) {
                allowed.insert(peer.endpoint_id);
            }
        }
        for peer in self.peers.values() {
            if self.quarantine.is_quarantined(&peer.builder_id) {
                allowed.remove(&peer.endpoint_id);
            }
        }
        allowed
    }

    fn sync_auth_gate(&self) {
        self.auth_gate.update(
            self.effective_authorized_endpoints(),
            self.issued_link_code_count > 0,
        );
    }

    fn auth_gate(&self) -> PeerAuthGate {
        self.auth_gate.clone()
    }

    /// Explicitly authorize a peer Iroh [`EndpointId`] for authenticated pool RPCs.
    pub fn authorize_endpoint(&mut self, endpoint_id: EndpointId) {
        self.authorized_endpoints.insert(endpoint_id);
        self.sync_auth_gate();
    }

    /// Return whether `remote_id` is an authenticated, non-quarantined pool peer.
    #[must_use]
    pub fn is_peer_authorized(&self, remote_id: EndpointId) -> bool {
        if self.peers.values().any(|peer| {
            peer.endpoint_id == remote_id && self.quarantine.is_quarantined(&peer.builder_id)
        }) {
            return false;
        }
        self.authorized_endpoints.contains(&remote_id)
            || self
                .peers
                .values()
                .any(|peer| peer.endpoint_id == remote_id)
    }

    /// Return whether `remote_id` may open a QUIC connection (either authorized peer or
    /// enrollment is active for pending link codes).
    #[must_use]
    pub fn is_connection_permitted(&self, remote_id: EndpointId) -> bool {
        self.is_peer_authorized(remote_id) || self.issued_link_code_count > 0
    }

    /// Return the Iroh [`EndpointId`] bound to an enrolled `device_id`, if any.
    #[must_use]
    pub fn enrolled_endpoint_for_device(&self, device_id: &str) -> Option<EndpointId> {
        self.enrolled_device_endpoints
            .get(device_id)
            .map(|(_, ep)| *ep)
    }

    pub fn builder_id(&self) -> &str {
        &self.builder_id
    }

    pub fn owner_id(&self) -> &str {
        &self.owner_id
    }

    pub fn lending_cap(&self) -> LendingCapSpec {
        self.lending_cap
    }

    pub fn enrollment(&self) -> &DeviceEnrollmentRegistry {
        &self.enrollment
    }

    pub fn enrollment_mut(&mut self) -> &mut DeviceEnrollmentRegistry {
        &mut self.enrollment
    }

    pub fn enroll_bootstrap_device(
        &mut self,
        member_id: &str,
        device_key: &str,
    ) -> Result<(), LinkCodeError> {
        self.enrollment
            .enroll_bootstrap_device(member_id, device_key)?;
        self.known_members.insert(member_id.to_owned());
        Ok(())
    }

    pub fn issue_link_code(
        &mut self,
        member_id: &str,
        issuer_device_key: &str,
        nonce: &[u8; 32],
        issued_at_secs: u64,
    ) -> Result<DeviceLinkCode, LinkCodeError> {
        let code =
            self.enrollment
                .issue_link_code(member_id, issuer_device_key, nonce, issued_at_secs)?;
        self.known_members.insert(member_id.to_owned());
        self.issued_link_code_count = self.issued_link_code_count.saturating_add(1);
        self.sync_auth_gate();
        Ok(code)
    }

    pub fn redeem_link_code(
        &mut self,
        token: &str,
        new_device_key: &str,
        now_secs: u64,
    ) -> Result<String, LinkCodeError> {
        let member_id = self
            .enrollment
            .redeem_link_code(token, new_device_key, now_secs)?;
        self.known_members.insert(member_id.clone());
        self.issued_link_code_count = self.issued_link_code_count.saturating_sub(1);
        self.sync_auth_gate();
        Ok(member_id)
    }

    fn check_enroll_rate_limit(&mut self, remote_id: EndpointId, now_secs: u64) -> bool {
        if let Some(entry) = self.enroll_rate_limits.get(&remote_id) {
            if now_secs.saturating_sub(entry.window_start_secs) < ENROLL_RATE_WINDOW_SECS {
                return entry.failed_attempts < MAX_ENROLL_FAILED_ATTEMPTS;
            }
            self.enroll_rate_limits.remove(&remote_id);
        }
        if self.enroll_rate_limits.len() >= MAX_ENROLL_RATE_ENTRIES {
            self.enroll_rate_limits.retain(|_, win| {
                now_secs.saturating_sub(win.window_start_secs) < ENROLL_RATE_WINDOW_SECS
            });
            if self.enroll_rate_limits.len() >= MAX_ENROLL_RATE_ENTRIES {
                return false;
            }
        }
        true
    }

    fn record_enroll_failure(&mut self, remote_id: EndpointId, now_secs: u64) {
        if self.enroll_rate_limits.len() >= MAX_ENROLL_RATE_ENTRIES
            && !self.enroll_rate_limits.contains_key(&remote_id)
        {
            self.enroll_rate_limits.retain(|_, win| {
                now_secs.saturating_sub(win.window_start_secs) < ENROLL_RATE_WINDOW_SECS
            });
            if self.enroll_rate_limits.len() >= MAX_ENROLL_RATE_ENTRIES {
                // Fail-closed saturation: never evict an active rate-limited peer entry.
                return;
            }
        }
        let entry = self
            .enroll_rate_limits
            .entry(remote_id)
            .or_insert(EnrollRateWindow {
                window_start_secs: now_secs,
                failed_attempts: 0,
            });
        if now_secs.saturating_sub(entry.window_start_secs) >= ENROLL_RATE_WINDOW_SECS {
            entry.window_start_secs = now_secs;
            entry.failed_attempts = 1;
        } else {
            entry.failed_attempts = entry.failed_attempts.saturating_add(1);
        }
    }

    fn redeem_link_code_for_peer(
        &mut self,
        token: &str,
        device_id: &str,
        remote_id: EndpointId,
        now_secs: u64,
    ) -> Result<String, (P2pPoolErrorCode, String)> {
        if !self.check_enroll_rate_limit(remote_id, now_secs) {
            return Err((
                P2pPoolErrorCode::RateLimited,
                "enrollment rate limit exceeded for peer".to_owned(),
            ));
        }
        if device_id.is_empty()
            || device_id.bytes().any(|b| b.is_ascii_control())
            || token.is_empty()
        {
            self.record_enroll_failure(remote_id, now_secs);
            return Err((
                P2pPoolErrorCode::InvalidRequest,
                "device_id and code must be non-empty without control characters".to_owned(),
            ));
        }
        // If `device_id` encodes a 64-hex Ed25519 EndpointId (raw or `ed25519:`-prefixed),
        // it must strictly match the authenticated QUIC `connection.remote_id()`.
        let maybe_hex = device_id.strip_prefix("ed25519:").unwrap_or(device_id);
        if maybe_hex.len() == 64
            && maybe_hex.bytes().all(|b| b.is_ascii_hexdigit())
            && maybe_hex != remote_id.to_string()
        {
            self.record_enroll_failure(remote_id, now_secs);
            return Err((
                P2pPoolErrorCode::LinkCodeRejected,
                format!(
                    "device_id endpoint key does not match authenticated QUIC peer {remote_id}"
                ),
            ));
        }
        if let Some((_, bound_endpoint)) = self.enrolled_device_endpoints.get(device_id)
            && *bound_endpoint != remote_id
        {
            self.record_enroll_failure(remote_id, now_secs);
            return Err((
                P2pPoolErrorCode::LinkCodeRejected,
                format!("device_id '{device_id}' is already bound to a different peer endpoint"),
            ));
        }
        match self.redeem_link_code(token, device_id, now_secs) {
            Ok(member_id) => {
                self.enrolled_device_endpoints
                    .insert(device_id.to_owned(), (member_id.clone(), remote_id));
                self.authorized_endpoints.insert(remote_id);
                self.enroll_rate_limits.remove(&remote_id);
                self.sync_auth_gate();
                Ok(member_id)
            }
            Err(err) => {
                self.record_enroll_failure(remote_id, now_secs);
                Err((P2pPoolErrorCode::LinkCodeRejected, format!("{err:?}")))
            }
        }
    }

    pub fn revoke_device(&mut self, member_id: &str, device_key: &str) {
        self.enrollment.revoke_device(member_id, device_key);
        let matches_member = self
            .enrolled_device_endpoints
            .get(device_key)
            .is_some_and(|(owner, _)| owner == member_id);
        if matches_member
            && let Some((_, endpoint_id)) = self.enrolled_device_endpoints.remove(device_key)
        {
            let still_bound = self
                .enrolled_device_endpoints
                .values()
                .any(|(_, ep)| *ep == endpoint_id);
            if !still_bound {
                self.authorized_endpoints.remove(&endpoint_id);
            }
        }
        self.sync_auth_gate();
    }

    pub fn revoke_member(&mut self, member_id: &str) {
        self.enrollment.revoke_member(member_id);
        let revoked_devices: Vec<(String, EndpointId)> = self
            .enrolled_device_endpoints
            .iter()
            .filter(|(_, (owner, _))| owner == member_id)
            .map(|(dev, (_, ep))| (dev.clone(), *ep))
            .collect();
        for (dev, _) in &revoked_devices {
            self.enrolled_device_endpoints.remove(dev);
        }
        for (_, ep) in revoked_devices {
            let still_bound = self
                .enrolled_device_endpoints
                .values()
                .any(|(_, remaining_ep)| *remaining_ep == ep);
            if !still_bound {
                self.authorized_endpoints.remove(&ep);
            }
        }
        self.sync_auth_gate();
    }

    pub fn register_peer(&mut self, record: RegisteredPeerRecord) {
        self.known_members.insert(record.owner_id.clone());
        self.peers.insert(record.builder_id.clone(), record);
        self.sync_auth_gate();
    }

    pub fn quarantine(&self) -> &EquivocationQuarantine {
        &self.quarantine
    }

    pub fn quarantine_mut(&mut self) -> &mut EquivocationQuarantine {
        &mut self.quarantine
    }

    pub fn sync_quarantine(&mut self, quarantine: EquivocationQuarantine) {
        self.quarantine = quarantine;
        self.sync_auth_gate();
    }

    pub fn credit_ledger(&self) -> &PoolCreditLedger {
        &self.credit_ledger
    }

    pub fn sync_credit_ledger(
        &mut self,
        ledger: PoolCreditLedger,
        members: impl IntoIterator<Item = String>,
    ) {
        for member in members {
            self.known_members.insert(member);
        }
        self.credit_ledger = ledger;
    }

    pub fn record_completed_build(
        &mut self,
        requester: &str,
        worker_owner: &str,
        cpu_secs: u64,
        speed_milli: u64,
    ) {
        self.known_members.insert(requester.to_owned());
        self.known_members.insert(worker_owner.to_owned());
        self.credit_ledger
            .record_completed_build(requester, worker_owner, cpu_secs, speed_milli);
    }

    pub fn status_snapshot(&self) -> PoolStatusSnapshot {
        let active_peers = self
            .peers
            .values()
            .map(|peer| PeerStatusSnapshot {
                builder_id: peer.builder_id.clone(),
                owner_id: peer.owner_id.clone(),
                endpoint_id: peer.endpoint_id.to_string(),
                quarantined: self.quarantine.is_quarantined(&peer.builder_id),
            })
            .collect();
        let quarantined_builders = self
            .quarantine
            .quarantined_builders()
            .iter()
            .cloned()
            .collect();
        let mut credit_ledger = BTreeMap::new();
        for member in &self.known_members {
            credit_ledger.insert(member.clone(), self.credit_ledger.balance(member));
        }
        PoolStatusSnapshot {
            builder_id: self.builder_id.clone(),
            owner_id: self.owner_id.clone(),
            active_peers,
            quarantined_builders,
            lending_cap: LendingCapSnapshot::from(self.lending_cap),
            credit_ledger,
        }
    }
}

/// Iroh [`ProtocolHandler`] serving framed bi-stream RPCs over [`P2P_BUILDER_POOL_ALPN`].
#[derive(Clone, Debug)]
pub struct P2pPoolProtocolHandler {
    state: Arc<Mutex<P2pPoolState>>,
    auth_gate: PeerAuthGate,
    executor: Arc<dyn NarBuildExecutor>,
    bao_executor: Option<Arc<dyn BaoManifestBuildExecutor>>,
    supported_targets: Option<BTreeSet<String>>,
    clock: PoolClock,
    concurrency: Arc<Semaphore>,
    rpc_timeout: Duration,
    max_frame_bytes: usize,
}

impl P2pPoolProtocolHandler {
    pub fn new(state: Arc<Mutex<P2pPoolState>>, executor: Arc<dyn NarBuildExecutor>) -> Self {
        let auth_gate = state
            .try_lock()
            .map(|guard| {
                guard.sync_auth_gate();
                guard.auth_gate()
            })
            .unwrap_or_default();
        Self {
            state,
            auth_gate,
            executor,
            bao_executor: None,
            supported_targets: None,
            clock: PoolClock::system(),
            concurrency: Arc::new(Semaphore::new(DEFAULT_MAX_CONCURRENT_POOL_STREAMS)),
            rpc_timeout: DEFAULT_P2P_POOL_RPC_TIMEOUT,
            max_frame_bytes: DEFAULT_MAX_P2P_POOL_FRAME_BYTES,
        }
    }

    pub fn with_bao_executor(mut self, bao_executor: Arc<dyn BaoManifestBuildExecutor>) -> Self {
        self.bao_executor = Some(bao_executor);
        self
    }

    pub fn with_supported_targets<I, S>(mut self, targets: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.supported_targets = Some(targets.into_iter().map(Into::into).collect());
        self
    }

    pub fn with_clock(mut self, clock: PoolClock) -> Self {
        self.clock = clock;
        self
    }

    pub fn with_rpc_timeout(mut self, rpc_timeout: Duration) -> Self {
        self.rpc_timeout = rpc_timeout;
        self
    }

    pub fn with_max_frame_bytes(mut self, max_frame_bytes: usize) -> Self {
        self.max_frame_bytes = max_frame_bytes;
        self
    }

    pub fn with_max_concurrent_streams(mut self, limit: usize) -> Self {
        self.concurrency = Arc::new(Semaphore::new(limit.max(1)));
        self
    }

    pub fn state(&self) -> Arc<Mutex<P2pPoolState>> {
        Arc::clone(&self.state)
    }

    async fn handle_request(
        &self,
        remote_id: EndpointId,
        request: P2pPoolRequest,
    ) -> P2pPoolResponse {
        match request {
            P2pPoolRequest::EnrollRedeem { code, device_id } => {
                let now_secs = self.clock.now_secs();
                let mut guard = self.state.lock().await;
                match guard.redeem_link_code_for_peer(&code, &device_id, remote_id, now_secs) {
                    Ok(member_id) => P2pPoolResponse::EnrollRedeemed {
                        member_id,
                        device_id,
                    },
                    Err((code, message)) => P2pPoolResponse::Error { code, message },
                }
            }
            P2pPoolRequest::BuildDispatch {
                drv_hash,
                drv_path,
                nar_input_bytes,
            } => {
                let (authorized, builder_id, owner_id) = {
                    let guard = self.state.lock().await;
                    (
                        guard.is_peer_authorized(remote_id),
                        guard.builder_id().to_owned(),
                        guard.owner_id().to_owned(),
                    )
                };
                if !authorized {
                    return P2pPoolResponse::Error {
                        code: P2pPoolErrorCode::Unauthorized,
                        message: format!(
                            "peer {remote_id} is not authorized to dispatch builds on {builder_id}"
                        ),
                    };
                }
                if drv_hash.is_empty() || drv_path.is_empty() {
                    return P2pPoolResponse::Error {
                        code: P2pPoolErrorCode::InvalidRequest,
                        message: "drv_hash and drv_path must be non-empty".to_owned(),
                    };
                }
                match self
                    .executor
                    .execute_build(&drv_hash, &drv_path, &nar_input_bytes)
                    .await
                {
                    Ok(executed) => {
                        let blake3_digest = blake3_hash_hex(&executed.nar_bytes);
                        P2pPoolResponse::BuildArtifact(BuildArtifact {
                            builder_id,
                            owner_id,
                            output_path: executed.output_path,
                            nar_bytes: executed.nar_bytes,
                            blake3_digest,
                        })
                    }
                    Err(err) => P2pPoolResponse::Error {
                        code: P2pPoolErrorCode::BuildFailed,
                        message: err.to_string(),
                    },
                }
            }
            P2pPoolRequest::BaoManifestBuildDispatch {
                manifest,
                inline_input_blobs,
            } => {
                let (authorized, builder_id, owner_id) = {
                    let guard = self.state.lock().await;
                    (
                        guard.is_peer_authorized(remote_id),
                        guard.builder_id().to_owned(),
                        guard.owner_id().to_owned(),
                    )
                };
                if !authorized {
                    return P2pPoolResponse::Error {
                        code: P2pPoolErrorCode::Unauthorized,
                        message: format!(
                            "peer {remote_id} is not authorized to dispatch Bao manifest builds on {builder_id}"
                        ),
                    };
                }
                if let Err(err) = manifest.validate() {
                    return P2pPoolResponse::Error {
                        code: P2pPoolErrorCode::InvalidRequest,
                        message: err.to_string(),
                    };
                }
                if let Some(allowed) = &self.supported_targets
                    && !allowed.contains(&manifest.target_triple)
                {
                    return P2pPoolResponse::Error {
                        code: P2pPoolErrorCode::InvalidRequest,
                        message: format!(
                            "builder does not support target triple `{}`",
                            manifest.target_triple
                        ),
                    };
                }
                if let Err(err) = verify_inline_bao_blobs(
                    &manifest.input_entries,
                    &inline_input_blobs,
                    "client-input",
                ) {
                    return P2pPoolResponse::Error {
                        code: P2pPoolErrorCode::InvalidRequest,
                        message: err.to_string(),
                    };
                }
                let executed = match &self.bao_executor {
                    Some(bao_exec) => {
                        bao_exec
                            .execute_bao_manifest(&manifest, &inline_input_blobs)
                            .await
                    }
                    None => {
                        let serialized_manifest = serde_json::to_vec(&manifest).unwrap_or_default();
                        match self
                            .executor
                            .execute_build(
                                &manifest.unit_id,
                                &manifest.recipe_ref,
                                &serialized_manifest,
                            )
                            .await
                        {
                            Ok(nar_out) => {
                                let logical = format!(
                                    "out/{}/{}/artifact.nar",
                                    manifest.unit_kind.as_str(),
                                    manifest.target_triple
                                );
                                match compute_bao_cas_entry(logical, &nar_out.nar_bytes) {
                                    Ok(entry) => {
                                        let mut blobs = BTreeMap::new();
                                        blobs
                                            .insert(entry.blake3_digest.clone(), nar_out.nar_bytes);
                                        Ok(ExecutedBaoManifestBuild {
                                            output_entries: vec![entry],
                                            inline_output_blobs: blobs,
                                        })
                                    }
                                    Err(err) => Err(err),
                                }
                            }
                            Err(err) => Err(err),
                        }
                    }
                };
                match executed {
                    Ok(built) => match BaoBuildOutputManifest::new(
                        builder_id,
                        owner_id,
                        manifest.unit_id,
                        manifest.target_triple,
                        manifest.manifest_digest,
                        built.output_entries,
                    ) {
                        Ok(receipt) => {
                            P2pPoolResponse::BaoManifestBuildResult(BaoManifestBuildResult {
                                receipt,
                                inline_output_blobs: built.inline_output_blobs,
                            })
                        }
                        Err(err) => P2pPoolResponse::Error {
                            code: P2pPoolErrorCode::Internal,
                            message: err.to_string(),
                        },
                    },
                    Err(err) => P2pPoolResponse::Error {
                        code: P2pPoolErrorCode::BuildFailed,
                        message: err.to_string(),
                    },
                }
            }
            P2pPoolRequest::PoolStatus => {
                let guard = self.state.lock().await;
                if !guard.is_peer_authorized(remote_id) {
                    return P2pPoolResponse::Error {
                        code: P2pPoolErrorCode::Unauthorized,
                        message: format!("peer {remote_id} is not authorized to query PoolStatus"),
                    };
                }
                P2pPoolResponse::PoolStatus(guard.status_snapshot())
            }
        }
    }
}

impl ProtocolHandler for P2pPoolProtocolHandler {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let remote_id = connection.remote_id();
        let permitted = {
            let guard = self.state.lock().await;
            guard.is_connection_permitted(remote_id)
        };
        if !permitted {
            connection.close(403u32.into(), b"peer denied");
            return Err(AcceptError::from_err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!("unauthorized p2p pool peer {remote_id}"),
            )));
        }

        let mut tasks = JoinSet::new();
        let closed = connection.closed();
        tokio::pin!(closed);
        loop {
            tokio::select! {
                _ = &mut closed => break,
                _ = tasks.join_next(), if !tasks.is_empty() => {}
                accepted = connection.accept_bi() => {
                    let Ok((mut send, mut recv)) = accepted else {
                        break;
                    };
                    let Ok(permit) = self.concurrency.clone().try_acquire_owned() else {
                        let _ = send.reset(0u32.into());
                        let _ = recv.stop(0u32.into());
                        continue;
                    };
                    let handler = self.clone();
                    tasks.spawn(async move {
                        let outcome = timeout(handler.rpc_timeout, async {
                            let response = match read_framed_message::<P2pPoolRequest>(
                                &mut recv,
                                handler.max_frame_bytes,
                            )
                            .await
                            {
                                Ok(req) => handler.handle_request(remote_id, req).await,
                                Err(P2pPoolError::FrameTooLarge { len, max }) => {
                                    P2pPoolResponse::Error {
                                        code: P2pPoolErrorCode::FrameTooLarge,
                                        message: format!("frame length {len} exceeds maximum {max}"),
                                    }
                                }
                                Err(err) => P2pPoolResponse::Error {
                                    code: P2pPoolErrorCode::InvalidRequest,
                                    message: err.to_string(),
                                },
                            };
                            write_framed_message(&mut send, &response, handler.max_frame_bytes).await?;
                            send.finish().map_err(|err| P2pPoolError::Transport(err.to_string()))?;
                            Ok::<(), P2pPoolError>(())
                        })
                        .await;
                        drop(permit);
                        match outcome {
                            Ok(Ok(())) => {
                                let _acknowledged = send.stopped().await;
                            }
                            Ok(Err(_)) | Err(_) => {
                                let _ = send.reset(0u32.into());
                                let _ = recv.stop(0u32.into());
                            }
                        }
                    });
                }
            }
        }
        tasks.abort_all();
        while tasks.join_next().await.is_some() {}
        Ok(())
    }
}

/// Spawn an Iroh [`Router`] serving [`P2P_BUILDER_POOL_ALPN`] on `endpoint`, wrapped with
/// fail-closed [`AccessLimit`] peer authorization.
pub fn spawn_p2p_pool_router(endpoint: Endpoint, handler: P2pPoolProtocolHandler) -> Router {
    let auth_gate = handler.auth_gate.clone();
    Router::builder(endpoint)
        .accept(
            P2P_BUILDER_POOL_ALPN,
            AccessLimit::new(handler, move |peer| auth_gate.admits_connection(peer)),
        )
        .spawn()
}

/// Peer dial target supporting both production relay-first NAT rendezvous and direct/loopback
/// addresses (still routed through [`ResilientPeerDialer`] with active 2s liveness eviction).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PeerDialTarget {
    /// Strip direct IPs and rendezvous on `relay_url` first via [`relay_only_endpoint_addr`].
    RelayFirst {
        peer_id: EndpointId,
        relay_url: RelayUrl,
    },
    /// Dial an explicit `EndpointAddr` (e.g., loopback integration tests or private LAN links).
    DirectAddr(EndpointAddr),
}

impl PeerDialTarget {
    pub fn peer_id(&self) -> EndpointId {
        match self {
            Self::RelayFirst { peer_id, .. } => *peer_id,
            Self::DirectAddr(addr) => addr.id,
        }
    }

    pub fn to_endpoint_addr(&self) -> EndpointAddr {
        match self {
            Self::RelayFirst { peer_id, relay_url } => {
                relay_only_endpoint_addr(*peer_id, relay_url.clone())
            }
            Self::DirectAddr(addr) => addr.clone(),
        }
    }
}

/// Builder peer entry used by [`QuorumBuildCoordinator`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PoolPeer {
    pub builder_id: String,
    pub owner_id: String,
    pub target: PeerDialTarget,
}

/// Framed bi-stream RPC client backed by [`ResilientPeerDialer`] on [`P2P_BUILDER_POOL_ALPN`].
#[derive(Clone, Debug)]
pub struct P2pPoolClient {
    dialer: ResilientPeerDialer,
    rpc_timeout: Duration,
    max_frame_bytes: usize,
}

impl P2pPoolClient {
    pub fn new(endpoint: Endpoint) -> Self {
        Self {
            dialer: ResilientPeerDialer::new(endpoint, P2P_BUILDER_POOL_ALPN.to_vec()),
            rpc_timeout: DEFAULT_P2P_POOL_RPC_TIMEOUT,
            max_frame_bytes: DEFAULT_MAX_P2P_POOL_FRAME_BYTES,
        }
    }

    pub fn with_dialer(dialer: ResilientPeerDialer) -> Self {
        Self {
            dialer,
            rpc_timeout: DEFAULT_P2P_POOL_RPC_TIMEOUT,
            max_frame_bytes: DEFAULT_MAX_P2P_POOL_FRAME_BYTES,
        }
    }

    pub fn with_rpc_timeout(mut self, rpc_timeout: Duration) -> Self {
        self.rpc_timeout = rpc_timeout;
        self
    }

    pub fn with_max_frame_bytes(mut self, max_frame_bytes: usize) -> Self {
        self.max_frame_bytes = max_frame_bytes;
        self
    }

    pub fn dialer(&self) -> &ResilientPeerDialer {
        &self.dialer
    }

    pub async fn exchange(
        &self,
        target: &PeerDialTarget,
        request: &P2pPoolRequest,
    ) -> Result<P2pPoolResponse, P2pPoolError> {
        let (mut send, mut recv) = match target {
            PeerDialTarget::RelayFirst { peer_id, relay_url } => {
                self.dialer
                    .open_bi_relay_first(*peer_id, relay_url.clone())
                    .await?
            }
            PeerDialTarget::DirectAddr(addr) => self.dialer.open_bi_addr(addr.clone()).await?,
        };
        timeout(self.rpc_timeout, async {
            write_framed_message(&mut send, request, self.max_frame_bytes).await?;
            send.finish()
                .map_err(|err| P2pPoolError::Transport(err.to_string()))?;
            read_framed_message::<P2pPoolResponse>(&mut recv, self.max_frame_bytes).await
        })
        .await
        .map_err(|_| P2pPoolError::Deadline)?
    }

    pub async fn enroll_redeem(
        &self,
        target: &PeerDialTarget,
        code: &str,
        device_id: &str,
    ) -> Result<String, P2pPoolError> {
        let response = self
            .exchange(
                target,
                &P2pPoolRequest::EnrollRedeem {
                    code: code.to_owned(),
                    device_id: device_id.to_owned(),
                },
            )
            .await?;
        match response {
            P2pPoolResponse::EnrollRedeemed { member_id, .. } => Ok(member_id),
            P2pPoolResponse::Error { code, message } => {
                if code == P2pPoolErrorCode::LinkCodeRejected
                    && let Some(parsed) = parse_link_code_error(&message)
                {
                    return Err(P2pPoolError::LinkCode(parsed));
                }
                Err(P2pPoolError::RemoteError { code, message })
            }
            other => Err(P2pPoolError::InvalidResponse(format!(
                "expected EnrollRedeemed, got {other:?}"
            ))),
        }
    }

    pub async fn build_dispatch(
        &self,
        target: &PeerDialTarget,
        drv_hash: &str,
        drv_path: &str,
        nar_input_bytes: &[u8],
    ) -> Result<BuildArtifact, P2pPoolError> {
        let response = self
            .exchange(
                target,
                &P2pPoolRequest::BuildDispatch {
                    drv_hash: drv_hash.to_owned(),
                    drv_path: drv_path.to_owned(),
                    nar_input_bytes: nar_input_bytes.to_vec(),
                },
            )
            .await?;
        match response {
            P2pPoolResponse::BuildArtifact(artifact) => Ok(artifact),
            P2pPoolResponse::Error { code, message } => {
                Err(P2pPoolError::RemoteError { code, message })
            }
            other => Err(P2pPoolError::InvalidResponse(format!(
                "expected BuildArtifact, got {other:?}"
            ))),
        }
    }

    pub async fn pool_status(
        &self,
        target: &PeerDialTarget,
    ) -> Result<PoolStatusSnapshot, P2pPoolError> {
        let response = self.exchange(target, &P2pPoolRequest::PoolStatus).await?;
        match response {
            P2pPoolResponse::PoolStatus(snapshot) => Ok(snapshot),
            P2pPoolResponse::Error { code, message } => {
                Err(P2pPoolError::RemoteError { code, message })
            }
            other => Err(P2pPoolError::InvalidResponse(format!(
                "expected PoolStatus, got {other:?}"
            ))),
        }
    }

    /// Dispatch a remote Bao CAS build manifest over Iroh P2P QUIC without SSH `nix copy`
    /// and fail-closed verify the returned output manifest digest and inline Bao blob integrity.
    pub async fn dispatch_bao_manifest_build(
        &self,
        target: &PeerDialTarget,
        manifest: &BaoBuildDispatchManifest,
        inline_input_blobs: &BTreeMap<String, Vec<u8>>,
    ) -> Result<BaoManifestBuildResult, P2pPoolError> {
        manifest.validate()?;
        verify_inline_bao_blobs(&manifest.input_entries, inline_input_blobs, "client-input")?;
        let response = self
            .exchange(
                target,
                &P2pPoolRequest::BaoManifestBuildDispatch {
                    manifest: manifest.clone(),
                    inline_input_blobs: inline_input_blobs.clone(),
                },
            )
            .await?;
        match response {
            P2pPoolResponse::BaoManifestBuildResult(result) => {
                result.receipt.validate_for_request(manifest)?;
                verify_inline_bao_blobs(
                    &result.receipt.output_entries,
                    &result.inline_output_blobs,
                    &result.receipt.builder_id,
                )?;
                Ok(result)
            }
            P2pPoolResponse::Error { code, message } => {
                Err(P2pPoolError::RemoteError { code, message })
            }
            other => Err(P2pPoolError::InvalidResponse(format!(
                "expected BaoManifestBuildResult, got {other:?}"
            ))),
        }
    }

    /// Walk a deterministic ranked sequence of `(host_id, PeerDialTarget)` assignments (for
    /// example primary + fallbacks produced by the Liquid Build Dispatcher) over live Iroh P2P
    /// QUIC, failing over automatically when an earlier peer rejects, times out, or fails
    /// integrity verification.
    pub async fn dispatch_bao_manifest_with_fallback(
        &self,
        ranked_targets: &[(String, PeerDialTarget)],
        manifest: &BaoBuildDispatchManifest,
        inline_input_blobs: &BTreeMap<String, Vec<u8>>,
    ) -> Result<(String, BaoManifestBuildResult), P2pPoolError> {
        if ranked_targets.is_empty() {
            return Err(P2pPoolError::InvalidRequest(
                "ranked_targets must be non-empty".to_owned(),
            ));
        }
        manifest.validate()?;
        let mut last_error: Option<P2pPoolError> = None;
        for (host_id, target) in ranked_targets {
            match self
                .dispatch_bao_manifest_build(target, manifest, inline_input_blobs)
                .await
            {
                Ok(result) => {
                    if !host_id.is_empty() && result.receipt.builder_id != *host_id {
                        last_error = Some(P2pPoolError::IdentityMismatch {
                            expected_builder: host_id.clone(),
                            actual_builder: result.receipt.builder_id,
                            expected_owner: String::new(),
                            actual_owner: result.receipt.owner_id,
                        });
                        continue;
                    }
                    return Ok((host_id.clone(), result));
                }
                Err(err) => {
                    last_error = Some(err);
                }
            }
        }
        Err(last_error.unwrap_or_else(|| {
            P2pPoolError::Transport("all ranked Liquid Build peers failed".to_owned())
        }))
    }
}

/// Verified bit-for-bit quorum build outcome returned by [`QuorumBuildCoordinator`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QuorumBuildResult {
    pub artifact: BuildArtifact,
    pub verified_builders: Vec<String>,
    pub blake3_digest: String,
    pub digest_bytes: [u8; 32],
}

/// Zero-trust quorum build coordinator that dispatches derivations to distinct-owner peers over
/// [`ResilientPeerDialer`], verifies bit-for-bit BLAKE3 equality across quorum outputs,
/// immediately quarantines equivocating peers via [`EquivocationQuarantine`], and records
/// fairness credits via [`PoolCreditLedger`].
#[derive(Clone, Debug)]
pub struct QuorumBuildCoordinator {
    client: P2pPoolClient,
    requester_id: String,
    min_distinct_owners: usize,
    quarantine: Arc<Mutex<EquivocationQuarantine>>,
    credit_ledger: Arc<Mutex<PoolCreditLedger>>,
}

impl QuorumBuildCoordinator {
    pub fn new(
        client: P2pPoolClient,
        requester_id: impl Into<String>,
        min_distinct_owners: usize,
    ) -> Result<Self, P2pPoolError> {
        if min_distinct_owners < MIN_QUORUM_DISTINCT_OWNERS {
            return Err(P2pPoolError::InvalidQuorumThreshold {
                requested: min_distinct_owners,
                minimum: MIN_QUORUM_DISTINCT_OWNERS,
            });
        }
        let requester_id = requester_id.into();
        if requester_id.is_empty() {
            return Err(P2pPoolError::InvalidRequest(
                "requester_id must be non-empty".to_owned(),
            ));
        }
        Ok(Self {
            client,
            requester_id,
            min_distinct_owners,
            quarantine: Arc::new(Mutex::new(EquivocationQuarantine::new())),
            credit_ledger: Arc::new(Mutex::new(PoolCreditLedger::new())),
        })
    }

    pub fn client(&self) -> &P2pPoolClient {
        &self.client
    }

    pub async fn is_quarantined(&self, builder_id: &str) -> bool {
        self.quarantine.lock().await.is_quarantined(builder_id)
    }

    pub async fn quarantined_builders(&self) -> Vec<String> {
        self.quarantine
            .lock()
            .await
            .quarantined_builders()
            .iter()
            .cloned()
            .collect()
    }

    pub async fn credit_balance(&self, member_id: &str) -> i64 {
        self.credit_ledger.lock().await.balance(member_id)
    }

    pub async fn quarantine_snapshot(&self) -> EquivocationQuarantine {
        self.quarantine.lock().await.clone()
    }

    pub async fn credit_ledger_snapshot(&self) -> PoolCreditLedger {
        self.credit_ledger.lock().await.clone()
    }

    /// Select `min_distinct_owners` eligible non-quarantined peers with strictly distinct
    /// `owner_id`s and `builder_id`s.
    pub async fn select_quorum_peers(
        &self,
        peers: &[PoolPeer],
    ) -> Result<Vec<PoolPeer>, P2pPoolError> {
        self.select_quorum_peers_with_min(peers, self.min_distinct_owners)
            .await
    }

    /// Select `required` (clamped at least `self.min_distinct_owners`) eligible non-quarantined
    /// peers with strictly distinct `owner_id`s and `builder_id`s.
    pub async fn select_quorum_peers_with_min(
        &self,
        peers: &[PoolPeer],
        required: usize,
    ) -> Result<Vec<PoolPeer>, P2pPoolError> {
        let required = required.max(self.min_distinct_owners);
        let quarantine = self.quarantine.lock().await;
        let mut selected = Vec::with_capacity(required);
        let mut seen_owners = BTreeSet::new();
        let mut seen_builders = BTreeSet::new();
        let mut first_quarantined: Option<String> = None;

        for peer in peers {
            if quarantine.is_quarantined(&peer.builder_id) {
                if first_quarantined.is_none() {
                    first_quarantined = Some(peer.builder_id.clone());
                }
                continue;
            }
            if !seen_builders.insert(peer.builder_id.clone()) {
                continue;
            }
            if !seen_owners.insert(peer.owner_id.clone()) {
                continue;
            }
            selected.push(peer.clone());
            if selected.len() == required {
                break;
            }
        }

        if selected.len() < required {
            if let Some(builder_id) = first_quarantined {
                return Err(P2pPoolError::QuarantinedBuilder { builder_id });
            }
            return Err(P2pPoolError::InsufficientDistinctOwners {
                required,
                available: selected.len(),
            });
        }
        Ok(selected)
    }

    /// Dispatch `(drv_hash, drv_path, nar_input_bytes)` concurrently to distinct-owner peers,
    /// validate every returned artifact's BLAKE3 digest locally, verify bit-for-bit equality
    /// across all quorum outputs, quarantine any equivocating builders immediately, and update
    /// the credit ledger on unanimous match.
    pub async fn dispatch_quorum_build(
        &self,
        peers: &[PoolPeer],
        drv_hash: &str,
        drv_path: &str,
        nar_input_bytes: &[u8],
    ) -> Result<QuorumBuildResult, P2pPoolError> {
        self.dispatch_quorum_build_with_min(
            peers,
            drv_hash,
            drv_path,
            nar_input_bytes,
            self.min_distinct_owners,
        )
        .await
    }

    /// Dispatch `(drv_hash, drv_path, nar_input_bytes)` concurrently to at least
    /// `required.max(self.min_distinct_owners)` distinct-owner peers.
    pub async fn dispatch_quorum_build_with_min(
        &self,
        peers: &[PoolPeer],
        drv_hash: &str,
        drv_path: &str,
        nar_input_bytes: &[u8],
        required: usize,
    ) -> Result<QuorumBuildResult, P2pPoolError> {
        if drv_hash.is_empty() || drv_path.is_empty() {
            return Err(P2pPoolError::InvalidRequest(
                "drv_hash and drv_path must be non-empty".to_owned(),
            ));
        }
        let selected = self.select_quorum_peers_with_min(peers, required).await?;

        let mut join_set = JoinSet::new();
        for (idx, peer) in selected.iter().cloned().enumerate() {
            let client = self.client.clone();
            let hash = drv_hash.to_owned();
            let path = drv_path.to_owned();
            let input = nar_input_bytes.to_vec();
            join_set.spawn(async move {
                let result = client
                    .build_dispatch(&peer.target, &hash, &path, &input)
                    .await;
                (idx, peer, result)
            });
        }

        let mut collected: Vec<(usize, PoolPeer, BuildArtifact, [u8; 32])> =
            Vec::with_capacity(selected.len());
        while let Some(joined) = join_set.join_next().await {
            let (idx, peer, result) = joined
                .map_err(|err| P2pPoolError::Transport(format!("dispatch join error: {err}")))?;
            let artifact = result?;
            if artifact.builder_id != peer.builder_id || artifact.owner_id != peer.owner_id {
                return Err(P2pPoolError::IdentityMismatch {
                    expected_builder: peer.builder_id,
                    actual_builder: artifact.builder_id,
                    expected_owner: peer.owner_id,
                    actual_owner: artifact.owner_id,
                });
            }
            let computed = blake3_hash_hex(&artifact.nar_bytes);
            if computed != artifact.blake3_digest {
                return Err(P2pPoolError::DigestMismatch {
                    builder_id: peer.builder_id,
                    claimed: artifact.blake3_digest,
                    computed,
                });
            }
            let digest_bytes = parse_blake3_hex(&computed).ok_or_else(|| {
                P2pPoolError::InvalidResponse(format!("non-canonical blake3 digest: {computed}"))
            })?;
            collected.push((idx, peer, artifact, digest_bytes));
        }

        collected.sort_by_key(|(idx, _, _, _)| *idx);
        let Some(((_, anchor_peer, anchor_artifact, anchor_digest), rest)) =
            collected.split_first()
        else {
            return Err(P2pPoolError::InsufficientDistinctOwners {
                required: self.min_distinct_owners,
                available: 0,
            });
        };

        let mut verified_builders = Vec::with_capacity(collected.len());
        verified_builders.push(anchor_peer.builder_id.clone());

        let mut evict_endpoints: Vec<EndpointId> = Vec::new();
        {
            let mut quarantine = self.quarantine.lock().await;
            for (_, other_peer, other_artifact, other_digest) in rest {
                match quarantine.verify_pair(
                    &anchor_peer.builder_id,
                    *anchor_digest,
                    &other_peer.builder_id,
                    *other_digest,
                ) {
                    QuorumCheckVerdict::VerifiedBitForBit { output_digest } => {
                        if output_digest != *anchor_digest
                            || other_artifact.nar_bytes != anchor_artifact.nar_bytes
                        {
                            // Defensive double-check on raw NAR bytes.
                            let _ = quarantine.verify_pair(
                                &anchor_peer.builder_id,
                                [0x00; 32],
                                &other_peer.builder_id,
                                [0xFF; 32],
                            );
                            evict_endpoints.push(anchor_peer.target.peer_id());
                            evict_endpoints.push(other_peer.target.peer_id());
                            drop(quarantine);
                            for ep in evict_endpoints {
                                self.client.dialer().evict_peer(ep).await;
                            }
                            return Err(P2pPoolError::EquivocationDetected {
                                builder_a: anchor_peer.builder_id.clone(),
                                builder_b: other_peer.builder_id.clone(),
                            });
                        }
                        verified_builders.push(other_peer.builder_id.clone());
                    }
                    QuorumCheckVerdict::EquivocationDetected {
                        builder_a,
                        builder_b,
                    } => {
                        evict_endpoints.push(anchor_peer.target.peer_id());
                        evict_endpoints.push(other_peer.target.peer_id());
                        drop(quarantine);
                        for ep in evict_endpoints {
                            self.client.dialer().evict_peer(ep).await;
                        }
                        return Err(P2pPoolError::EquivocationDetected {
                            builder_a,
                            builder_b,
                        });
                    }
                    QuorumCheckVerdict::QuarantinedBuilderRejected { builder } => {
                        return Err(P2pPoolError::QuarantinedBuilder {
                            builder_id: builder,
                        });
                    }
                    QuorumCheckVerdict::SameBuilderRejected => {
                        return Err(P2pPoolError::SameBuilderRejected);
                    }
                }
            }
        }

        {
            let mut ledger = self.credit_ledger.lock().await;
            for (_, peer, _, _) in &collected {
                ledger.record_completed_build(&self.requester_id, &peer.owner_id, 1, 1_000);
            }
        }

        let blake3_digest = anchor_artifact.blake3_digest.clone();
        Ok(QuorumBuildResult {
            artifact: anchor_artifact.clone(),
            verified_builders,
            blake3_digest,
            digest_bytes: *anchor_digest,
        })
    }
}

fn map_p2p_wire_error(err: FramedWireError, max_frame_bytes: usize) -> P2pPoolError {
    match err {
        FramedWireError::Serialize(msg) => P2pPoolError::InvalidRequest(msg),
        FramedWireError::Deserialize(msg) => P2pPoolError::InvalidResponse(msg),
        FramedWireError::FrameTooLarge { len, .. } => match usize::try_from(len) {
            Ok(actual) => P2pPoolError::FrameTooLarge {
                len: actual,
                max: max_frame_bytes,
            },
            Err(_) => P2pPoolError::Transport(format!("frame length {len} exceeds platform usize")),
        },
        FramedWireError::Transport(msg) | FramedWireError::Protocol(msg) => {
            P2pPoolError::Transport(msg)
        }
    }
}

/// Write a length-prefixed JSON frame onto a QUIC [`SendStream`].
pub async fn write_framed_message<T: Serialize>(
    send: &mut SendStream,
    message: &T,
    max_frame_bytes: usize,
) -> Result<(), P2pPoolError> {
    let max_u64 = u64::try_from(max_frame_bytes).map_err(|_| P2pPoolError::FrameTooLarge {
        len: usize::MAX,
        max: max_frame_bytes,
    })?;
    write_framed_json(send, message, max_u64)
        .await
        .map_err(|err| map_p2p_wire_error(err, max_frame_bytes))
}

/// Read a length-prefixed JSON frame from a QUIC [`RecvStream`], rejecting oversized or trailing frames.
pub async fn read_framed_message<T: DeserializeOwned>(
    recv: &mut RecvStream,
    max_frame_bytes: usize,
) -> Result<T, P2pPoolError> {
    let max_u64 = u64::try_from(max_frame_bytes).map_err(|_| P2pPoolError::FrameTooLarge {
        len: usize::MAX,
        max: max_frame_bytes,
    })?;
    read_bounded_json_frame(recv, max_u64)
        .await
        .map_err(|err| map_p2p_wire_error(err, max_frame_bytes))
}

/// Parse a canonical 64-char lowercase hex BLAKE3 digest into 32 raw bytes.
pub fn parse_blake3_hex(hex: &str) -> Option<[u8; 32]> {
    decode_hex_32_lower(hex)
}

fn parse_link_code_error(message: &str) -> Option<LinkCodeError> {
    match message {
        "EmptyIdentity" => Some(LinkCodeError::EmptyIdentity),
        "UnknownCode" => Some(LinkCodeError::UnknownCode),
        "Expired" => Some(LinkCodeError::Expired),
        "AlreadyRedeemed" => Some(LinkCodeError::AlreadyRedeemed),
        "MemberRevoked" => Some(LinkCodeError::MemberRevoked),
        "DeviceLimitExceeded" => Some(LinkCodeError::DeviceLimitExceeded),
        _ => None,
    }
}

/// Default Unix domain socket shared between `kiln pool daemon`, `kiln pool`, and `mantle-p2p-hook`.
pub const DEFAULT_P2P_POOL_SOCKET: &str = "/run/p2p-builder-pool/socket";

/// Default pool name when none is explicitly configured.
pub const DEFAULT_P2P_POOL_NAME: &str = "default";

/// Persisted 32-byte Ed25519 Iroh secret key filename inside `--state-dir` / `$STATE_DIRECTORY`.
pub const IROH_SECRET_KEY_FILENAME: &str = "iroh-secret.key";

/// Maximum JSON-line RPC payload accepted on the daemon's local Unix domain socket (16 MiB).
pub const MAX_DAEMON_UNIX_RPC_BYTES: usize = 16 * 1024 * 1024;

/// Default periodic background Iroh peer reachability probe interval.
pub const DEFAULT_PEER_PROBE_INTERVAL: Duration = Duration::from_secs(15);

/// Default per-peer Iroh `PoolStatus` reachability probe timeout.
pub const DEFAULT_PEER_PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// Zero-trust admission mode matching `onix-core/modules/p2p-builder-pool/schema.ncl` and `mantle-p2p-hook`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum P2pPoolAdmissionMode {
    #[default]
    Quorum,
    TrustedFleet,
    ReplayVerified,
}

impl P2pPoolAdmissionMode {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "quorum" => Ok(Self::Quorum),
            "trusted-fleet" => Ok(Self::TrustedFleet),
            "replay-verified" => Ok(Self::ReplayVerified),
            other => Err(format!(
                "invalid --admission-mode '{other}': expected quorum, trusted-fleet, or replay-verified"
            )),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Quorum => "quorum",
            Self::TrustedFleet => "trusted-fleet",
            Self::ReplayVerified => "replay-verified",
        }
    }
}

/// Lending resource cap configuration matching `onix-core/modules/p2p-builder-pool/default.nix`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct P2pPoolLendConfig {
    pub cpus: u16,
    pub memory: String,
    pub jobs: u16,
}

impl Default for P2pPoolLendConfig {
    fn default() -> Self {
        Self {
            cpus: 4,
            memory: "8G".to_owned(),
            jobs: 1,
        }
    }
}

impl P2pPoolLendConfig {
    pub fn memory_mib(&self) -> Result<u32, String> {
        parse_memory_mib(&self.memory)
    }

    pub fn to_lending_cap(&self) -> Result<LendingCapSpec, P2pPoolError> {
        let memory_mib = self.memory_mib().map_err(P2pPoolError::InvalidRequest)?;
        let spec = LendingCapSpec {
            cpus: self.cpus,
            memory_mib,
            max_jobs: self.jobs,
        };
        spec.validate()?;
        Ok(spec)
    }
}

/// Parse a systemd-style memory limit string (e.g. `8G`, `4096M`, `512MiB`, `16GiB`) into MiB.
pub fn parse_memory_mib(raw: &str) -> Result<u32, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("--memory must be non-empty".to_owned());
    }
    let split_idx = trimmed
        .find(|ch: char| !ch.is_ascii_digit())
        .unwrap_or(trimmed.len());
    let (digits, unit) = trimmed.split_at(split_idx);
    if digits.is_empty() {
        return Err(format!("invalid --memory '{raw}': missing numeric prefix"));
    }
    let amount = digits
        .parse::<u64>()
        .map_err(|err| format!("invalid --memory '{raw}': {err}"))?;
    let unit_lower = unit.trim().to_ascii_lowercase();
    let mib: u64 = match unit_lower.as_str() {
        "" | "m" | "mb" | "mib" => amount,
        "g" | "gb" | "gib" => amount
            .checked_mul(1024)
            .ok_or_else(|| format!("--memory '{raw}' overflows MiB"))?,
        "t" | "tb" | "tib" => amount
            .checked_mul(1024 * 1024)
            .ok_or_else(|| format!("--memory '{raw}' overflows MiB"))?,
        "k" | "kb" | "kib" => amount / 1024,
        other => {
            return Err(format!(
                "invalid --memory unit '{other}' in '{raw}': expected K, M, G, or T"
            ));
        }
    };
    u32::try_from(mib).map_err(|_| format!("--memory '{raw}' exceeds u32 MiB range"))
}

/// Parsed CLI `--peer=<endpoint_id>@<ip>:<port>` override (also supporting optional
/// `<builder_id>=<endpoint_id>@<ip>:<port>` or `<builder_id>:<owner_id>=<endpoint_id>@<ip>:<port>`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PeerCliSpec {
    pub builder_id: Option<String>,
    pub owner_id: Option<String>,
    pub endpoint_id: EndpointId,
    pub socket_addr: SocketAddr,
}

impl PeerCliSpec {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        let Some((lhs, addr_str)) = trimmed.rsplit_once('@') else {
            return Err(format!(
                "invalid --peer '{raw}': expected <endpoint_id>@<ip>:<port>"
            ));
        };
        let socket_addr: SocketAddr = addr_str.trim().parse().map_err(|err| {
            format!("invalid socket address '{addr_str}' in --peer '{raw}': {err}")
        })?;
        let (builder_id, owner_id, ep_raw) = if let Some((id_part, ep_part)) = lhs.split_once('=') {
            let id_trimmed = id_part.trim();
            if id_trimmed.is_empty() {
                return Err(format!("empty builder id before '=' in --peer '{raw}'"));
            }
            if let Some((builder, owner)) = id_trimmed.split_once(':') {
                if builder.trim().is_empty() || owner.trim().is_empty() {
                    return Err(format!("invalid builder:owner prefix in --peer '{raw}'"));
                }
                (
                    Some(builder.trim().to_owned()),
                    Some(owner.trim().to_owned()),
                    ep_part.trim(),
                )
            } else {
                (Some(id_trimmed.to_owned()), None, ep_part.trim())
            }
        } else {
            (None, None, lhs.trim())
        };
        let ep_clean = ep_raw.strip_prefix("iroh://").unwrap_or(ep_raw);
        let endpoint_id: EndpointId = ep_clean.parse().map_err(|err| {
            format!("invalid Iroh EndpointId '{ep_raw}' in --peer '{raw}': {err}")
        })?;
        Ok(Self {
            builder_id,
            owner_id,
            endpoint_id,
            socket_addr,
        })
    }
}

/// Configuration for the live Iroh QUIC P2P Builder Pool daemon (`kiln pool daemon`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct P2pPoolDaemonConfig {
    pub socket_path: PathBuf,
    pub group: String,
    pub pool: String,
    pub builder_id: Option<String>,
    pub owner_id: Option<String>,
    pub admission_mode: P2pPoolAdmissionMode,
    pub quorum_min_builders: u8,
    pub relay_url: Option<String>,
    pub bind_ip: IpAddr,
    pub listen_port: u16,
    pub peer_port: Option<u16>,
    pub iroh_secret_key: Option<PathBuf>,
    pub executor_kind: P2pPoolExecutorKind,
    pub mantle_bin: PathBuf,
    pub nix_store_bin: PathBuf,
    pub state_dir: Option<PathBuf>,
    pub peers_file: Option<PathBuf>,
    pub peers: Vec<PeerCliSpec>,
    pub trusted_builder_keys: BTreeSet<String>,
    pub lend: Option<P2pPoolLendConfig>,
    pub initial_speed_milli: u64,
    pub peer_probe_timeout: Duration,
    pub probe_interval: Duration,
    pub rpc_timeout: Duration,
}

impl Default for P2pPoolDaemonConfig {
    fn default() -> Self {
        Self {
            socket_path: PathBuf::from(DEFAULT_P2P_POOL_SOCKET),
            group: "wheel".to_owned(),
            pool: DEFAULT_P2P_POOL_NAME.to_owned(),
            builder_id: None,
            owner_id: None,
            admission_mode: P2pPoolAdmissionMode::Quorum,
            quorum_min_builders: 2,
            relay_url: None,
            bind_ip: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            listen_port: 0,
            peer_port: None,
            iroh_secret_key: None,
            executor_kind: P2pPoolExecutorKind::Auto,
            mantle_bin: PathBuf::from("mantle"),
            nix_store_bin: PathBuf::from("nix-store"),
            state_dir: None,
            peers_file: None,
            peers: Vec::new(),
            trusted_builder_keys: BTreeSet::new(),
            lend: None,
            initial_speed_milli: 1_000,
            peer_probe_timeout: DEFAULT_PEER_PROBE_TIMEOUT,
            probe_interval: DEFAULT_PEER_PROBE_INTERVAL,
            rpc_timeout: DEFAULT_P2P_POOL_RPC_TIMEOUT,
        }
    }
}

impl P2pPoolDaemonConfig {
    /// Enforce fail-closed startup invariants matching `onix-core/modules/p2p-builder-pool/default.nix`.
    pub fn validate(&self) -> Result<(), String> {
        if self.socket_path.as_os_str().is_empty() {
            return Err("--socket must be non-empty".to_owned());
        }
        if self.group.trim().is_empty() {
            return Err("--group must be non-empty".to_owned());
        }
        if self.pool.trim().is_empty() {
            return Err("--pool must be non-empty".to_owned());
        }
        if self.peer_port == Some(0) {
            return Err("--peer-port must be in 1..=65535".to_owned());
        }
        if let Some(ref key_path) = self.iroh_secret_key
            && key_path.as_os_str().is_empty()
        {
            return Err("--iroh-secret-key must be non-empty".to_owned());
        }
        if self.mantle_bin.as_os_str().is_empty() {
            return Err("--mantle-bin must be non-empty".to_owned());
        }
        if self.nix_store_bin.as_os_str().is_empty() {
            return Err("--nix-store-bin must be non-empty".to_owned());
        }
        if self.admission_mode == P2pPoolAdmissionMode::Quorum && self.quorum_min_builders < 2 {
            return Err(
                "admission-mode='quorum' requires --quorum-min-builders >= 2 (fail-closed zero-trust boundary)"
                    .to_owned(),
            );
        }
        if self.admission_mode == P2pPoolAdmissionMode::TrustedFleet
            && self.trusted_builder_keys.is_empty()
        {
            return Err(
                "admission-mode='trusted-fleet' requires at least one --trusted-builder-key"
                    .to_owned(),
            );
        }
        if let Some(ref relay) = self.relay_url {
            relay
                .parse::<RelayUrl>()
                .map_err(|err| format!("invalid --relay URL '{relay}': {err}"))?;
        }
        if let Some(ref lend) = self.lend {
            lend.to_lending_cap().map_err(|err| err.to_string())?;
        }
        Ok(())
    }

    fn effective_lending_cap(&self) -> Result<LendingCapSpec, P2pPoolError> {
        match &self.lend {
            Some(lend) => lend.to_lending_cap(),
            None => Ok(LendingCapSpec {
                cpus: 4,
                memory_mib: 8_192,
                max_jobs: 1,
            }),
        }
    }
}

fn hex_nibble_any_case(byte: u8) -> Option<u8> {
    hex_nibble_lower(byte.to_ascii_lowercase())
}

fn decode_hex_32(trimmed_hex: &str) -> Option<[u8; 32]> {
    if trimmed_hex.len() != 64 {
        return None;
    }
    let bytes = trimmed_hex.as_bytes();
    let mut out = [0u8; 32];
    for (idx, slot) in out.iter_mut().enumerate() {
        let hi_idx = idx.checked_mul(2)?;
        let lo_idx = hi_idx.checked_add(1)?;
        let hi = hex_nibble_any_case(*bytes.get(hi_idx)?)?;
        let lo = hex_nibble_any_case(*bytes.get(lo_idx)?)?;
        *slot = (hi << 4) | lo;
    }
    Some(out)
}

/// Load an Ed25519 Iroh secret key **read-only** (never creating or mutating the file).
///
/// Supports both:
/// - raw 32-byte binary key files (format of `<state_dir>/iroh-secret.key`), and
/// - 64-character hex ASCII key files trimmed of leading/trailing whitespace/newline
///   (format of `/var/lib/kiln-mantle/cas/iroh-secret.key` across the fleet).
///
/// Fails closed on unreadable files, wrong byte lengths, or invalid hex characters.
pub fn load_iroh_secret_key_readonly(path: &Path) -> Result<SecretKey, P2pPoolError> {
    let raw = fs::read(path).map_err(|err| {
        P2pPoolError::Transport(format!(
            "failed to read Iroh secret key {}: {err}",
            path.display()
        ))
    })?;
    if raw.len() == 32 {
        let bytes: [u8; 32] = raw.try_into().map_err(|_| {
            P2pPoolError::InvalidRequest(format!(
                "Iroh secret key {} had unexpected length",
                path.display()
            ))
        })?;
        return Ok(SecretKey::from_bytes(&bytes));
    }
    let text = std::str::from_utf8(&raw).map_err(|_| {
        P2pPoolError::InvalidRequest(format!(
            "Iroh secret key {} must be 32 raw bytes or 64 hex chars (found {} non-UTF-8 bytes)",
            path.display(),
            raw.len()
        ))
    })?;
    let trimmed = text.trim();
    let bytes = decode_hex_32(trimmed).ok_or_else(|| {
        P2pPoolError::InvalidRequest(format!(
            "Iroh secret key {} must be 32 raw bytes or 64 valid hex chars (found {} trimmed chars)",
            path.display(),
            trimmed.len()
        ))
    })?;
    Ok(SecretKey::from_bytes(&bytes))
}

/// Load a persisted 32-byte Ed25519 Iroh secret key from `<state_dir>/iroh-secret.key` or
/// generate and atomically persist a new key (mode `0o600`). When `state_dir` is `None`,
/// returns an ephemeral key.
pub fn load_or_create_iroh_secret_key(state_dir: Option<&Path>) -> Result<SecretKey, P2pPoolError> {
    let Some(dir) = state_dir else {
        let bytes = read_system_entropy_32()?;
        return Ok(SecretKey::from_bytes(&bytes));
    };

    fs::create_dir_all(dir).map_err(|err| {
        P2pPoolError::Transport(format!(
            "failed to create state directory {}: {err}",
            dir.display()
        ))
    })?;
    let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));

    let key_path = dir.join(IROH_SECRET_KEY_FILENAME);
    if key_path.exists() {
        let raw = fs::read(&key_path).map_err(|err| {
            P2pPoolError::Transport(format!(
                "failed to read persisted Iroh secret key {}: {err}",
                key_path.display()
            ))
        })?;
        let bytes: [u8; 32] = raw.try_into().map_err(|vec: Vec<u8>| {
            P2pPoolError::InvalidRequest(format!(
                "persisted Iroh secret key {} must be exactly 32 bytes, found {}",
                key_path.display(),
                vec.len()
            ))
        })?;
        return Ok(SecretKey::from_bytes(&bytes));
    }

    let bytes = read_system_entropy_32()?;
    let tmp_path = dir.join(format!("{IROH_SECRET_KEY_FILENAME}.tmp"));
    {
        let mut file = fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&tmp_path)
            .map_err(|err| {
                P2pPoolError::Transport(format!(
                    "failed to create temp Iroh secret key {}: {err}",
                    tmp_path.display()
                ))
            })?;
        fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600)).map_err(|err| {
            P2pPoolError::Transport(format!(
                "failed to set 0600 permissions on {}: {err}",
                tmp_path.display()
            ))
        })?;
        file.write_all(&bytes).map_err(|err| {
            P2pPoolError::Transport(format!(
                "failed to write Iroh secret key {}: {err}",
                tmp_path.display()
            ))
        })?;
        file.sync_all().map_err(|err| {
            P2pPoolError::Transport(format!(
                "failed to sync Iroh secret key {}: {err}",
                tmp_path.display()
            ))
        })?;
    }
    fs::rename(&tmp_path, &key_path).map_err(|err| {
        P2pPoolError::Transport(format!(
            "failed to rename {} to {}: {err}",
            tmp_path.display(),
            key_path.display()
        ))
    })?;
    Ok(SecretKey::from_bytes(&bytes))
}

#[allow(
    unknown_lints,
    ambient_random,
    reason = "live Iroh daemon generates Ed25519 identity and link-code nonces from OS entropy"
)]
fn read_system_entropy_32() -> Result<[u8; 32], P2pPoolError> {
    let mut buf = [0u8; 32];
    let mut file = fs::File::open("/dev/urandom")
        .map_err(|err| P2pPoolError::Transport(format!("failed to open /dev/urandom: {err}")))?;
    file.read_exact(&mut buf).map_err(|err| {
        P2pPoolError::Transport(format!("failed to read 32 bytes from /dev/urandom: {err}"))
    })?;
    Ok(buf)
}

fn default_host_identifier(endpoint_id: EndpointId) -> String {
    if let Ok(raw) = fs::read_to_string("/proc/sys/kernel/hostname") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    let hex = endpoint_id.to_string();
    let prefix: String = hex.chars().take(12).collect();
    format!("kiln-{prefix}")
}

fn default_local_system() -> &'static str {
    #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
    {
        "x86_64-linux"
    }
    #[cfg(all(target_arch = "aarch64", target_os = "linux"))]
    {
        "aarch64-linux"
    }
    #[cfg(all(target_arch = "aarch64", target_os = "macos"))]
    {
        "aarch64-darwin"
    }
    #[cfg(all(target_arch = "x86_64", target_os = "macos"))]
    {
        "x86_64-darwin"
    }
    #[cfg(not(any(
        all(target_arch = "x86_64", target_os = "linux"),
        all(target_arch = "aarch64", target_os = "linux"),
        all(target_arch = "aarch64", target_os = "macos"),
        all(target_arch = "x86_64", target_os = "macos"),
    )))]
    {
        "unknown-linux"
    }
}

fn is_nix_system_capability(cap: &str) -> bool {
    matches!(
        cap,
        "x86_64-linux" | "aarch64-linux" | "x86_64-darwin" | "aarch64-darwin"
    )
}

fn build_peer_dial_target(
    peer_id: EndpointId,
    direct_addr: Option<SocketAddr>,
    relay_url: Option<&RelayUrl>,
) -> Option<PeerDialTarget> {
    if let Some(sock) = direct_addr {
        let mut addr = EndpointAddr::new(peer_id).with_ip_addr(sock);
        if let Some(relay) = relay_url {
            addr = addr.with_relay_url(relay.clone());
        }
        Some(PeerDialTarget::DirectAddr(addr))
    } else {
        relay_url.map(|relay| PeerDialTarget::RelayFirst {
            peer_id,
            relay_url: relay.clone(),
        })
    }
}

#[derive(Clone, Debug)]
struct DaemonPeerEntry {
    key: String,
    builder_id: String,
    owner_id: String,
    endpoint_id: Option<EndpointId>,
    target: Option<PeerDialTarget>,
    pools: BTreeSet<String>,
    systems: BTreeSet<String>,
    features: BTreeSet<String>,
    speed_milli: u64,
    physical_cores: u32,
    free_slots: u32,
    builder_uri: String,
    ed25519_pubkey_hex: Option<String>,
    reachable: bool,
}

#[derive(Clone, Debug)]
struct StoredHookAttestation {
    builder_key_id: String,
    drv_hash_hex: String,
    output_digest_hex: String,
    signature_verified: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct HookLinkCodeRecord {
    code: String,
    pool: String,
    created_at_unix: u64,
    expires_at_unix: u64,
    redeemed_by: Option<String>,
    revoked: bool,
}

#[derive(Debug)]
struct DaemonRuntimeState {
    peers: BTreeMap<String, DaemonPeerEntry>,
    manual_quarantined: BTreeSet<String>,
    hook_results: BTreeMap<String, Vec<StoredHookAttestation>>,
    hook_link_codes: BTreeMap<String, HookLinkCodeRecord>,
    built_by: BTreeMap<String, BTreeSet<String>>,
    local_speed_milli: u64,
}

/// Request schema for `kiln pool` Unix-socket RPC (`"kind"` tag).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum DaemonKilnSocketRequest {
    PoolStatus,
    ProbePeers,
    LinkCreate {
        member_id: String,
        device_key: String,
    },
    LinkRedeem {
        code: String,
        device_key: String,
    },
    LinkRevoke {
        member_id: String,
        device_key: Option<String>,
    },
    QuarantineList,
    BuildDispatch {
        drv_hash: String,
        drv_path: String,
        #[serde(default)]
        nar_input_bytes: Vec<u8>,
        #[serde(default)]
        include_nar_bytes: bool,
    },
    Shutdown,
}

/// Verified build dispatch report returned over Unix socket for `{"kind":"build_dispatch"}`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DaemonBuildDispatchReport {
    pub drv_hash: String,
    pub drv_path: String,
    pub output_path: String,
    pub blake3_digest: String,
    pub verified_builders: Vec<String>,
    pub nar_bytes_len: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nar_bytes: Option<Vec<u8>>,
}

/// Request schema for `mantle-p2p-hook` Unix-socket RPC (`"op"` tag).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case")]
enum DaemonHookRpcRequest {
    Status,
    HookRoute {
        client_id: String,
        member: String,
        pool: String,
        system: String,
        drv_path: String,
        required_features: Vec<String>,
        quorum_required: u8,
    },
    QuarantinePeers {
        peers: Vec<String>,
        reason: String,
    },
    RecordAdmissionSuccess {
        drv_path: String,
        workers: Vec<String>,
        member: String,
        pool: String,
        cpu_secs: u64,
    },
    RegisterPeer {
        worker_id: String,
        owner_member: String,
        pools: Vec<String>,
        systems: Vec<String>,
        features: Vec<String>,
        speed_milli: u64,
        physical_cores: u32,
        free_slots: u32,
        builder_uri: Option<String>,
        ed25519_pubkey_hex: Option<String>,
    },
    RecordResult {
        drv_path: String,
        builder_key_id: String,
        output_digest_hex: String,
        signature_hex: Option<String>,
        signature_verified: Option<bool>,
        drv_hash_hex: Option<String>,
    },
    LinkCreate {
        pool: Option<String>,
        ttl_secs: Option<u64>,
    },
    LinkRedeem {
        code: String,
        peer: String,
    },
    LinkRevoke {
        code: String,
    },
    ObserveSpeed {
        sample_speed_milli: u64,
    },
    Shutdown,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
enum DaemonHookRpcResponse {
    Ok { payload: serde_json::Value },
    Error { message: String },
}

#[derive(Clone, Debug)]
struct DaemonShared {
    config: P2pPoolDaemonConfig,
    endpoint: Endpoint,
    pool_state: Arc<Mutex<P2pPoolState>>,
    coordinator: QuorumBuildCoordinator,
    runtime: Arc<Mutex<DaemonRuntimeState>>,
    clock: PoolClock,
    shutdown_flag: Arc<AtomicBool>,
    shutdown_notify: Arc<Notify>,
}

impl DaemonShared {
    async fn all_quarantined_set(&self) -> BTreeSet<String> {
        let mut set = self
            .coordinator
            .quarantine_snapshot()
            .await
            .quarantined_builders()
            .clone();
        let manual = self.runtime.lock().await.manual_quarantined.clone();
        set.extend(manual);
        let state_q = self
            .pool_state
            .lock()
            .await
            .quarantine()
            .quarantined_builders()
            .clone();
        set.extend(state_q);
        set
    }

    async fn sync_coordinator_into_pool_state(
        &self,
        extra_members: impl IntoIterator<Item = String>,
    ) {
        let q = self.coordinator.quarantine_snapshot().await;
        let ledger = self.coordinator.credit_ledger_snapshot().await;
        let mut state = self.pool_state.lock().await;
        state.sync_quarantine(q);
        state.sync_credit_ledger(ledger, extra_members);
    }

    /// Concurrently probe all configured Iroh peers with `P2pPoolRequest::PoolStatus` over live
    /// Iroh QUIC and update peer reachability, remote `builder_id`/`owner_id`, and `P2pPoolState`.
    async fn probe_peers(&self) -> usize {
        let candidates: Vec<(String, EndpointId, PeerDialTarget)> = {
            let guard = self.runtime.lock().await;
            guard
                .peers
                .values()
                .filter_map(|entry| {
                    let ep = entry.endpoint_id?;
                    let target = entry.target.clone()?;
                    Some((entry.key.clone(), ep, target))
                })
                .collect()
        };
        if candidates.is_empty() {
            return 0;
        }

        let probe_client = P2pPoolClient::with_dialer(self.coordinator.client().dialer().clone())
            .with_rpc_timeout(self.config.peer_probe_timeout);
        let probe_timeout = self.config.peer_probe_timeout;

        let mut join_set = JoinSet::new();
        for (key, ep, target) in candidates {
            let client = probe_client.clone();
            join_set.spawn(async move {
                let res = timeout(probe_timeout, client.pool_status(&target)).await;
                (key, ep, res)
            });
        }

        let mut reachable_count = 0usize;
        let mut updates = Vec::new();
        while let Some(joined) = join_set.join_next().await {
            let Ok((key, ep, res)) = joined else {
                continue;
            };
            match res {
                Ok(Ok(snapshot)) => {
                    reachable_count = reachable_count.saturating_add(1);
                    updates.push((key, ep, Some(snapshot)));
                }
                _ => {
                    updates.push((key, ep, None));
                }
            }
        }

        let mut registered_records = Vec::new();
        {
            let mut guard = self.runtime.lock().await;
            for (key, ep, snapshot) in updates {
                if let Some(entry) = guard.peers.get_mut(&key) {
                    if let Some(snap) = snapshot {
                        entry.reachable = true;
                        if !snap.builder_id.is_empty() {
                            entry.builder_id = snap.builder_id;
                        }
                        if !snap.owner_id.is_empty() {
                            entry.owner_id = snap.owner_id;
                        }
                        entry.physical_cores = u32::from(snap.lending_cap.cpus.max(1));
                        entry.free_slots = u32::from(snap.lending_cap.max_jobs.max(1));
                        registered_records.push(RegisteredPeerRecord {
                            builder_id: entry.builder_id.clone(),
                            owner_id: entry.owner_id.clone(),
                            endpoint_id: ep,
                        });
                    } else {
                        entry.reachable = false;
                    }
                }
            }
        }

        if !registered_records.is_empty() {
            let mut state = self.pool_state.lock().await;
            for rec in registered_records {
                state.register_peer(rec);
            }
        }

        reachable_count
    }

    async fn eligible_live_iroh_peers(
        &self,
        system_filter: Option<&str>,
        required_features: &[String],
        trusted_only: bool,
    ) -> Vec<PoolPeer> {
        let quarantined = self.all_quarantined_set().await;
        let guard = self.runtime.lock().await;
        guard
            .peers
            .values()
            .filter(|entry| entry.reachable && entry.target.is_some())
            .filter(|entry| !quarantined.contains(&entry.builder_id))
            .filter(|entry| {
                entry
                    .endpoint_id
                    .is_none_or(|ep| !quarantined.contains(&ep.to_string()))
            })
            .filter(|entry| {
                system_filter
                    .is_none_or(|sys| entry.systems.is_empty() || entry.systems.contains(sys))
            })
            .filter(|entry| {
                required_features
                    .iter()
                    .all(|feat| entry.features.contains(feat))
            })
            .filter(|entry| {
                if !trusted_only {
                    return true;
                }
                self.config.trusted_builder_keys.contains(&entry.builder_id)
                    || entry.endpoint_id.is_some_and(|ep| {
                        let ep_hex = ep.to_string();
                        self.config.trusted_builder_keys.contains(&ep_hex)
                            || self
                                .config
                                .trusted_builder_keys
                                .contains(&format!("iroh://{ep_hex}"))
                    })
            })
            .filter_map(|entry| {
                let target = entry.target.clone()?;
                Some(PoolPeer {
                    builder_id: entry.builder_id.clone(),
                    owner_id: entry.owner_id.clone(),
                    target,
                })
            })
            .collect()
    }

    async fn handle_unix_json_line(&self, raw_line: &str) -> String {
        let trimmed = raw_line.trim();
        let value: serde_json::Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(err) => {
                let resp = DaemonHookRpcResponse::Error {
                    message: format!("invalid RPC request JSON: {err}"),
                };
                return serde_json::to_string(&resp).unwrap_or_else(|_| {
                    "{\"status\":\"error\",\"message\":\"encode error\"}".to_owned()
                });
            }
        };

        if value.get("kind").is_some() {
            let resp = match serde_json::from_value::<DaemonKilnSocketRequest>(value) {
                Ok(req) => self.handle_kiln_request(req).await,
                Err(err) => serde_json::json!({
                    "kind": "error",
                    "code": "invalid_request",
                    "message": format!("invalid kiln pool request: {err}"),
                }),
            };
            serde_json::to_string(&resp).unwrap_or_else(|_| {
                "{\"kind\":\"error\",\"code\":\"internal\",\"message\":\"encode error\"}".to_owned()
            })
        } else {
            let resp = match serde_json::from_value::<DaemonHookRpcRequest>(value) {
                Ok(req) => self.handle_hook_request(req).await,
                Err(err) => DaemonHookRpcResponse::Error {
                    message: format!("invalid RPC request JSON: {err}"),
                },
            };
            serde_json::to_string(&resp).unwrap_or_else(|_| {
                "{\"status\":\"error\",\"message\":\"encode error\"}".to_owned()
            })
        }
    }

    async fn build_pool_status_json(&self, now_secs: u64) -> serde_json::Value {
        let quarantined = self.all_quarantined_set().await;
        let (builder_id, owner_id, lending_cap, credit_ledger, kiln_active_codes) = {
            let state = self.pool_state.lock().await;
            let snap = state.status_snapshot();
            let active = state.enrollment().active_code_count(now_secs);
            (
                snap.builder_id,
                snap.owner_id,
                snap.lending_cap,
                snap.credit_ledger,
                active,
            )
        };
        let (active_peers, hook_active_codes) = {
            let guard = self.runtime.lock().await;
            let peers: Vec<serde_json::Value> = guard
                .peers
                .values()
                .map(|peer| {
                    let ep_str = peer
                        .endpoint_id
                        .map(|ep| ep.to_string())
                        .unwrap_or_else(|| peer.builder_uri.clone());
                    serde_json::json!({
                        "builder_id": peer.builder_id,
                        "owner_id": peer.owner_id,
                        "endpoint_id": ep_str,
                        "quarantined": quarantined.contains(&peer.builder_id),
                        "reachable": peer.reachable,
                    })
                })
                .collect();
            let hook_active = guard
                .hook_link_codes
                .values()
                .filter(|rec| {
                    !rec.revoked && rec.redeemed_by.is_none() && now_secs <= rec.expires_at_unix
                })
                .count();
            (peers, hook_active)
        };
        let listen_addrs: Vec<String> = self
            .endpoint
            .bound_sockets()
            .into_iter()
            .map(|sock| sock.to_string())
            .collect();
        let quarantined_builders: Vec<String> = quarantined.into_iter().collect();
        serde_json::json!({
            "kind": "pool_status",
            "builder_id": builder_id,
            "owner_id": owner_id,
            "endpoint_id": self.endpoint.id().to_string(),
            "listen_addrs": listen_addrs,
            "executor": self.config.executor_kind.as_str(),
            "active_peers": active_peers,
            "quarantined_builders": quarantined_builders,
            "lending_cap": {
                "cpus": lending_cap.cpus,
                "memory_mib": lending_cap.memory_mib,
                "max_jobs": lending_cap.max_jobs,
                "systemd_cpu_quota_percent": lending_cap.systemd_cpu_quota_percent,
            },
            "credit_ledger": credit_ledger,
            "active_link_codes": kiln_active_codes.saturating_add(hook_active_codes),
        })
    }

    async fn handle_kiln_request(&self, req: DaemonKilnSocketRequest) -> serde_json::Value {
        let now_secs = self.clock.now_secs();
        match req {
            DaemonKilnSocketRequest::PoolStatus => self.build_pool_status_json(now_secs).await,
            DaemonKilnSocketRequest::ProbePeers => {
                let _ = self.probe_peers().await;
                self.build_pool_status_json(self.clock.now_secs()).await
            }
            DaemonKilnSocketRequest::QuarantineList => {
                let quarantined_builders: Vec<String> =
                    self.all_quarantined_set().await.into_iter().collect();
                serde_json::json!({
                    "kind": "quarantine_list",
                    "quarantined_builders": quarantined_builders,
                })
            }
            DaemonKilnSocketRequest::LinkCreate {
                member_id,
                device_key,
            } => {
                let nonce = match read_system_entropy_32() {
                    Ok(n) => n,
                    Err(err) => {
                        return serde_json::json!({
                            "kind": "error",
                            "code": "entropy_unavailable",
                            "message": err.to_string(),
                        });
                    }
                };
                let mut state = self.pool_state.lock().await;
                if state.enrollment().is_revoked(&member_id, &device_key) {
                    return serde_json::json!({
                        "kind": "error",
                        "code": "member_revoked",
                        "message": format!("member '{member_id}' or device '{device_key}' is revoked"),
                    });
                }
                if !state.enrollment().has_enrolled_devices(&member_id)
                    && let Err(err) = state.enroll_bootstrap_device(&member_id, &device_key)
                {
                    return serde_json::json!({
                        "kind": "error",
                        "code": link_code_error_code(err),
                        "message": err.to_string(),
                    });
                }
                if !state
                    .enrollment()
                    .is_device_authorized(&member_id, &device_key)
                {
                    return serde_json::json!({
                        "kind": "error",
                        "code": "unauthorized_device",
                        "message": format!(
                            "device '{device_key}' is not enrolled for member '{member_id}'"
                        ),
                    });
                }
                match state.issue_link_code(&member_id, &device_key, &nonce, now_secs) {
                    Ok(code) => serde_json::json!({
                        "kind": "link_created",
                        "token": code.token,
                        "member_id": code.member_id,
                        "issuer_device_key": code.issuer_device_key,
                        "issued_at_secs": code.issued_at_secs,
                        "expires_at_secs": code.expires_at_secs,
                    }),
                    Err(err) => serde_json::json!({
                        "kind": "error",
                        "code": link_code_error_code(err),
                        "message": err.to_string(),
                    }),
                }
            }
            DaemonKilnSocketRequest::LinkRedeem { code, device_key } => {
                let mut state = self.pool_state.lock().await;
                match state.redeem_link_code(&code, &device_key, now_secs) {
                    Ok(member_id) => serde_json::json!({
                        "kind": "link_redeemed",
                        "member_id": member_id,
                        "device_key": device_key,
                        "authorized": true,
                    }),
                    Err(err) => serde_json::json!({
                        "kind": "error",
                        "code": link_code_error_code(err),
                        "message": err.to_string(),
                    }),
                }
            }
            DaemonKilnSocketRequest::LinkRevoke {
                member_id,
                device_key,
            } => {
                let mut state = self.pool_state.lock().await;
                let scope = if let Some(ref dev) = device_key {
                    state.revoke_device(&member_id, dev);
                    "device"
                } else {
                    state.revoke_member(&member_id);
                    "member"
                };
                serde_json::json!({
                    "kind": "link_revoked",
                    "member_id": member_id,
                    "device_key": device_key,
                    "scope": scope,
                })
            }
            DaemonKilnSocketRequest::BuildDispatch {
                drv_hash,
                drv_path,
                nar_input_bytes,
                include_nar_bytes,
            } => {
                self.handle_kiln_build_dispatch(
                    &drv_hash,
                    &drv_path,
                    &nar_input_bytes,
                    include_nar_bytes,
                )
                .await
            }
            DaemonKilnSocketRequest::Shutdown => {
                self.shutdown_flag.store(true, Ordering::Release);
                self.shutdown_notify.notify_waiters();
                serde_json::json!({
                    "kind": "shutting_down",
                    "shutting_down": true,
                })
            }
        }
    }

    async fn handle_kiln_build_dispatch(
        &self,
        drv_hash: &str,
        drv_path: &str,
        nar_input_bytes: &[u8],
        include_nar_bytes: bool,
    ) -> serde_json::Value {
        let resolved_hash = if drv_hash.is_empty() {
            if !nar_input_bytes.is_empty() {
                blake3_hash_hex(nar_input_bytes)
            } else {
                blake3_hash_hex(drv_path.as_bytes())
            }
        } else {
            drv_hash.to_owned()
        };
        let trusted_only = self.config.admission_mode == P2pPoolAdmissionMode::TrustedFleet;
        let required = match self.config.admission_mode {
            P2pPoolAdmissionMode::Quorum => usize::from(self.config.quorum_min_builders.max(2)),
            P2pPoolAdmissionMode::TrustedFleet | P2pPoolAdmissionMode::ReplayVerified => 1,
        };

        let mut candidates = self.eligible_live_iroh_peers(None, &[], trusted_only).await;
        let distinct_owners = candidates
            .iter()
            .map(|p| p.owner_id.as_str())
            .collect::<BTreeSet<_>>()
            .len();
        if distinct_owners < required {
            let _ = self.probe_peers().await;
            candidates = self.eligible_live_iroh_peers(None, &[], trusted_only).await;
        }

        if self.config.admission_mode == P2pPoolAdmissionMode::Quorum {
            match self
                .coordinator
                .dispatch_quorum_build_with_min(
                    &candidates,
                    &resolved_hash,
                    drv_path,
                    nar_input_bytes,
                    required,
                )
                .await
            {
                Ok(res) => {
                    let members: Vec<String> =
                        candidates.iter().map(|p| p.owner_id.clone()).collect();
                    self.sync_coordinator_into_pool_state(members).await;
                    let nar_bytes_len = res.artifact.nar_bytes.len();
                    let mut obj = serde_json::json!({
                        "kind": "build_dispatched",
                        "drv_hash": resolved_hash,
                        "drv_path": drv_path,
                        "output_path": res.artifact.output_path,
                        "blake3_digest": res.blake3_digest,
                        "verified_builders": res.verified_builders,
                        "nar_bytes_len": nar_bytes_len,
                    });
                    if include_nar_bytes && let Some(map) = obj.as_object_mut() {
                        map.insert(
                            "nar_bytes".to_owned(),
                            serde_json::json!(res.artifact.nar_bytes),
                        );
                    }
                    obj
                }
                Err(P2pPoolError::EquivocationDetected {
                    builder_a,
                    builder_b,
                }) => {
                    self.sync_coordinator_into_pool_state(Vec::new()).await;
                    serde_json::json!({
                        "kind": "error",
                        "code": "equivocation_detected",
                        "message": format!(
                            "bit-for-bit equivocation detected between '{builder_a}' and '{builder_b}'; both quarantined"
                        ),
                        "quarantined_builders": vec![builder_a, builder_b],
                    })
                }
                Err(P2pPoolError::QuarantinedBuilder { builder_id }) => {
                    self.sync_coordinator_into_pool_state(Vec::new()).await;
                    serde_json::json!({
                        "kind": "error",
                        "code": "quarantined_builder",
                        "message": format!("builder '{builder_id}' is quarantined and blocked from dispatch"),
                    })
                }
                Err(P2pPoolError::InsufficientDistinctOwners {
                    required,
                    available,
                }) => {
                    let quarantined = self.all_quarantined_set().await;
                    let code = if !quarantined.is_empty() && available < required {
                        "quarantined_builder"
                    } else {
                        "insufficient_peers"
                    };
                    serde_json::json!({
                        "kind": "error",
                        "code": code,
                        "message": format!(
                            "insufficient distinct-owner builders: required {required}, available {available}"
                        ),
                    })
                }
                Err(err) => serde_json::json!({
                    "kind": "error",
                    "code": "dispatch_failed",
                    "message": err.to_string(),
                }),
            }
        } else {
            let Some(peer) = candidates.first() else {
                return serde_json::json!({
                    "kind": "error",
                    "code": "insufficient_peers",
                    "message": "no eligible reachable Iroh builder peer available",
                });
            };
            match self
                .coordinator
                .client()
                .build_dispatch(&peer.target, &resolved_hash, drv_path, nar_input_bytes)
                .await
            {
                Ok(artifact) => {
                    let computed = blake3_hash_hex(&artifact.nar_bytes);
                    if computed != artifact.blake3_digest {
                        return serde_json::json!({
                            "kind": "error",
                            "code": "digest_mismatch",
                            "message": format!(
                                "builder '{}' returned NAR digest mismatch: claimed {}, computed {}",
                                peer.builder_id, artifact.blake3_digest, computed
                            ),
                        });
                    }
                    {
                        let mut state = self.pool_state.lock().await;
                        let req_owner = state.owner_id().to_owned();
                        state.record_completed_build(&req_owner, &peer.owner_id, 1, 1_000);
                    }
                    let nar_bytes_len = artifact.nar_bytes.len();
                    let mut obj = serde_json::json!({
                        "kind": "build_dispatched",
                        "drv_hash": resolved_hash,
                        "drv_path": drv_path,
                        "output_path": artifact.output_path,
                        "blake3_digest": artifact.blake3_digest,
                        "verified_builders": vec![peer.builder_id.clone()],
                        "nar_bytes_len": nar_bytes_len,
                    });
                    if include_nar_bytes && let Some(map) = obj.as_object_mut() {
                        map.insert(
                            "nar_bytes".to_owned(),
                            serde_json::json!(artifact.nar_bytes),
                        );
                    }
                    obj
                }
                Err(err) => serde_json::json!({
                    "kind": "error",
                    "code": "dispatch_failed",
                    "message": err.to_string(),
                }),
            }
        }
    }

    async fn handle_hook_request(&self, req: DaemonHookRpcRequest) -> DaemonHookRpcResponse {
        let now_secs = self.clock.now_secs();
        match req {
            DaemonHookRpcRequest::Status => {
                let quarantined = self.all_quarantined_set().await;
                let (credit_ledger, kiln_active_codes, kiln_total_codes) = {
                    let state = self.pool_state.lock().await;
                    let snap = state.status_snapshot();
                    let active = state.enrollment().active_code_count(now_secs);
                    let total = state.enrollment().total_code_count();
                    (snap.credit_ledger, active, total)
                };
                let (peers_json, reachable_peers, hook_active_codes, hook_total_codes, speed) = {
                    let guard = self.runtime.lock().await;
                    let mut reachable_list = Vec::new();
                    let peers_vec: Vec<serde_json::Value> = guard
                        .peers
                        .values()
                        .map(|p| {
                            let ep_str = p.endpoint_id.map(|ep| ep.to_string());
                            if p.reachable {
                                reachable_list.push(p.builder_id.clone());
                            }
                            serde_json::json!({
                                "worker_id": p.builder_id,
                                "owner_member": p.owner_id,
                                "pools": p.pools.iter().cloned().collect::<Vec<_>>(),
                                "systems": p.systems.iter().cloned().collect::<Vec<_>>(),
                                "features": p.features.iter().cloned().collect::<Vec<_>>(),
                                "speed_milli": p.speed_milli,
                                "physical_cores": p.physical_cores,
                                "free_slots": p.free_slots,
                                "builder_uri": p.builder_uri,
                                "ed25519_pubkey_hex": p.ed25519_pubkey_hex,
                                "quarantined": quarantined.contains(&p.builder_id),
                                "endpoint_id": ep_str,
                                "reachable": p.reachable,
                            })
                        })
                        .collect();
                    let active = guard
                        .hook_link_codes
                        .values()
                        .filter(|rec| {
                            !rec.revoked
                                && rec.redeemed_by.is_none()
                                && now_secs <= rec.expires_at_unix
                        })
                        .count();
                    (
                        peers_vec,
                        reachable_list,
                        active,
                        guard.hook_link_codes.len(),
                        guard.local_speed_milli,
                    )
                };
                let credits: BTreeMap<String, i64> = credit_ledger
                    .into_iter()
                    .map(|(member, bal)| (format!("{member}@{}", self.config.pool), bal))
                    .collect();
                let listen_addrs: Vec<String> = self
                    .endpoint
                    .bound_sockets()
                    .into_iter()
                    .map(|sock| sock.to_string())
                    .collect();
                let lend_json = self.config.lend.as_ref().map(|l| {
                    serde_json::json!({
                        "cpus": u32::from(l.cpus),
                        "memory": l.memory,
                        "jobs": u32::from(l.jobs),
                    })
                });
                DaemonHookRpcResponse::Ok {
                    payload: serde_json::json!({
                        "socket_path": self.config.socket_path.display().to_string(),
                        "group": self.config.group,
                        "pool": self.config.pool,
                        "relay": self.config.relay_url,
                        "admission_mode": self.config.admission_mode.as_str(),
                        "executor": self.config.executor_kind.as_str(),
                        "quorum_min_builders": self.config.quorum_min_builders,
                        "trusted_builder_keys": self.config.trusted_builder_keys.iter().cloned().collect::<Vec<_>>(),
                        "lend": lend_json,
                        "local_speed_milli": speed,
                        "peers": peers_json,
                        "quarantined": quarantined.into_iter().collect::<Vec<_>>(),
                        "active_link_codes": kiln_active_codes.saturating_add(hook_active_codes),
                        "total_link_codes": kiln_total_codes.saturating_add(hook_total_codes),
                        "credits": credits,
                        "endpoint_id": self.endpoint.id().to_string(),
                        "listen_addrs": listen_addrs,
                        "reachable_peers": reachable_peers,
                    }),
                }
            }
            DaemonHookRpcRequest::HookRoute {
                client_id: _,
                member: _,
                pool,
                system,
                drv_path,
                required_features,
                quorum_required,
            } => {
                self.handle_hook_route(pool, system, drv_path, required_features, quorum_required)
                    .await
            }
            DaemonHookRpcRequest::QuarantinePeers { peers, reason } => {
                let mut endpoints_to_evict = Vec::new();
                {
                    let mut guard = self.runtime.lock().await;
                    for peer_id in &peers {
                        if !peer_id.is_empty() {
                            guard.manual_quarantined.insert(peer_id.clone());
                            for entry in guard.peers.values() {
                                if entry.builder_id == *peer_id
                                    && let Some(ep) = entry.endpoint_id
                                {
                                    endpoints_to_evict.push(ep);
                                }
                            }
                        }
                    }
                }
                for ep in endpoints_to_evict {
                    self.coordinator.client().dialer().evict_peer(ep).await;
                }
                let quarantined: Vec<String> =
                    self.all_quarantined_set().await.into_iter().collect();
                DaemonHookRpcResponse::Ok {
                    payload: serde_json::json!({
                        "reason": reason,
                        "quarantined": quarantined,
                    }),
                }
            }
            DaemonHookRpcRequest::RecordAdmissionSuccess {
                drv_path,
                workers,
                member,
                pool: _,
                cpu_secs,
            } => {
                let mut owner_speeds = Vec::new();
                {
                    let mut guard = self.runtime.lock().await;
                    {
                        let entry = guard.built_by.entry(drv_path).or_default();
                        for worker_id in &workers {
                            entry.insert(worker_id.clone());
                        }
                    }
                    for worker_id in &workers {
                        if let Some(peer) =
                            guard.peers.values().find(|p| p.builder_id == *worker_id)
                        {
                            owner_speeds.push((peer.owner_id.clone(), peer.speed_milli));
                        }
                    }
                }
                if !owner_speeds.is_empty() {
                    let mut state = self.pool_state.lock().await;
                    for (owner, speed) in owner_speeds {
                        state.record_completed_build(&member, &owner, cpu_secs, speed);
                    }
                }
                DaemonHookRpcResponse::Ok {
                    payload: serde_json::json!({ "recorded_workers": workers }),
                }
            }
            DaemonHookRpcRequest::RegisterPeer {
                worker_id,
                owner_member,
                pools,
                systems,
                features,
                speed_milli,
                physical_cores,
                free_slots,
                builder_uri,
                ed25519_pubkey_hex,
            } => {
                if worker_id.trim().is_empty() || owner_member.trim().is_empty() {
                    return DaemonHookRpcResponse::Error {
                        message: "worker_id and owner_member must be non-empty".to_owned(),
                    };
                }
                let pool_set: BTreeSet<String> = if pools.is_empty() {
                    BTreeSet::from([self.config.pool.clone()])
                } else {
                    pools.into_iter().collect()
                };
                let system_set: BTreeSet<String> = if systems.is_empty() {
                    BTreeSet::from([default_local_system().to_owned()])
                } else {
                    systems.into_iter().collect()
                };
                let primary_sys = system_set
                    .iter()
                    .next()
                    .cloned()
                    .unwrap_or_else(|| default_local_system().to_owned());
                let resolved_uri =
                    builder_uri.unwrap_or_else(|| format!("iroh://{worker_id} {primary_sys}"));

                let parsed_ep = ed25519_pubkey_hex
                    .as_deref()
                    .and_then(|hex| hex.parse::<EndpointId>().ok());
                let key = parsed_ep
                    .map(|ep| ep.to_string())
                    .unwrap_or_else(|| worker_id.clone());
                let relay_parsed = self
                    .config
                    .relay_url
                    .as_deref()
                    .and_then(|raw| raw.parse::<RelayUrl>().ok());
                let target = parsed_ep
                    .and_then(|ep| build_peer_dial_target(ep, None, relay_parsed.as_ref()));

                let peer_count = {
                    let mut guard = self.runtime.lock().await;
                    guard.peers.insert(
                        key.clone(),
                        DaemonPeerEntry {
                            key,
                            builder_id: worker_id.clone(),
                            owner_id: owner_member.clone(),
                            endpoint_id: parsed_ep,
                            target,
                            pools: pool_set,
                            systems: system_set,
                            features: features.into_iter().collect(),
                            speed_milli: speed_milli.max(1),
                            physical_cores: physical_cores.max(1),
                            free_slots,
                            builder_uri: resolved_uri,
                            ed25519_pubkey_hex,
                            reachable: false,
                        },
                    );
                    guard.peers.len()
                };
                if let Some(ep) = parsed_ep {
                    self.pool_state
                        .lock()
                        .await
                        .register_peer(RegisteredPeerRecord {
                            builder_id: worker_id.clone(),
                            owner_id: owner_member,
                            endpoint_id: ep,
                        });
                }
                DaemonHookRpcResponse::Ok {
                    payload: serde_json::json!({
                        "worker_id": worker_id,
                        "peer_count": peer_count,
                    }),
                }
            }
            DaemonHookRpcRequest::RecordResult {
                drv_path,
                builder_key_id,
                output_digest_hex,
                signature_hex: _,
                signature_verified,
                drv_hash_hex,
            } => {
                if parse_blake3_hex(&output_digest_hex.to_ascii_lowercase()).is_none() {
                    return DaemonHookRpcResponse::Error {
                        message: "invalid output_digest_hex: expected 64 hex chars".to_owned(),
                    };
                }
                let resolved_drv_hash = match drv_hash_hex {
                    Some(h) => {
                        let lower = h.to_ascii_lowercase();
                        if parse_blake3_hex(&lower).is_none() {
                            return DaemonHookRpcResponse::Error {
                                message: "invalid drv_hash_hex: expected 64 hex chars".to_owned(),
                            };
                        }
                        lower
                    }
                    None => blake3_hash_hex(drv_path.as_bytes()),
                };
                let count = {
                    let mut guard = self.runtime.lock().await;
                    let list = guard.hook_results.entry(drv_path).or_default();
                    list.push(StoredHookAttestation {
                        builder_key_id,
                        drv_hash_hex: resolved_drv_hash,
                        output_digest_hex: output_digest_hex.to_ascii_lowercase(),
                        signature_verified: signature_verified.unwrap_or(false),
                    });
                    list.len()
                };
                DaemonHookRpcResponse::Ok {
                    payload: serde_json::json!({ "attestation_count": count }),
                }
            }
            DaemonHookRpcRequest::LinkCreate { pool, ttl_secs } => {
                let ttl = ttl_secs
                    .unwrap_or(DEVICE_LINK_CODE_TTL_SECS)
                    .clamp(1, DEVICE_LINK_CODE_TTL_SECS);
                let nonce = match read_system_entropy_32() {
                    Ok(n) => n,
                    Err(err) => {
                        return DaemonHookRpcResponse::Error {
                            message: format!("failed to generate secure link code: {err}"),
                        };
                    }
                };
                let digest = blake3_hash_hex(&nonce);
                let short: String = digest.chars().take(32).collect();
                let code = format!("mantle-link-{short}");
                let record = HookLinkCodeRecord {
                    code: code.clone(),
                    pool: pool.unwrap_or_else(|| self.config.pool.clone()),
                    created_at_unix: now_secs,
                    expires_at_unix: now_secs.saturating_add(ttl),
                    redeemed_by: None,
                    revoked: false,
                };
                self.runtime
                    .lock()
                    .await
                    .hook_link_codes
                    .insert(code, record.clone());
                match serde_json::to_value(&record) {
                    Ok(payload) => DaemonHookRpcResponse::Ok { payload },
                    Err(err) => DaemonHookRpcResponse::Error {
                        message: format!("serialization error: {err}"),
                    },
                }
            }
            DaemonHookRpcRequest::LinkRedeem { code, peer } => {
                if peer.trim().is_empty() {
                    return DaemonHookRpcResponse::Error {
                        message: "peer identifier must be non-empty".to_owned(),
                    };
                }
                let mut guard = self.runtime.lock().await;
                let Some(record) = guard.hook_link_codes.get_mut(&code) else {
                    return DaemonHookRpcResponse::Error {
                        message: "link code not found".to_owned(),
                    };
                };
                if record.revoked {
                    return DaemonHookRpcResponse::Error {
                        message: "link code revoked".to_owned(),
                    };
                }
                if record.redeemed_by.is_some() {
                    return DaemonHookRpcResponse::Error {
                        message: "link code already redeemed (single-use)".to_owned(),
                    };
                }
                if now_secs > record.expires_at_unix {
                    return DaemonHookRpcResponse::Error {
                        message: "link code expired".to_owned(),
                    };
                }
                record.redeemed_by = Some(peer);
                let updated = record.clone();
                match serde_json::to_value(&updated) {
                    Ok(payload) => DaemonHookRpcResponse::Ok { payload },
                    Err(err) => DaemonHookRpcResponse::Error {
                        message: format!("serialization error: {err}"),
                    },
                }
            }
            DaemonHookRpcRequest::LinkRevoke { code } => {
                let mut guard = self.runtime.lock().await;
                let Some(record) = guard.hook_link_codes.get_mut(&code) else {
                    return DaemonHookRpcResponse::Error {
                        message: "link code not found".to_owned(),
                    };
                };
                record.revoked = true;
                let updated = record.clone();
                match serde_json::to_value(&updated) {
                    Ok(payload) => DaemonHookRpcResponse::Ok { payload },
                    Err(err) => DaemonHookRpcResponse::Error {
                        message: format!("serialization error: {err}"),
                    },
                }
            }
            DaemonHookRpcRequest::ObserveSpeed { sample_speed_milli } => {
                let updated = {
                    let mut guard = self.runtime.lock().await;
                    let clamped = sample_speed_milli.max(1);
                    guard.local_speed_milli = guard
                        .local_speed_milli
                        .saturating_mul(3)
                        .saturating_add(clamped)
                        / 4;
                    guard.local_speed_milli
                };
                DaemonHookRpcResponse::Ok {
                    payload: serde_json::json!({ "local_speed_milli": updated }),
                }
            }
            DaemonHookRpcRequest::Shutdown => {
                self.shutdown_flag.store(true, Ordering::Release);
                self.shutdown_notify.notify_waiters();
                DaemonHookRpcResponse::Ok {
                    payload: serde_json::json!({ "shutting_down": true }),
                }
            }
        }
    }

    async fn handle_hook_route(
        &self,
        pool: String,
        system: String,
        drv_path: String,
        required_features: Vec<String>,
        quorum_required: u8,
    ) -> DaemonHookRpcResponse {
        let target_pool = if pool.is_empty() {
            self.config.pool.clone()
        } else {
            pool
        };
        let drv_hash_hex = blake3_hash_hex(drv_path.as_bytes());
        let trusted_only = self.config.admission_mode == P2pPoolAdmissionMode::TrustedFleet;
        let required = match self.config.admission_mode {
            P2pPoolAdmissionMode::Quorum => {
                usize::from(quorum_required.max(self.config.quorum_min_builders).max(2))
            }
            P2pPoolAdmissionMode::TrustedFleet | P2pPoolAdmissionMode::ReplayVerified => 1,
        };

        let mut live_candidates = self
            .eligible_live_iroh_peers(Some(&system), &required_features, trusted_only)
            .await;
        let distinct_live_owners = live_candidates
            .iter()
            .map(|p| p.owner_id.as_str())
            .collect::<BTreeSet<_>>()
            .len();
        if distinct_live_owners < required {
            let _ = self.probe_peers().await;
            live_candidates = self
                .eligible_live_iroh_peers(Some(&system), &required_features, trusted_only)
                .await;
        }

        let distinct_live_owners = live_candidates
            .iter()
            .map(|p| p.owner_id.as_str())
            .collect::<BTreeSet<_>>()
            .len();

        // Path 1: Live Iroh QUIC dispatch when sufficient distinct-owner peers are reachable.
        if distinct_live_owners >= required {
            match self.config.admission_mode {
                P2pPoolAdmissionMode::Quorum => {
                    match self
                        .coordinator
                        .dispatch_quorum_build_with_min(
                            &live_candidates,
                            &drv_hash_hex,
                            &drv_path,
                            &[],
                            required,
                        )
                        .await
                    {
                        Ok(res) => {
                            let members: Vec<String> =
                                live_candidates.iter().map(|p| p.owner_id.clone()).collect();
                            self.sync_coordinator_into_pool_state(members).await;
                            let quarantined: Vec<String> =
                                self.all_quarantined_set().await.into_iter().collect();
                            let primary_uri = self
                                .primary_builder_uri_for(&res.verified_builders, &system)
                                .await;
                            let attestations: Vec<serde_json::Value> = res
                                .verified_builders
                                .iter()
                                .map(|builder_id| {
                                    serde_json::json!({
                                        "builder_key_id": builder_id,
                                        "drv_hash_hex": drv_hash_hex,
                                        "output_digest_hex": res.blake3_digest,
                                        "signature_verified": true,
                                    })
                                })
                                .collect();
                            return DaemonHookRpcResponse::Ok {
                                payload: serde_json::json!({
                                    "verdict": "place",
                                    "workers": res.verified_builders,
                                    "builder_uri": primary_uri,
                                    "pool": target_pool,
                                    "drv_hash_hex": drv_hash_hex,
                                    "quarantined": quarantined,
                                    "attestations": attestations,
                                }),
                            };
                        }
                        Err(P2pPoolError::EquivocationDetected { .. }) => {
                            self.sync_coordinator_into_pool_state(Vec::new()).await;
                            let quarantined: Vec<String> =
                                self.all_quarantined_set().await.into_iter().collect();
                            return DaemonHookRpcResponse::Ok {
                                payload: serde_json::json!({
                                    "verdict": "equivocation_quarantined",
                                    "workers": Vec::<String>::new(),
                                    "builder_uri": serde_json::Value::Null,
                                    "pool": serde_json::Value::Null,
                                    "drv_hash_hex": drv_hash_hex,
                                    "quarantined": quarantined,
                                    "attestations": Vec::<serde_json::Value>::new(),
                                }),
                            };
                        }
                        Err(_) => {
                            // Fail-open to local build on transient transport/execution failure
                            // so `nix-daemon` can build locally without breaking.
                            self.sync_coordinator_into_pool_state(Vec::new()).await;
                            let quarantined: Vec<String> =
                                self.all_quarantined_set().await.into_iter().collect();
                            return DaemonHookRpcResponse::Ok {
                                payload: serde_json::json!({
                                    "verdict": "nobody",
                                    "workers": Vec::<String>::new(),
                                    "builder_uri": serde_json::Value::Null,
                                    "pool": serde_json::Value::Null,
                                    "drv_hash_hex": drv_hash_hex,
                                    "quarantined": quarantined,
                                    "attestations": Vec::<serde_json::Value>::new(),
                                }),
                            };
                        }
                    }
                }
                P2pPoolAdmissionMode::TrustedFleet | P2pPoolAdmissionMode::ReplayVerified => {
                    if let Some(peer) = live_candidates.first()
                        && let Ok(artifact) = self
                            .coordinator
                            .client()
                            .build_dispatch(&peer.target, &drv_hash_hex, &drv_path, &[])
                            .await
                        && blake3_hash_hex(&artifact.nar_bytes) == artifact.blake3_digest
                    {
                        {
                            let mut state = self.pool_state.lock().await;
                            let req_owner = state.owner_id().to_owned();
                            state.record_completed_build(&req_owner, &peer.owner_id, 1, 1_000);
                        }
                        let builder_key = if trusted_only
                            && !self.config.trusted_builder_keys.contains(&peer.builder_id)
                        {
                            peer.target.peer_id().to_string()
                        } else {
                            peer.builder_id.clone()
                        };
                        let workers = vec![peer.builder_id.clone()];
                        let primary_uri = self.primary_builder_uri_for(&workers, &system).await;
                        let quarantined: Vec<String> =
                            self.all_quarantined_set().await.into_iter().collect();
                        return DaemonHookRpcResponse::Ok {
                            payload: serde_json::json!({
                                "verdict": "place",
                                "workers": workers,
                                "builder_uri": primary_uri,
                                "pool": target_pool,
                                "drv_hash_hex": drv_hash_hex,
                                "quarantined": quarantined,
                                "attestations": [{
                                    "builder_key_id": builder_key,
                                    "drv_hash_hex": drv_hash_hex,
                                    "output_digest_hex": artifact.blake3_digest,
                                    "signature_verified": true,
                                }],
                            }),
                        };
                    }
                }
            }
        }

        // Path 2: Manually registered peers + pre-recorded attestations (`register-peer`/`record-result`).
        let quarantined = self.all_quarantined_set().await;
        let (fallback_workers, fallback_uri, stored_attestations) = {
            let guard = self.runtime.lock().await;
            let atts: Vec<serde_json::Value> = guard
                .hook_results
                .get(&drv_path)
                .map(|list| {
                    list.iter()
                        .map(|att| {
                            serde_json::json!({
                                "builder_key_id": att.builder_key_id,
                                "drv_hash_hex": att.drv_hash_hex,
                                "output_digest_hex": att.output_digest_hex,
                                "signature_verified": att.signature_verified,
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            if atts.is_empty() {
                (Vec::new(), None, atts)
            } else {
                let mut seen_owners = BTreeSet::new();
                let mut chosen = Vec::new();
                let mut primary = None;
                for peer in guard.peers.values() {
                    if quarantined.contains(&peer.builder_id)
                        || peer.free_slots == 0
                        || !peer.pools.contains(&target_pool)
                        || !peer.systems.contains(&system)
                        || !required_features.iter().all(|f| peer.features.contains(f))
                    {
                        continue;
                    }
                    if seen_owners.insert(peer.owner_id.clone()) {
                        if primary.is_none() {
                            primary = Some(peer.builder_uri.clone());
                        }
                        chosen.push(peer.builder_id.clone());
                        if chosen.len() >= required {
                            break;
                        }
                    }
                }
                (chosen, primary, atts)
            }
        };

        let quarantined_vec: Vec<String> = quarantined.into_iter().collect();
        if fallback_workers.len() >= required {
            DaemonHookRpcResponse::Ok {
                payload: serde_json::json!({
                    "verdict": "place",
                    "workers": fallback_workers,
                    "builder_uri": fallback_uri,
                    "pool": target_pool,
                    "drv_hash_hex": drv_hash_hex,
                    "quarantined": quarantined_vec,
                    "attestations": stored_attestations,
                }),
            }
        } else {
            // Clean decline when insufficient distinct-owner peers are available so
            // `nix-daemon` falls back to building locally without breaking.
            DaemonHookRpcResponse::Ok {
                payload: serde_json::json!({
                    "verdict": "nobody",
                    "workers": Vec::<String>::new(),
                    "builder_uri": serde_json::Value::Null,
                    "pool": serde_json::Value::Null,
                    "drv_hash_hex": drv_hash_hex,
                    "quarantined": quarantined_vec,
                    "attestations": stored_attestations,
                }),
            }
        }
    }

    async fn primary_builder_uri_for(&self, workers: &[String], system: &str) -> Option<String> {
        let first = workers.first()?;
        let guard = self.runtime.lock().await;
        if let Some(peer) = guard.peers.values().find(|p| p.builder_id == *first) {
            return Some(peer.builder_uri.clone());
        }
        Some(format!("iroh://{first} {system}"))
    }
}

fn link_code_error_code(err: LinkCodeError) -> &'static str {
    match err {
        LinkCodeError::EmptyIdentity => "empty_identity",
        LinkCodeError::UnknownCode => "unknown_code",
        LinkCodeError::Expired => "expired",
        LinkCodeError::AlreadyRedeemed => "already_redeemed",
        LinkCodeError::MemberRevoked => "member_revoked",
        LinkCodeError::DeviceLimitExceeded => "device_limit_exceeded",
    }
}

/// Running handle for a live Iroh QUIC + Unix-socket P2P Builder Pool daemon.
pub struct P2pPoolDaemonHandle {
    shared: Arc<DaemonShared>,
    router: Router,
    unix_task: Option<JoinHandle<()>>,
    probe_task: Option<JoinHandle<()>>,
}

impl fmt::Debug for P2pPoolDaemonHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("P2pPoolDaemonHandle")
            .field("endpoint_id", &self.shared.endpoint.id())
            .field("socket_path", &self.shared.config.socket_path)
            .finish()
    }
}

impl P2pPoolDaemonHandle {
    pub fn endpoint_id(&self) -> EndpointId {
        self.shared.endpoint.id()
    }

    pub fn bound_sockets(&self) -> Vec<SocketAddr> {
        self.shared.endpoint.bound_sockets()
    }

    pub fn socket_path(&self) -> &Path {
        &self.shared.config.socket_path
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.shared.endpoint
    }

    pub async fn probe_peers(&self) -> usize {
        self.shared.probe_peers().await
    }

    /// Authorize an additional peer Iroh [`EndpointId`] on this running daemon's pool handler.
    pub async fn authorize_peer_endpoint(&self, endpoint_id: EndpointId) {
        self.shared
            .pool_state
            .lock()
            .await
            .authorize_endpoint(endpoint_id);
    }

    pub async fn wait_for_shutdown_signal(&self) {
        while !self.shared.shutdown_flag.load(Ordering::Acquire) {
            self.shared.shutdown_notify.notified().await;
        }
    }

    pub async fn shutdown(mut self) -> Result<(), P2pPoolError> {
        self.shared.shutdown_flag.store(true, Ordering::Release);
        self.shared.shutdown_notify.notify_waiters();
        if let Some(task) = self.unix_task.take() {
            let _ = task.await;
        }
        if let Some(task) = self.probe_task.take() {
            let _ = task.await;
        }
        let _ = fs::remove_file(&self.shared.config.socket_path);
        self.router
            .shutdown()
            .await
            .map_err(|err| P2pPoolError::Transport(format!("router shutdown error: {err}")))?;
        self.shared.endpoint.close().await;
        Ok(())
    }
}

/// Start a live Iroh QUIC + Unix-socket P2P Builder Pool daemon using the configured executor
/// (`--executor auto|mantle|nix`, defaulting to [`HybridBuildExecutor`]).
pub async fn start_p2p_pool_daemon(
    config: P2pPoolDaemonConfig,
) -> Result<P2pPoolDaemonHandle, P2pPoolError> {
    let executor: Arc<dyn NarBuildExecutor> = match config.executor_kind {
        P2pPoolExecutorKind::Auto => Arc::new(HybridBuildExecutor::new(
            MantleBuildExecutor::new().with_binary(&config.mantle_bin),
            NixStoreBuildExecutor::new().with_binary(&config.nix_store_bin),
        )),
        P2pPoolExecutorKind::Mantle => {
            Arc::new(MantleBuildExecutor::new().with_binary(&config.mantle_bin))
        }
        P2pPoolExecutorKind::Nix => {
            Arc::new(NixStoreBuildExecutor::new().with_binary(&config.nix_store_bin))
        }
    };
    start_p2p_pool_daemon_with_executor(config, executor).await
}

/// Start a live Iroh QUIC + Unix-socket P2P Builder Pool daemon with an explicit [`NarBuildExecutor`].
pub async fn start_p2p_pool_daemon_with_executor(
    config: P2pPoolDaemonConfig,
    executor: Arc<dyn NarBuildExecutor>,
) -> Result<P2pPoolDaemonHandle, P2pPoolError> {
    config.validate().map_err(P2pPoolError::InvalidRequest)?;
    let lending_cap = config.effective_lending_cap()?;
    let secret_key = match config.iroh_secret_key.as_deref() {
        Some(key_path) => load_iroh_secret_key_readonly(key_path)?,
        None => load_or_create_iroh_secret_key(config.state_dir.as_deref())?,
    };

    let parsed_relay = match &config.relay_url {
        Some(raw) => Some(raw.parse::<RelayUrl>().map_err(|err| {
            P2pPoolError::InvalidRequest(format!("invalid relay URL '{raw}': {err}"))
        })?),
        None => None,
    };
    let relay_mode = match &parsed_relay {
        Some(url) => RelayMode::Custom(RelayMap::from_iter([url.clone()])),
        None => RelayMode::Disabled,
    };

    let bind_addr = SocketAddr::new(config.bind_ip, config.listen_port);
    let mut ep_builder = Endpoint::builder(presets::Minimal)
        .secret_key(secret_key)
        .relay_mode(relay_mode)
        .alpns(vec![P2P_BUILDER_POOL_ALPN.to_vec()])
        .clear_ip_transports();
    ep_builder = match bind_addr {
        SocketAddr::V4(v4) => ep_builder
            .bind_addr(v4)
            .map_err(|err| P2pPoolError::Transport(format!("bind IPv4 {v4}: {err}")))?,
        SocketAddr::V6(v6) => ep_builder
            .bind_addr(v6)
            .map_err(|err| P2pPoolError::Transport(format!("bind IPv6 {v6}: {err}")))?,
    };
    let endpoint = ep_builder
        .bind()
        .await
        .map_err(|err| P2pPoolError::Transport(format!("bind Iroh endpoint: {err}")))?;
    let local_endpoint_id = endpoint.id();

    let builder_id = config
        .builder_id
        .clone()
        .unwrap_or_else(|| default_host_identifier(local_endpoint_id));
    let owner_id = config
        .owner_id
        .clone()
        .unwrap_or_else(|| builder_id.clone());

    let mut initial_state = P2pPoolState::new(&builder_id, &owner_id, lending_cap)?;
    let mut peers = BTreeMap::new();

    // Load fleet peers from `--peers-file` (`kiln.mantle-cas-peers.v1`), skipping self.
    if let Some(ref peers_path) = config.peers_file {
        let manifest = load_mantle_cas_peers_manifest(peers_path).map_err(|err| {
            P2pPoolError::InvalidRequest(format!(
                "failed to load peers file {}: {err}",
                peers_path.display()
            ))
        })?;
        for peer in manifest.peers {
            let Some(ep_hex) = peer.endpoint_id() else {
                continue;
            };
            let ep_id: EndpointId = ep_hex.parse().map_err(|err| {
                P2pPoolError::InvalidRequest(format!(
                    "invalid Iroh EndpointId '{ep_hex}' for peer '{}' in {}: {err}",
                    peer.host,
                    peers_path.display()
                ))
            })?;
            if ep_id == local_endpoint_id || peer.host == builder_id {
                continue;
            }
            let resolved_port =
                peer.pool_port
                    .or(config.peer_port)
                    .unwrap_or(if config.listen_port != 0 {
                        config.listen_port
                    } else {
                        peer.iroh_port
                    });
            let direct_addr = peer
                .address
                .parse::<IpAddr>()
                .ok()
                .map(|ip| SocketAddr::new(ip, resolved_port));
            let target = build_peer_dial_target(ep_id, direct_addr, parsed_relay.as_ref());
            let mut systems = BTreeSet::new();
            let mut features = BTreeSet::new();
            for cap in &peer.capabilities {
                if is_nix_system_capability(cap) {
                    systems.insert(cap.clone());
                } else {
                    features.insert(cap.clone());
                }
            }
            if systems.is_empty() {
                systems.insert(default_local_system().to_owned());
            }
            let primary_sys = systems
                .iter()
                .next()
                .cloned()
                .unwrap_or_else(|| default_local_system().to_owned());
            let ep_str = ep_id.to_string();
            initial_state.register_peer(RegisteredPeerRecord {
                builder_id: peer.host.clone(),
                owner_id: peer.host.clone(),
                endpoint_id: ep_id,
            });
            peers.insert(
                ep_str.clone(),
                DaemonPeerEntry {
                    key: ep_str.clone(),
                    builder_id: peer.host.clone(),
                    owner_id: peer.host.clone(),
                    endpoint_id: Some(ep_id),
                    target,
                    pools: BTreeSet::from([config.pool.clone()]),
                    systems,
                    features,
                    speed_milli: 1_000,
                    physical_cores: 4,
                    free_slots: 4,
                    builder_uri: format!("iroh://{ep_str} {primary_sys}"),
                    ed25519_pubkey_hex: Some(ep_str),
                    reachable: false,
                },
            );
        }
    }

    // Apply `--peer=<endpoint_id>@<ip>:<port>` CLI overrides, skipping self.
    for spec in &config.peers {
        if spec.endpoint_id == local_endpoint_id
            || spec.builder_id.as_deref() == Some(builder_id.as_str())
        {
            continue;
        }
        let ep_str = spec.endpoint_id.to_string();
        let short: String = ep_str.chars().take(12).collect();
        let b_id = spec
            .builder_id
            .clone()
            .unwrap_or_else(|| format!("peer-{short}"));
        let o_id = spec.owner_id.clone().unwrap_or_else(|| b_id.clone());
        let target = build_peer_dial_target(
            spec.endpoint_id,
            Some(spec.socket_addr),
            parsed_relay.as_ref(),
        );
        let primary_sys = default_local_system().to_owned();
        initial_state.register_peer(RegisteredPeerRecord {
            builder_id: b_id.clone(),
            owner_id: o_id.clone(),
            endpoint_id: spec.endpoint_id,
        });
        peers.insert(
            ep_str.clone(),
            DaemonPeerEntry {
                key: ep_str.clone(),
                builder_id: b_id,
                owner_id: o_id,
                endpoint_id: Some(spec.endpoint_id),
                target,
                pools: BTreeSet::from([config.pool.clone()]),
                systems: BTreeSet::from([primary_sys.clone()]),
                features: BTreeSet::new(),
                speed_milli: 1_000,
                physical_cores: 4,
                free_slots: 4,
                builder_uri: format!("iroh://{ep_str} {primary_sys}"),
                ed25519_pubkey_hex: Some(ep_str),
                reachable: false,
            },
        );
    }

    // Authorize any Ed25519 EndpointIds listed in `trusted_builder_keys`.
    for trusted_key in &config.trusted_builder_keys {
        let hex_candidate = trusted_key.strip_prefix("ed25519:").unwrap_or(trusted_key);
        if let Some(bytes) = decode_hex_32_lower(hex_candidate)
            && let Ok(ep_id) = EndpointId::from_bytes(&bytes)
        {
            initial_state.authorize_endpoint(ep_id);
        }
    }

    let pool_state = Arc::new(Mutex::new(initial_state));
    let handler = P2pPoolProtocolHandler::new(Arc::clone(&pool_state), executor)
        .with_rpc_timeout(config.rpc_timeout);
    let router = spawn_p2p_pool_router(endpoint.clone(), handler);

    let client = P2pPoolClient::new(endpoint.clone()).with_rpc_timeout(config.rpc_timeout);
    let min_owners = usize::from(config.quorum_min_builders.max(2));
    let coordinator = QuorumBuildCoordinator::new(client, &owner_id, min_owners)?;

    // Bind Unix domain socket (strict owner-only 0o600, refusing symlinks/non-sockets).
    if let Some(parent) = config.socket_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| {
            P2pPoolError::Transport(format!(
                "failed to create socket parent dir {}: {err}",
                parent.display()
            ))
        })?;
        let parent_meta = fs::symlink_metadata(parent).map_err(|err| {
            P2pPoolError::Transport(format!(
                "failed to stat socket parent dir {}: {err}",
                parent.display()
            ))
        })?;
        if parent_meta.file_type().is_symlink() || !parent_meta.is_dir() {
            return Err(P2pPoolError::Transport(format!(
                "refusing symlink or non-directory socket parent {}",
                parent.display()
            )));
        }
    }
    match fs::symlink_metadata(&config.socket_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.file_type().is_socket() {
                return Err(P2pPoolError::Transport(format!(
                    "refusing to unlink non-socket or symlink path {}",
                    config.socket_path.display()
                )));
            }
            fs::remove_file(&config.socket_path).map_err(|err| {
                P2pPoolError::Transport(format!(
                    "failed to remove stale socket {}: {err}",
                    config.socket_path.display()
                ))
            })?;
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(P2pPoolError::Transport(format!(
                "failed to stat socket path {}: {err}",
                config.socket_path.display()
            )));
        }
    }
    let listener = UnixListener::bind(&config.socket_path).map_err(|err| {
        P2pPoolError::Transport(format!(
            "failed to bind Unix socket {}: {err}",
            config.socket_path.display()
        ))
    })?;
    if let Err(err) = fs::set_permissions(
        &config.socket_path,
        fs::Permissions::from_mode(DAEMON_UNIX_SOCKET_MODE),
    ) {
        let _ = fs::remove_file(&config.socket_path);
        return Err(P2pPoolError::Transport(format!(
            "failed to set {DAEMON_UNIX_SOCKET_MODE:#o} permissions on socket {}: {err}",
            config.socket_path.display()
        )));
    }
    let socket_owner_uid = fs::symlink_metadata(&config.socket_path)
        .map_err(|err| {
            let _ = fs::remove_file(&config.socket_path);
            P2pPoolError::Transport(format!(
                "failed to read bound socket metadata {}: {err}",
                config.socket_path.display()
            ))
        })?
        .uid();

    let initial_speed = config.initial_speed_milli.max(1);
    let probe_interval = config.probe_interval;
    let shared = Arc::new(DaemonShared {
        config,
        endpoint,
        pool_state,
        coordinator,
        runtime: Arc::new(Mutex::new(DaemonRuntimeState {
            peers,
            manual_quarantined: BTreeSet::new(),
            hook_results: BTreeMap::new(),
            hook_link_codes: BTreeMap::new(),
            built_by: BTreeMap::new(),
            local_speed_milli: initial_speed,
        })),
        clock: PoolClock::system(),
        shutdown_flag: Arc::new(AtomicBool::new(false)),
        shutdown_notify: Arc::new(Notify::new()),
    });

    // Run one initial concurrent peer reachability probe over live Iroh QUIC.
    let _ = shared.probe_peers().await;

    let unix_shared = Arc::clone(&shared);
    let unix_task = tokio::spawn(async move {
        serve_daemon_unix_socket(listener, unix_shared, socket_owner_uid).await;
    });

    let probe_shared = Arc::clone(&shared);
    let probe_task = tokio::spawn(async move {
        loop {
            if probe_shared.shutdown_flag.load(Ordering::Acquire) {
                break;
            }
            tokio::select! {
                _ = probe_shared.shutdown_notify.notified() => break,
                _ = tokio::time::sleep(probe_interval) => {
                    if probe_shared.shutdown_flag.load(Ordering::Acquire) {
                        break;
                    }
                    let _ = probe_shared.probe_peers().await;
                }
            }
        }
    });

    Ok(P2pPoolDaemonHandle {
        shared,
        router,
        unix_task: Some(unix_task),
        probe_task: Some(probe_task),
    })
}

async fn serve_daemon_unix_socket(
    listener: UnixListener,
    shared: Arc<DaemonShared>,
    expected_uid: u32,
) {
    let conn_semaphore = Arc::new(Semaphore::new(MAX_CONCURRENT_UNIX_SOCKET_CONNS));
    let mut conns = JoinSet::new();
    loop {
        if shared.shutdown_flag.load(Ordering::Acquire) {
            break;
        }
        tokio::select! {
            _ = shared.shutdown_notify.notified() => break,
            _ = conns.join_next(), if !conns.is_empty() => {}
            accepted = listener.accept() => {
                let Ok((stream, _)) = accepted else {
                    break;
                };
                if shared.shutdown_flag.load(Ordering::Acquire) {
                    break;
                }
                let Ok(permit) = conn_semaphore.clone().try_acquire_owned() else {
                    drop(stream);
                    continue;
                };
                let conn_shared = Arc::clone(&shared);
                conns.spawn(async move {
                    let _permit = permit;
                    let _ = handle_daemon_unix_connection(stream, conn_shared, expected_uid).await;
                });
            }
        }
    }
    while conns.join_next().await.is_some() {}
}

async fn handle_daemon_unix_connection(
    stream: UnixStream,
    shared: Arc<DaemonShared>,
    expected_uid: u32,
) -> std::io::Result<()> {
    let peer_cred = stream.peer_cred()?;
    let peer_uid = peer_cred.uid();
    if peer_uid != expected_uid && peer_uid != 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("unauthorized Unix socket peer uid {peer_uid} (expected {expected_uid} or 0)"),
        ));
    }
    let io_timeout = shared.config.rpc_timeout;
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half.take(MAX_DAEMON_UNIX_RPC_BYTES as u64));
    let mut line = String::new();
    let read_res = timeout(io_timeout, reader.read_line(&mut line)).await;
    let Ok(Ok(bytes_read)) = read_res else {
        return Ok(());
    };
    if bytes_read == 0 {
        return Ok(());
    }
    let response_json = shared.handle_unix_json_line(&line).await;
    let _ = timeout(io_timeout, async {
        write_half.write_all(response_json.as_bytes()).await?;
        write_half.write_all(b"\n").await?;
        write_half.flush().await
    })
    .await;
    Ok(())
}

/// Run the live Iroh QUIC P2P Builder Pool daemon until `SIGINT`, `SIGTERM`, or Unix-socket `shutdown`.
pub fn run_p2p_pool_daemon_blocking(config: P2pPoolDaemonConfig) -> Result<(), String> {
    config.validate()?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|err| format!("failed to build tokio runtime for kiln pool daemon: {err}"))?;
    runtime.block_on(async move {
        let handle = start_p2p_pool_daemon(config)
            .await
            .map_err(|err| err.to_string())?;
        let addrs: Vec<String> = handle
            .bound_sockets()
            .into_iter()
            .map(|sock| sock.to_string())
            .collect();
        eprintln!(
            "kiln pool daemon ready: endpoint_id={} listen_addrs=[{}] socket={}",
            handle.endpoint_id(),
            addrs.join(","),
            handle.socket_path().display()
        );
        wait_for_daemon_termination(&handle).await;
        handle.shutdown().await.map_err(|err| err.to_string())
    })
}

#[cfg(unix)]
async fn wait_for_daemon_termination(handle: &P2pPoolDaemonHandle) {
    use tokio::signal::unix::{SignalKind, signal};
    let mut sigterm = signal(SignalKind::terminate()).ok();
    tokio::select! {
        _ = handle.wait_for_shutdown_signal() => {}
        _ = tokio::signal::ctrl_c() => {}
        _ = async {
            if let Some(ref mut term) = sigterm {
                term.recv().await;
            } else {
                std::future::pending::<()>().await;
            }
        } => {}
    }
}

#[cfg(not(unix))]
async fn wait_for_daemon_termination(handle: &P2pPoolDaemonHandle) {
    tokio::select! {
        _ = handle.wait_for_shutdown_signal() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn parse_blake3_hex_round_trips_and_rejects_non_canonical_inputs() {
        let hex = blake3_hash_hex(b"kiln-p2p-builder-pool");
        let parsed = parse_blake3_hex(&hex);
        assert!(parsed.is_some());
        assert_eq!(parse_blake3_hex("not-hex"), None);
        assert_eq!(parse_blake3_hex(&hex.to_uppercase()), None);
    }

    #[tokio::test]
    async fn nix_store_build_executor_runs_import_realise_and_export_via_shell_adapter()
    -> Result<(), Box<dyn std::error::Error>> {
        let tmp = tempfile::tempdir()?;
        let script_path = tmp.path().join("fake-nix-store.sh");
        let log_path = tmp.path().join("calls.log");
        let script = format!(
            "#!/bin/sh\nset -eu\necho \"$@\" >> \"{}\"\ncase \"$1\" in\n  --import)\n    cat >/dev/null\n    echo '/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-in'\n    ;;\n  --realise)\n    echo '/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-out'\n    ;;\n  --export)\n    printf 'NAR-EXPORT-BYTES:%s' \"$2\"\n    ;;\n  *)\n    echo 'unexpected arg' >&2\n    exit 1\n    ;;\nesac\n",
            log_path.display()
        );
        std::fs::write(&script_path, script)?;
        std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755))?;

        let executor = NixStoreBuildExecutor::new().with_binary(&script_path);
        let built = executor
            .execute_build(
                "0123456789abcdef",
                "/nix/store/cccccccccccccccccccccccccccccccc-demo.drv",
                b"fake-nar-input",
            )
            .await?;
        assert_eq!(
            built.output_path,
            "/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-out"
        );
        assert_eq!(
            built.nar_bytes,
            b"NAR-EXPORT-BYTES:/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-out"
        );

        let imported = executor.import_nar(&built.nar_bytes).await?;
        assert_eq!(
            imported,
            vec!["/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-in".to_owned()]
        );

        let log = std::fs::read_to_string(&log_path)?;
        let lines: Vec<&str> = log.lines().collect();
        assert_eq!(
            lines,
            vec![
                "--import",
                "--realise /nix/store/cccccccccccccccccccccccccccccccc-demo.drv",
                "--export /nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-out",
                "--import",
            ]
        );
        Ok(())
    }

    #[test]
    fn quorum_coordinator_rejects_threshold_below_two() {
        let cap = LendingCapSpec {
            cpus: 4,
            memory_mib: 4_096,
            max_jobs: 2,
        };
        let state = P2pPoolState::new("b1", "alice", cap);
        assert!(state.is_ok());
        let bad_cap = LendingCapSpec {
            cpus: 2,
            memory_mib: 4_096,
            max_jobs: 4,
        };
        assert!(matches!(
            P2pPoolState::new("b1", "alice", bad_cap),
            Err(P2pPoolError::InvalidLendingCap(
                LendingCapError::JobsExceedCpus
            ))
        ));
    }

    #[test]
    fn load_iroh_secret_key_readonly_supports_64_hex_and_32_raw_without_mutation()
    -> Result<(), Box<dyn std::error::Error>> {
        let tmp = tempfile::tempdir()?;
        let raw_bytes: [u8; 32] = [
            0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0x10, 0x32, 0x54, 0x76, 0x98, 0xba,
            0xdc, 0xfe, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x00, 0x11, 0x22, 0x33, 0x44, 0x55,
            0x66, 0x77, 0x88, 0x99,
        ];
        let expected_id = SecretKey::from_bytes(&raw_bytes).public();

        let hex_str: String = raw_bytes.iter().map(|b| format!("{b:02x}")).collect();
        let hex_path = tmp.path().join("cas-iroh-secret.key");
        let hex_with_ws = format!("  {hex_str}\n");
        std::fs::write(&hex_path, &hex_with_ws)?;
        std::fs::set_permissions(&hex_path, std::fs::Permissions::from_mode(0o400))?;

        let loaded_hex = load_iroh_secret_key_readonly(&hex_path)?;
        assert_eq!(loaded_hex.public(), expected_id);
        // Verify read-only: file contents and permissions untouched.
        assert_eq!(std::fs::read_to_string(&hex_path)?, hex_with_ws);
        assert_eq!(
            std::fs::metadata(&hex_path)?.permissions().mode() & 0o777,
            0o400
        );

        let raw_path = tmp.path().join("raw-iroh-secret.key");
        std::fs::write(&raw_path, raw_bytes)?;
        let loaded_raw = load_iroh_secret_key_readonly(&raw_path)?;
        assert_eq!(loaded_raw.public(), expected_id);

        // Fail-closed on invalid length, invalid hex, non-UTF-8 non-32-byte, and missing file.
        let bad_len = tmp.path().join("bad-len.key");
        std::fs::write(&bad_len, "abcd")?;
        assert!(load_iroh_secret_key_readonly(&bad_len).is_err());

        let bad_hex = tmp.path().join("bad-hex.key");
        std::fs::write(&bad_hex, "z".repeat(64))?;
        assert!(load_iroh_secret_key_readonly(&bad_hex).is_err());

        let bad_bin = tmp.path().join("bad-bin.key");
        std::fs::write(&bad_bin, [0xffu8; 31])?;
        assert!(load_iroh_secret_key_readonly(&bad_bin).is_err());

        assert!(load_iroh_secret_key_readonly(&tmp.path().join("missing.key")).is_err());
        Ok(())
    }

    #[test]
    fn canonical_nar_encoder_is_deterministic_across_trees_and_enforces_bounds()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::os::unix::fs::symlink;

        let tmp = tempfile::tempdir()?;
        let tree_a = tmp.path().join("tree-a");
        let tree_b = tmp.path().join("tree-b");

        // Build tree_a in one order.
        std::fs::create_dir_all(tree_a.join("bin"))?;
        std::fs::create_dir_all(tree_a.join("share/doc"))?;
        std::fs::write(tree_a.join("share/doc/readme.txt"), b"deterministic-nar\n")?;
        std::fs::write(tree_a.join("bin/tool"), b"#!/bin/sh\necho ok\n")?;
        std::fs::set_permissions(
            tree_a.join("bin/tool"),
            std::fs::Permissions::from_mode(0o755),
        )?;
        symlink("share/doc/readme.txt", tree_a.join("README"))?;

        // Build tree_b in reverse insertion order.
        std::fs::create_dir_all(tree_b.join("share/doc"))?;
        symlink("share/doc/readme.txt", tree_b.join("README"))?;
        std::fs::create_dir_all(tree_b.join("bin"))?;
        std::fs::write(tree_b.join("bin/tool"), b"#!/bin/sh\necho ok\n")?;
        std::fs::set_permissions(
            tree_b.join("bin/tool"),
            std::fs::Permissions::from_mode(0o755),
        )?;
        std::fs::write(tree_b.join("share/doc/readme.txt"), b"deterministic-nar\n")?;

        let nar_a = encode_canonical_nar(&tree_a, DEFAULT_MAX_P2P_POOL_FRAME_BYTES)?;
        let nar_b = encode_canonical_nar(&tree_b, DEFAULT_MAX_P2P_POOL_FRAME_BYTES)?;
        assert_eq!(nar_a, nar_b);
        assert_eq!(blake3_hash_hex(&nar_a), blake3_hash_hex(&nar_b));
        assert!(starts_with_nix_nar_magic(&nar_a));

        // Changing executable bit changes canonical NAR output.
        std::fs::set_permissions(
            tree_b.join("bin/tool"),
            std::fs::Permissions::from_mode(0o644),
        )?;
        let nar_non_exec = encode_canonical_nar(&tree_b, DEFAULT_MAX_P2P_POOL_FRAME_BYTES)?;
        assert_ne!(nar_a, nar_non_exec);

        // Enforce strict max_bytes bound fail-closed.
        assert!(matches!(
            encode_canonical_nar(&tree_a, 32),
            Err(P2pPoolError::FrameTooLarge { .. })
        ));

        // Differential check against `nix-store --dump` when available on host.
        if let Ok(output) = Command::new("nix-store")
            .arg("--dump")
            .arg(&tree_a)
            .output()
            && output.status.success()
        {
            assert_eq!(
                nar_a, output.stdout,
                "canonical NAR encoder must match nix-store --dump bit-for-bit"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn mantle_and_hybrid_executors_build_and_route_without_nix_store()
    -> Result<(), Box<dyn std::error::Error>> {
        let tmp = tempfile::tempdir()?;
        let fake_mantle = tmp.path().join("fake-mantle.sh");
        let work_log = tmp.path().join("mantle-work.log");
        let script = format!(
            "#!/bin/sh\nset -eu\nstate_dir=\"$2\"\nstore_dir=\"$4\"\nncl_file=\"$7\"\n[ -d \"$state_dir\" ]\n[ -d \"$store_dir\" ]\necho \"$store_dir\" >> \"{}\"\nout_dir=\"$store_dir/177gxi892srzvsxabwhi5c1cgvjh4l6r-demo\"\nmkdir -p \"$out_dir/bin\"\ncat \"$ncl_file\" > \"$out_dir/source.ncl\"\nprintf '#!/bin/sh\\necho hi\\n' > \"$out_dir/bin/hello\"\nchmod 0755 \"$out_dir/bin/hello\"\nchmod 0555 \"$out_dir/bin\"\nchmod 0555 \"$out_dir\"\nprintf '{{\"schema\":\"crunch-build-report-v1\",\"outcomes\":[{{\"outputs\":[{{\"name\":\"out\",\"path\":\"%s\",\"artifact_attestation\":{{\"logical_path\":\"/mantle/store/177gxi892srzvsxabwhi5c1cgvjh4l6r-demo\"}}}}]}}]}}\\n' \"$out_dir\"\n",
            work_log.display()
        );
        std::fs::write(&fake_mantle, script)?;
        std::fs::set_permissions(&fake_mantle, std::fs::Permissions::from_mode(0o755))?;

        let fake_nix = tmp.path().join("fake-nix-store.sh");
        let nix_script = "#!/bin/sh\nset -eu\ncase \"$1\" in\n  --import) cat >/dev/null; echo '/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-in' ;;\n  --realise) echo '/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-out' ;;\n  --export) printf 'NIX-NAR-OUT' ;;\n  *) exit 1 ;;\nesac\n";
        std::fs::write(&fake_nix, nix_script)?;
        std::fs::set_permissions(&fake_nix, std::fs::Permissions::from_mode(0o755))?;

        let hybrid = HybridBuildExecutor::new(
            MantleBuildExecutor::new().with_binary(&fake_mantle),
            NixStoreBuildExecutor::new().with_binary(&fake_nix),
        );

        let ncl_body = b"{ name = \"demo\", builder = \"/bin/sh\" }";
        let built_1 = hybrid.execute_build("hash-1", "demo.ncl", ncl_body).await?;
        let built_2 = hybrid
            .execute_build("hash-1", "mantle:demo", ncl_body)
            .await?;
        assert_eq!(
            built_1.output_path,
            "/mantle/store/177gxi892srzvsxabwhi5c1cgvjh4l6r-demo"
        );
        assert_eq!(built_1.nar_bytes, built_2.nar_bytes);
        assert!(starts_with_nix_nar_magic(&built_1.nar_bytes));

        // Verify isolated temp workspaces (including read-only 0555 outputs) were cleaned up.
        let recorded_dirs = std::fs::read_to_string(&work_log)?;
        for line in recorded_dirs.lines() {
            let store_path = Path::new(line.trim());
            assert!(
                !store_path.exists(),
                "isolated temp store dir should be cleaned up: {}",
                store_path.display()
            );
        }

        // Legacy Nix `.drv` routes to NixStoreBuildExecutor.
        let built_nix = hybrid
            .execute_build(
                "hash-nix",
                "/nix/store/cccccccccccccccccccccccccccccccc-legacy.drv",
                b"",
            )
            .await?;
        assert_eq!(
            built_nix.output_path,
            "/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-out"
        );
        assert_eq!(built_nix.nar_bytes, b"NIX-NAR-OUT");

        // Real `mantle` binary smoke check when present on host (zero nix-store).
        if Command::new("mantle").arg("--version").output().is_ok() {
            let real_hybrid = HybridBuildExecutor::new(
                MantleBuildExecutor::new(),
                NixStoreBuildExecutor::new().with_binary("/nonexistent/nix-store"),
            );
            let real_ncl = br#"{
  name = "kiln-p2p-real-mantle-unit",
  system = "x86_64-linux",
  builder = "/bin/sh",
  args = ["-c", "echo 'mantle-p2p-ok' > $out"],
}"#;
            let r1 = real_hybrid
                .execute_build("real-hash", "mantle:real-unit", real_ncl)
                .await?;
            let r2 = real_hybrid
                .execute_build("real-hash", "real-unit.ncl", real_ncl)
                .await?;
            assert!(r1.output_path.starts_with("/mantle/store/"));
            assert_eq!(r1.output_path, r2.output_path);
            assert_eq!(r1.nar_bytes, r2.nar_bytes);
            assert!(starts_with_nix_nar_magic(&r1.nar_bytes));
        }

        Ok(())
    }

    #[test]
    fn mantle_work_dir_suffix_fails_closed_when_entropy_unavailable() {
        let zero_suffix: String = blake3_hash_hex(&[0u8; 32]).chars().take(12).collect();
        let err = derive_mantle_work_dir_suffix(Err(P2pPoolError::Transport(
            "entropy source unavailable".to_owned(),
        )));
        assert!(matches!(err, Err(P2pPoolError::Transport(_))));

        let ok_suffix = derive_mantle_work_dir_suffix(Ok([0x42u8; 32]));
        assert!(ok_suffix.is_ok());
        if let Ok(suffix) = ok_suffix {
            assert_eq!(suffix.len(), 12);
            assert_ne!(suffix, zero_suffix);
        }
    }

    #[tokio::test]
    async fn nix_store_executor_rejects_invalid_drv_path_and_bounds_oversized_export_incrementally()
    -> Result<(), Box<dyn std::error::Error>> {
        let tmp = tempfile::tempdir()?;
        let script_path = tmp.path().join("fake-nix-store-big.sh");
        // Emits 256 KiB of stdout when `--export` is called.
        let script = "#!/bin/sh\nset -eu\ncase \"$1\" in\n  --realise)\n    echo '/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-out'\n    ;;\n  --export)\n    dd if=/dev/zero bs=1024 count=256 2>/dev/null\n    ;;\n  *)\n    exit 1\n    ;;\nesac\n";
        std::fs::write(&script_path, script)?;
        std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755))?;

        let executor = NixStoreBuildExecutor::new()
            .with_binary(&script_path)
            .with_max_export_bytes(4096);

        // Invalid drv_path (not a canonical /nix/store/<32-base32>-<name>) must fail closed.
        for bad_drv in [
            "/etc/passwd",
            "/nix/store/../evil.drv",
            "/nix/store/short-bad.drv",
            "--option",
        ] {
            let err = executor.execute_build("h1", bad_drv, b"").await;
            assert!(
                matches!(err, Err(P2pPoolError::InvalidRequest(_))),
                "expected InvalidRequest for bad drv_path '{bad_drv}', got {err:?}"
            );
        }

        // Oversized export must fail closed incrementally with FrameTooLarge.
        let err = executor
            .execute_build(
                "h2",
                "/nix/store/cccccccccccccccccccccccccccccccc-demo.drv",
                b"",
            )
            .await;
        assert!(
            matches!(err, Err(P2pPoolError::FrameTooLarge { max: 4096, .. })),
            "expected FrameTooLarge for oversized export, got {err:?}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn mantle_executor_rejects_arbitrary_host_traversal_and_symlink_ncl_paths()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::os::unix::fs::symlink;

        let tmp = tempfile::tempdir()?;
        let allowed_root = tmp.path().join("recipes");
        let outside_dir = tmp.path().join("outside");
        std::fs::create_dir_all(&allowed_root)?;
        std::fs::create_dir_all(&outside_dir)?;

        let outside_ncl = outside_dir.join("secret.ncl");
        std::fs::write(&outside_ncl, b"{ name = \"secret\" }")?;
        let symlink_ncl = allowed_root.join("escape.ncl");
        symlink(&outside_ncl, &symlink_ncl)?;

        // Without allowed_recipe_roots, any local host .ncl path fails closed.
        let strict_exec = MantleBuildExecutor::new().with_binary("/bin/false");
        assert!(matches!(
            strict_exec
                .execute_build("h1", &outside_ncl.display().to_string(), b"")
                .await,
            Err(P2pPoolError::InvalidRequest(_))
        ));

        // Even with an admitted root, outside paths, `..` traversals, and symlinks fail closed.
        let rooted_exec = MantleBuildExecutor::new()
            .with_binary("/bin/false")
            .with_allowed_recipe_root(&allowed_root);
        let traversal = format!("{}/../outside/secret.ncl", allowed_root.display());
        for bad_path in [
            outside_ncl.display().to_string(),
            traversal,
            symlink_ncl.display().to_string(),
            format!("mantle:{}", outside_ncl.display()),
        ] {
            let err = rooted_exec.execute_build("h2", &bad_path, b"").await;
            assert!(
                matches!(err, Err(P2pPoolError::InvalidRequest(_))),
                "expected InvalidRequest for escaping .ncl path '{bad_path}', got {err:?}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn daemon_refuses_symlink_socket_path_and_enforces_0600_permissions()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::os::unix::fs::symlink;

        let tmp = tempfile::tempdir()?;
        let victim = tmp.path().join("victim-file");
        std::fs::write(&victim, b"do-not-delete")?;
        let symlink_sock = tmp.path().join("evil.sock");
        symlink(&victim, &symlink_sock)?;

        let mut bad_cfg = P2pPoolDaemonConfig {
            socket_path: symlink_sock.clone(),
            builder_id: Some("test-builder".to_owned()),
            owner_id: Some("alice".to_owned()),
            bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
            listen_port: 0,
            ..P2pPoolDaemonConfig::default()
        };
        let err = start_p2p_pool_daemon_with_executor(
            bad_cfg.clone(),
            Arc::new(DeterministicMemoryBuildExecutor::honest()),
        )
        .await;
        assert!(err.is_err(), "daemon must refuse symlink socket path");
        assert!(victim.exists(), "daemon must never unlink symlink target");
        assert!(
            fs::symlink_metadata(&symlink_sock).is_ok(),
            "daemon must not unlink symlink itself"
        );

        // Valid fresh socket path must be created with strict 0o600 permissions.
        let good_sock = tmp.path().join("good.sock");
        bad_cfg.socket_path = good_sock.clone();
        let handle = start_p2p_pool_daemon_with_executor(
            bad_cfg,
            Arc::new(DeterministicMemoryBuildExecutor::honest()),
        )
        .await?;
        let mode = fs::metadata(&good_sock)?.permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "daemon Unix socket must be 0o600 owner-only");
        handle.shutdown().await?;
        Ok(())
    }

    #[test]
    fn enroll_rate_limit_sybil_saturation_fails_closed_without_evicting_existing_peers()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut state = P2pPoolState::new(
            "coord",
            "owner",
            LendingCapSpec {
                cpus: 4,
                memory_mib: 4_096,
                max_jobs: 2,
            },
        )?;
        let now = 10_000;

        // Lock out an attacker peer first (5 failed attempts).
        let attacker = iroh::SecretKey::from_bytes(&[0x01u8; 32]).public();
        for _ in 0..MAX_ENROLL_FAILED_ATTEMPTS {
            let err = state.redeem_link_code_for_peer("bad-token", "dev-attacker", attacker, now);
            assert!(matches!(err, Err((P2pPoolErrorCode::LinkCodeRejected, _))));
        }
        assert_eq!(
            state
                .redeem_link_code_for_peer("bad-token", "dev-attacker", attacker, now)
                .err()
                .map(|(code, _)| code),
            Some(P2pPoolErrorCode::RateLimited)
        );

        // Fill remaining table slots with distinct active Sybil peers (total == MAX_ENROLL_RATE_ENTRIES).
        for idx in 1..MAX_ENROLL_RATE_ENTRIES {
            let mut key_bytes = [0u8; 32];
            key_bytes[0..8].copy_from_slice(&(idx as u64 + 10).to_le_bytes());
            let sybil = iroh::SecretKey::from_bytes(&key_bytes).public();
            let err = state.redeem_link_code_for_peer("bad-token", "dev-sybil", sybil, now);
            assert!(matches!(err, Err((P2pPoolErrorCode::LinkCodeRejected, _))));
        }
        assert_eq!(state.enroll_rate_limits.len(), MAX_ENROLL_RATE_ENTRIES);

        // One more brand-new Sybil MUST fail closed with RateLimited and MUST NOT evict `attacker`!
        let extra_sybil = iroh::SecretKey::from_bytes(&[0xeeu8; 32]).public();
        assert_eq!(
            state
                .redeem_link_code_for_peer("bad-token", "dev-extra", extra_sybil, now)
                .err()
                .map(|(code, _)| code),
            Some(P2pPoolErrorCode::RateLimited)
        );
        assert!(
            state.enroll_rate_limits.contains_key(&attacker),
            "existing rate-limited peer must never be evicted by Sybil saturation"
        );
        assert_eq!(
            state
                .redeem_link_code_for_peer("bad-token", "dev-attacker", attacker, now)
                .err()
                .map(|(code, _)| code),
            Some(P2pPoolErrorCode::RateLimited)
        );

        // After the rate window expires, stale entries are pruned and enrollment succeeds cleanly.
        let later = now + ENROLL_RATE_WINDOW_SECS;
        assert!(state.check_enroll_rate_limit(extra_sybil, later));
        assert!(state.enroll_rate_limits.is_empty());
        Ok(())
    }

    #[test]
    fn revoke_member_preserves_other_members_and_quarantine_removes_enrolled_peer_from_auth_gate()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut state = P2pPoolState::new(
            "coord",
            "owner",
            LendingCapSpec {
                cpus: 4,
                memory_mib: 4_096,
                max_jobs: 2,
            },
        )?;
        state.enroll_bootstrap_device("alice", "alice-root")?;
        state.enroll_bootstrap_device("bob", "bob-root")?;

        let alice_ep = iroh::SecretKey::from_bytes(&[0x11u8; 32]).public();
        let bob_ep = iroh::SecretKey::from_bytes(&[0x22u8; 32]).public();

        let alice_code = state.issue_link_code("alice", "alice-root", &[0xa1u8; 32], 1_000)?;
        let bob_code = state.issue_link_code("bob", "bob-root", &[0xb2u8; 32], 1_000)?;

        assert_eq!(
            state
                .redeem_link_code_for_peer(&alice_code.token, "alice-laptop", alice_ep, 1_010)
                .map_err(|(_, msg)| msg)?,
            "alice"
        );
        assert_eq!(
            state
                .redeem_link_code_for_peer(&bob_code.token, "bob-laptop", bob_ep, 1_010)
                .map_err(|(_, msg)| msg)?,
            "bob"
        );
        assert!(state.effective_authorized_endpoints().contains(&alice_ep));
        assert!(state.effective_authorized_endpoints().contains(&bob_ep));

        // (a) Revoking `bob` MUST remove `bob`'s enrolled endpoint while preserving `alice`'s!
        state.revoke_member("bob");
        assert_eq!(state.enrolled_endpoint_for_device("bob-laptop"), None);
        assert!(!state.effective_authorized_endpoints().contains(&bob_ep));
        assert!(!state.is_peer_authorized(bob_ep));
        assert_eq!(
            state.enrolled_endpoint_for_device("alice-laptop"),
            Some(alice_ep)
        );
        assert!(state.effective_authorized_endpoints().contains(&alice_ep));
        assert!(state.is_peer_authorized(alice_ep));

        // (b) Registering `alice` as a builder peer and then quarantining that builder MUST
        //     strip `alice_ep` from BOTH `effective_authorized_endpoints` and `auth_gate` even
        //     though `alice_ep` is still in `authorized_endpoints` from enrollment!
        state.register_peer(RegisteredPeerRecord {
            builder_id: "alice-builder".to_owned(),
            owner_id: "alice".to_owned(),
            endpoint_id: alice_ep,
        });
        assert!(state.effective_authorized_endpoints().contains(&alice_ep));
        assert!(state.auth_gate().admits_connection(alice_ep));

        let mut q = state.quarantine().clone();
        let _ = q.verify_pair("alice-builder", [0x11; 32], "other-builder", [0x22; 32]);
        state.sync_quarantine(q);

        assert!(
            !state.effective_authorized_endpoints().contains(&alice_ep),
            "quarantined enrolled peer must be removed from effective_authorized_endpoints"
        );
        assert!(
            !state.auth_gate().admits_connection(alice_ep),
            "quarantined enrolled peer must be removed from AccessLimit auth_gate"
        );
        assert!(!state.is_peer_authorized(alice_ep));
        Ok(())
    }

    #[test]
    fn bao_build_manifest_and_receipt_detect_tampering_and_invalid_targets()
    -> Result<(), Box<dyn std::error::Error>> {
        let input_a =
            compute_bao_cas_entry("crates/demo/src/lib.rs", b"pub fn x() -> u32 { 7 }\n")?;
        let input_b = compute_bao_cas_entry("Cargo.toml", b"[package]\nname = \"demo\"\n")?;
        let unit_id = blake3_hash_hex(b"liquid-unit-cargo-demo");

        // Order independence: reversed input order produces the exact same manifest_digest.
        let m1 = BaoBuildDispatchManifest::new(
            unit_id.clone(),
            BaoBuildUnitKind::Cargo,
            "x86_64-linux",
            "cargo:demo",
            vec![input_a.clone(), input_b.clone()],
        )?;
        let m2 = BaoBuildDispatchManifest::new(
            unit_id.clone(),
            BaoBuildUnitKind::Cargo,
            "x86_64-linux",
            "cargo:demo",
            vec![input_b, input_a.clone()],
        )?;
        assert_eq!(m1.manifest_digest, m2.manifest_digest);
        m1.validate()?;

        // Tampering with recipe_ref invalidates manifest_digest fail-closed.
        let mut tampered_manifest = m1.clone();
        tampered_manifest.recipe_ref = "cargo:evil".to_owned();
        assert!(matches!(
            tampered_manifest.validate(),
            Err(P2pPoolError::DigestMismatch { .. })
        ));

        // Invalid target triple fails closed.
        assert!(matches!(
            BaoBuildDispatchManifest::new(
                unit_id.clone(),
                BaoBuildUnitKind::Mantle,
                "riscv64-unknown",
                "mantle:demo.ncl",
                vec![input_a.clone()],
            ),
            Err(P2pPoolError::InvalidRequest(_))
        ));

        // Path traversal fails closed.
        assert!(matches!(
            compute_bao_cas_entry("../etc/passwd", b"nope"),
            Err(P2pPoolError::InvalidRequest(_))
        ));

        // Valid receipt passes verification; tampered output digest or mismatched input digest fails.
        let out_entry =
            compute_bao_cas_entry("out/cargo/x86_64-linux/demo.rlib", b"compiled-bytes")?;
        let receipt = BaoBuildOutputManifest::new(
            "aspen2",
            "britton",
            unit_id,
            "x86_64-linux",
            m1.manifest_digest.clone(),
            vec![out_entry],
        )?;
        receipt.validate_for_request(&m1)?;

        let mut tampered_receipt = receipt.clone();
        tampered_receipt.builder_id = "rogue-host".to_owned();
        assert!(matches!(
            tampered_receipt.validate_for_request(&m1),
            Err(P2pPoolError::DigestMismatch { .. })
        ));

        // Corrupting an inline blob is rejected by verify_inline_bao_blobs.
        let bad_inline = BTreeMap::from([(input_a.blake3_digest.clone(), b"corrupted".to_vec())]);
        assert!(matches!(
            verify_inline_bao_blobs(&m1.input_entries, &bad_inline, "client"),
            Err(P2pPoolError::DigestMismatch { .. })
        ));
        Ok(())
    }

    #[test]
    fn bao_manifest_rejects_contradictory_duplicate_digests_and_actor_id_collisions()
    -> Result<(), Box<dyn std::error::Error>> {
        let payload = b"shared-content-bytes";
        let entry_1 = compute_bao_cas_entry("crates/a/src.rs", payload)?;
        let mut entry_2_conflict_len = entry_1.clone();
        entry_2_conflict_len.logical_path = "crates/b/src.rs".to_owned();
        entry_2_conflict_len.byte_len = entry_1.byte_len.saturating_add(1);

        let unit_id = blake3_hash_hex(b"dup-digest-unit");

        // B3: Same blake3_digest with conflicting byte_len MUST fail closed.
        assert!(matches!(
            BaoBuildDispatchManifest::new(
                unit_id.clone(),
                BaoBuildUnitKind::Cargo,
                "x86_64-linux",
                "cargo:dup",
                vec![entry_1.clone(), entry_2_conflict_len],
            ),
            Err(P2pPoolError::InvalidRequest(_))
        ));

        // B3: Same blake3_digest with conflicting bao_outboard_blake3 MUST fail closed.
        let mut entry_2_conflict_outboard = entry_1.clone();
        entry_2_conflict_outboard.logical_path = "crates/c/src.rs".to_owned();
        entry_2_conflict_outboard.bao_outboard_blake3 = blake3_hash_hex(b"bogus-outboard");
        assert!(matches!(
            BaoBuildDispatchManifest::new(
                unit_id.clone(),
                BaoBuildUnitKind::Cargo,
                "x86_64-linux",
                "cargo:dup",
                vec![entry_1.clone(), entry_2_conflict_outboard],
            ),
            Err(P2pPoolError::InvalidRequest(_))
        ));

        // B3: Identical content at two paths with consistent metadata is valid and verified.
        let mut entry_2_consistent = entry_1.clone();
        entry_2_consistent.logical_path = "crates/d/src.rs".to_owned();
        let valid_dup = BaoBuildDispatchManifest::new(
            unit_id.clone(),
            BaoBuildUnitKind::Cargo,
            "x86_64-linux",
            "cargo:dup",
            vec![entry_1.clone(), entry_2_consistent],
        )?;
        let inline = BTreeMap::from([(entry_1.blake3_digest.clone(), payload.to_vec())]);
        verify_inline_bao_blobs(&valid_dup.input_entries, &inline, "client")?;

        // B4: Control characters (including NUL) and oversized builder_id/owner_id fail closed,
        // and length-prefixed compute_digest never collides on shifted NUL boundaries.
        let out_entry = compute_bao_cas_entry("out/artifact.bin", b"ok")?;
        assert!(matches!(
            BaoBuildOutputManifest::new(
                "aspen\0evil",
                "britton",
                unit_id.clone(),
                "x86_64-linux",
                valid_dup.manifest_digest.clone(),
                vec![out_entry.clone()],
            ),
            Err(P2pPoolError::InvalidResponse(_))
        ));
        assert!(matches!(
            BaoBuildOutputManifest::new(
                "a".repeat(MAX_BAO_ACTOR_ID_BYTES + 1),
                "britton",
                unit_id.clone(),
                "x86_64-linux",
                valid_dup.manifest_digest.clone(),
                vec![out_entry.clone()],
            ),
            Err(P2pPoolError::InvalidResponse(_))
        ));

        let raw_a = BaoBuildOutputManifest {
            schema: BAO_BUILD_RECEIPT_SCHEMA.to_owned(),
            builder_id: "a\0b".to_owned(),
            owner_id: "c".to_owned(),
            unit_id: unit_id.clone(),
            target_triple: "x86_64-linux".to_owned(),
            input_manifest_digest: valid_dup.manifest_digest.clone(),
            output_entries: vec![out_entry.clone()],
            output_manifest_digest: String::new(),
        };
        let raw_b = BaoBuildOutputManifest {
            builder_id: "a".to_owned(),
            owner_id: "b\0c".to_owned(),
            ..raw_a.clone()
        };
        assert_ne!(raw_a.compute_digest(), raw_b.compute_digest());

        // B1 defense-in-depth on Bao logical paths too (colon/drive prefix rejected).
        assert!(matches!(
            compute_bao_cas_entry("C:/Windows/System32/evil", b"nope"),
            Err(P2pPoolError::InvalidRequest(_))
        ));
        Ok(())
    }
}
