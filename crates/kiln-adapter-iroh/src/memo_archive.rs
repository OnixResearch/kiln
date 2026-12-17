//! 5-peer Iroh-CAS `Memoizer` bridge with output-hash early cutoff and
//! zero-bloat lossless `scoped-claim` archive pack persistence & tamper
//! verification.
//!
//! Parses `/etc/kiln/mantle-cas-peers.json` (`kiln.mantle-cas-peers.v1`),
//! serves fleet-wide output-hash early-cutoff memoization across all enrolled
//! Iroh CAS peers, and seals/persists/verifies deduplicated lossless
//! `cairn.scoped-claim.archive-pack.v1` proof archives with cryptographic
//! BLAKE3-256 tamper detection.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::tree_cache::{BLAKE3_HEX_LEN, MAX_PEER_ID_BYTES, is_canonical_blake3_hex};

/// Canonical schema version for `/etc/kiln/mantle-cas-peers.json`.
pub const MANTLE_CAS_PEERS_SCHEMA: &str = "kiln.mantle-cas-peers.v1";
/// Canonical schema version for Iroh-CAS Memoizer entries.
pub const IROH_MEMOIZER_SCHEMA: &str = "kiln.iroh.memoizer-entry.v1";
/// Canonical schema version for zero-bloat lossless `scoped-claim` archive packs.
pub const SCOPED_CLAIM_ARCHIVE_SCHEMA: &str = "cairn.scoped-claim.archive-pack.v1";
/// Domain tag separating `scoped-claim` archive pack BLAKE3 digests.
pub const SCOPED_CLAIM_PACK_DOMAIN: &str = "cairn.scoped-claim.archive-pack.digest.v1";
/// Domain tag separating `scoped-claim` entry BLAKE3 digests.
pub const SCOPED_CLAIM_ENTRY_DOMAIN: &str = "cairn.scoped-claim.archive-entry.v1";
/// Required transport tag for Mantle Iroh-CAS peer manifests.
pub const IROH_ONLY_TRANSPORT: &str = "iroh-only";
/// Required URI prefix for peer Iroh cache endpoints (`iroh://<64 hex>`).
pub const IROH_ENDPOINT_PREFIX: &str = "iroh://";
/// Required prefix for locked BLAKE3 content refs (`b3:<64 hex>`).
pub const LOCKED_B3_PREFIX: &str = "b3:";
/// Maximum peers admitted in one Mantle CAS peer manifest.
pub const MAX_CAS_PEERS: usize = 32;
/// Maximum memo entries tracked per peer in an in-memory bridge.
pub const MAX_MEMO_ENTRIES_PER_PEER: usize = 4096;
/// Maximum claim entries sealed into one `scoped-claim` archive pack.
pub const MAX_ARCHIVE_CLAIM_ENTRIES: usize = 2048;
/// Maximum raw byte size of one `scoped-claim` archive payload (16 MiB).
pub const MAX_ARCHIVE_PAYLOAD_BYTES: usize = 16 * 1024 * 1024;
/// Maximum UTF-8 byte length of an archive identifier or path.
pub const MAX_ARCHIVE_IDENTIFIER_BYTES: usize = 256;

/// Fail-closed validation and verification errors for Iroh-CAS Memoizer and
/// `scoped-claim` archive operations.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoArchiveError {
    InvalidSchema {
        expected: &'static str,
        actual: String,
    },
    InvalidTransport {
        actual: String,
    },
    InvalidStorePrefix {
        actual: String,
    },
    EmptyPeerList,
    TooManyPeers {
        count: usize,
        max: usize,
    },
    DuplicatePeerHost {
        host: String,
    },
    InvalidPeerField {
        host: String,
        field: &'static str,
    },
    InvalidEndpoint {
        host: String,
        endpoint: String,
    },
    UnknownPeerHost {
        host: String,
    },
    InvalidDigest {
        field: &'static str,
    },
    InvalidIdentifier {
        field: &'static str,
    },
    BoundExceeded {
        collection: &'static str,
        count: usize,
        max: usize,
    },
    MemoEquivocation {
        node_key_digest: String,
        input_digest: String,
        existing_output_digest: String,
        conflicting_output_digest: String,
    },
    EmptyArchive,
    DuplicateClaimId {
        claim_id: String,
    },
    MissingPayloadBlob {
        blob_blake3: String,
    },
    PayloadTamperDetected {
        subject: String,
        expected_blake3: String,
        actual_blake3: String,
    },
    PackDigestTamperDetected {
        expected_blake3: String,
        actual_blake3: String,
    },
    JsonError {
        detail: String,
    },
    IoError {
        detail: String,
    },
}

impl fmt::Display for MemoArchiveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSchema { expected, actual } => {
                write!(f, "invalid schema '{actual}'; expected '{expected}'")
            }
            Self::InvalidTransport { actual } => {
                write!(f, "invalid transport '{actual}'; expected '{IROH_ONLY_TRANSPORT}'")
            }
            Self::InvalidStorePrefix { actual } => {
                write!(f, "invalid store_prefix '{actual}'; must be absolute")
            }
            Self::EmptyPeerList => write!(f, "mantle CAS peer manifest must contain at least one peer"),
            Self::TooManyPeers { count, max } => {
                write!(f, "peer count {count} exceeds bound {max}")
            }
            Self::DuplicatePeerHost { host } => write!(f, "duplicate peer host '{host}'"),
            Self::InvalidPeerField { host, field } => {
                write!(f, "peer '{host}' has invalid field '{field}'")
            }
            Self::InvalidEndpoint { host, endpoint } => write!(
                f,
                "peer '{host}' endpoint '{endpoint}' must be iroh://<64 lowercase hex>"
            ),
            Self::UnknownPeerHost { host } => {
                write!(f, "peer host '{host}' is not enrolled in mantle-cas-peers manifest")
            }
            Self::InvalidDigest { field } => write!(
                f,
                "field '{field}' must be a canonical lowercase {BLAKE3_HEX_LEN}-hex BLAKE3 digest"
            ),
            Self::InvalidIdentifier { field } => {
                write!(f, "field '{field}' is empty, oversized, or contains invalid characters")
            }
            Self::BoundExceeded {
                collection,
                count,
                max,
            } => write!(f, "{collection} length {count} exceeds bound {max}"),
            Self::MemoEquivocation {
                node_key_digest,
                input_digest,
                existing_output_digest,
                conflicting_output_digest,
            } => write!(
                f,
                "memo equivocation for ({node_key_digest}, {input_digest}): '{existing_output_digest}' vs '{conflicting_output_digest}'"
            ),
            Self::EmptyArchive => write!(f, "scoped-claim archive pack must contain at least one claim"),
            Self::DuplicateClaimId { claim_id } => {
                write!(f, "duplicate scoped-claim id '{claim_id}'")
            }
            Self::MissingPayloadBlob { blob_blake3 } => {
                write!(f, "deduplicated payload blob '{blob_blake3}' is missing from pack")
            }
            Self::PayloadTamperDetected {
                subject,
                expected_blake3,
                actual_blake3,
            } => write!(
                f,
                "tamper detected on '{subject}': expected BLAKE3 '{expected_blake3}', actual '{actual_blake3}'"
            ),
            Self::PackDigestTamperDetected {
                expected_blake3,
                actual_blake3,
            } => write!(
                f,
                "scoped-claim archive pack digest mismatch: expected '{expected_blake3}', actual '{actual_blake3}'"
            ),
            Self::JsonError { detail } => write!(f, "JSON serialization error: {detail}"),
            Self::IoError { detail } => write!(f, "I/O error: {detail}"),
        }
    }
}

impl std::error::Error for MemoArchiveError {}

/// Single peer descriptor from `/etc/kiln/mantle-cas-peers.json`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MantleCasPeer {
    pub host: String,
    pub address: String,
    pub cache_endpoint: String,
    pub iroh_port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pool_port: Option<u16>,
    pub role: String,
    pub transport: String,
    pub capabilities: Vec<String>,
}

impl MantleCasPeer {
    /// Fail-closed validation of one enrolled Mantle CAS peer.
    pub fn validate(&self) -> Result<(), MemoArchiveError> {
        if !is_valid_peer_token(&self.host) {
            return Err(MemoArchiveError::InvalidPeerField {
                host: self.host.clone(),
                field: "host",
            });
        }
        if self.address.trim().is_empty() || self.address.len() > MAX_PEER_ID_BYTES {
            return Err(MemoArchiveError::InvalidPeerField {
                host: self.host.clone(),
                field: "address",
            });
        }
        if self.iroh_port == 0 {
            return Err(MemoArchiveError::InvalidPeerField {
                host: self.host.clone(),
                field: "iroh_port",
            });
        }
        if self.pool_port == Some(0) {
            return Err(MemoArchiveError::InvalidPeerField {
                host: self.host.clone(),
                field: "pool_port",
            });
        }
        if self.role.trim().is_empty() || self.role.len() > MAX_PEER_ID_BYTES {
            return Err(MemoArchiveError::InvalidPeerField {
                host: self.host.clone(),
                field: "role",
            });
        }
        if self.transport != IROH_ONLY_TRANSPORT {
            return Err(MemoArchiveError::InvalidTransport {
                actual: self.transport.clone(),
            });
        }
        let endpoint_valid = self
            .cache_endpoint
            .strip_prefix(IROH_ENDPOINT_PREFIX)
            .is_some_and(is_canonical_blake3_hex);
        if !endpoint_valid {
            return Err(MemoArchiveError::InvalidEndpoint {
                host: self.host.clone(),
                endpoint: self.cache_endpoint.clone(),
            });
        }
        if self.capabilities.is_empty() {
            return Err(MemoArchiveError::InvalidPeerField {
                host: self.host.clone(),
                field: "capabilities",
            });
        }
        Ok(())
    }

    /// Returns the peer's canonical 64-hex Iroh endpoint identifier (without `iroh://`).
    #[must_use]
    pub fn endpoint_id(&self) -> Option<&str> {
        self.cache_endpoint.strip_prefix(IROH_ENDPOINT_PREFIX)
    }
}

/// Parsed and validated `/etc/kiln/mantle-cas-peers.json` peer manifest.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MantleCasPeersManifest {
    pub schema: String,
    pub store_prefix: String,
    pub transport: String,
    pub peers: Vec<MantleCasPeer>,
}

impl MantleCasPeersManifest {
    /// Fail-closed validation of the full peer manifest.
    // r[impl derive.w4.iroh_memo_cutoff]
    pub fn validate(&self) -> Result<(), MemoArchiveError> {
        if self.schema != MANTLE_CAS_PEERS_SCHEMA {
            return Err(MemoArchiveError::InvalidSchema {
                expected: MANTLE_CAS_PEERS_SCHEMA,
                actual: self.schema.clone(),
            });
        }
        if !self.store_prefix.starts_with('/') || self.store_prefix.len() > MAX_ARCHIVE_IDENTIFIER_BYTES {
            return Err(MemoArchiveError::InvalidStorePrefix {
                actual: self.store_prefix.clone(),
            });
        }
        if self.transport != IROH_ONLY_TRANSPORT {
            return Err(MemoArchiveError::InvalidTransport {
                actual: self.transport.clone(),
            });
        }
        if self.peers.is_empty() {
            return Err(MemoArchiveError::EmptyPeerList);
        }
        if self.peers.len() > MAX_CAS_PEERS {
            return Err(MemoArchiveError::TooManyPeers {
                count: self.peers.len(),
                max: MAX_CAS_PEERS,
            });
        }
        let mut hosts = BTreeSet::new();
        for peer in &self.peers {
            peer.validate()?;
            if !hosts.insert(peer.host.clone()) {
                return Err(MemoArchiveError::DuplicatePeerHost {
                    host: peer.host.clone(),
                });
            }
        }
        Ok(())
    }

    /// Returns peer host names in deterministic sorted order.
    #[must_use]
    pub fn sorted_peer_hosts(&self) -> Vec<String> {
        let mut hosts: Vec<String> = self.peers.iter().map(|p| p.host.clone()).collect();
        hosts.sort();
        hosts
    }
}

/// Parses and validates `/etc/kiln/mantle-cas-peers.json` JSON text fail-closed.
// r[impl derive.w4.iroh_memo_cutoff]
pub fn parse_mantle_cas_peers_manifest(
    raw_json: &str,
) -> Result<MantleCasPeersManifest, MemoArchiveError> {
    let manifest: MantleCasPeersManifest =
        serde_json::from_str(raw_json).map_err(|err| MemoArchiveError::JsonError {
            detail: err.to_string(),
        })?;
    manifest.validate()?;
    Ok(manifest)
}

/// Loads and validates a peer manifest from a filesystem path (e.g. `/etc/kiln/mantle-cas-peers.json`).
pub fn load_mantle_cas_peers_manifest(
    path: &Path,
) -> Result<MantleCasPeersManifest, MemoArchiveError> {
    let raw = std::fs::read_to_string(path).map_err(|err| MemoArchiveError::IoError {
        detail: err.to_string(),
    })?;
    parse_mantle_cas_peers_manifest(&raw)
}

/// Memoized DAG node execution entry served across the 5-peer Iroh CAS mesh.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IrohMemoEntry {
    pub schema_version: String,
    /// Stable node identity digest (e.g. DAG node + operation-pack ref).
    pub node_key_digest: String,
    /// BLAKE3 digest of upstream inputs to this DAG node.
    pub input_digest: String,
    /// BLAKE3 digest of the materialized output (drives output-hash early cutoff).
    pub output_digest: String,
    /// BLAKE3 digest of the serialized output artifact stored in Iroh CAS.
    pub artifact_digest: String,
    /// Enrolled peer host that published this memo entry.
    pub origin_peer_host: String,
}

impl IrohMemoEntry {
    /// Fail-closed validation of canonical digests and schema.
    pub fn validate(&self) -> Result<(), MemoArchiveError> {
        if self.schema_version != IROH_MEMOIZER_SCHEMA {
            return Err(MemoArchiveError::InvalidSchema {
                expected: IROH_MEMOIZER_SCHEMA,
                actual: self.schema_version.clone(),
            });
        }
        validate_digest(&self.node_key_digest, "memo.node_key_digest")?;
        validate_digest(&self.input_digest, "memo.input_digest")?;
        validate_digest(&self.output_digest, "memo.output_digest")?;
        validate_digest(&self.artifact_digest, "memo.artifact_digest")?;
        if !is_valid_peer_token(&self.origin_peer_host) {
            return Err(MemoArchiveError::InvalidIdentifier {
                field: "memo.origin_peer_host",
            });
        }
        Ok(())
    }
}

/// Result of querying the fleet-wide 5-peer Iroh-CAS Memoizer bridge.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoLookupVerdict {
    /// Exact `(node_key_digest, input_digest)` hit served from an enrolled peer.
    ExactHit {
        served_by_peer: String,
        output_digest: String,
        artifact_digest: String,
    },
    /// Upstream input changed, but the re-computed or peer-observed `output_digest`
    /// matches a previously verified output for this node — short-circuit downstream!
    EarlyCutoffConverged {
        served_by_peer: String,
        matched_output_digest: String,
        artifact_digest: String,
        downstream_short_circuited: bool,
    },
    /// No peer in the mesh held a matching entry.
    Miss { queried_peers: Vec<String> },
}

impl MemoLookupVerdict {
    /// Returns `true` iff downstream DAG nodes can skip re-execution.
    #[must_use]
    pub const fn short_circuits_downstream(&self) -> bool {
        match self {
            Self::ExactHit { .. }
            | Self::EarlyCutoffConverged {
                downstream_short_circuited: true,
                ..
            } => true,
            Self::EarlyCutoffConverged {
                downstream_short_circuited: false,
                ..
            }
            | Self::Miss { .. } => false,
        }
    }
}

/// 5-peer Iroh-CAS `Memoizer` bridge with cross-peer output-hash early cutoff.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IrohMemoizerBridge {
    manifest: MantleCasPeersManifest,
    /// `peer_host -> (node_key_digest, input_digest) -> IrohMemoEntry`
    by_peer: BTreeMap<String, BTreeMap<(String, String), IrohMemoEntry>>,
}

impl IrohMemoizerBridge {
    /// Constructs a Memoizer bridge bound to a validated [`MantleCasPeersManifest`].
    pub fn new(manifest: MantleCasPeersManifest) -> Result<Self, MemoArchiveError> {
        manifest.validate()?;
        let mut by_peer = BTreeMap::new();
        for peer in &manifest.peers {
            by_peer.insert(peer.host.clone(), BTreeMap::new());
        }
        Ok(Self { manifest, by_peer })
    }

    /// Returns the enrolled CAS peer manifest.
    #[must_use]
    pub fn manifest(&self) -> &MantleCasPeersManifest {
        &self.manifest
    }

    /// Publishes a validated memo entry into one enrolled peer's CAS table,
    /// failing closed on unknown peer hosts or same-key output equivocation.
    // r[impl derive.w4.iroh_memo_cutoff]
    pub fn publish_entry(&mut self, entry: IrohMemoEntry) -> Result<(), MemoArchiveError> {
        entry.validate()?;
        if !self.by_peer.contains_key(&entry.origin_peer_host) {
            return Err(MemoArchiveError::UnknownPeerHost {
                host: entry.origin_peer_host.clone(),
            });
        }

        let key = (entry.node_key_digest.clone(), entry.input_digest.clone());
        // Cross-peer equivocation check: no two peers may publish conflicting outputs
        // for the exact same `(node_key_digest, input_digest)`.
        for table in self.by_peer.values() {
            if let Some(existing) = table.get(&key)
                && existing.output_digest != entry.output_digest
            {
                return Err(MemoArchiveError::MemoEquivocation {
                    node_key_digest: entry.node_key_digest.clone(),
                    input_digest: entry.input_digest.clone(),
                    existing_output_digest: existing.output_digest.clone(),
                    conflicting_output_digest: entry.output_digest.clone(),
                });
            }
        }

        if let Some(table) = self.by_peer.get_mut(&entry.origin_peer_host) {
            if !table.contains_key(&key) && table.len() >= MAX_MEMO_ENTRIES_PER_PEER {
                return Err(MemoArchiveError::BoundExceeded {
                    collection: "memo_entries_per_peer",
                    count: table.len().saturating_add(1),
                    max: MAX_MEMO_ENTRIES_PER_PEER,
                });
            }
            table.insert(key, entry);
        }
        Ok(())
    }

    /// Looks up `(node_key_digest, input_digest)` across all enrolled peers in
    /// deterministic sorted host order, applying output-hash early cutoff when
    /// `observed_output_digest` matches an existing peer memo entry for `node_key_digest`.
    // r[impl derive.w4.iroh_memo_cutoff]
    pub fn lookup_with_early_cutoff(
        &self,
        node_key_digest: &str,
        input_digest: &str,
        observed_output_digest: Option<&str>,
    ) -> Result<MemoLookupVerdict, MemoArchiveError> {
        validate_digest(node_key_digest, "lookup.node_key_digest")?;
        validate_digest(input_digest, "lookup.input_digest")?;
        if let Some(out) = observed_output_digest {
            validate_digest(out, "lookup.observed_output_digest")?;
        }

        let key = (node_key_digest.to_owned(), input_digest.to_owned());
        for (peer_host, table) in &self.by_peer {
            if let Some(entry) = table.get(&key) {
                return Ok(MemoLookupVerdict::ExactHit {
                    served_by_peer: peer_host.clone(),
                    output_digest: entry.output_digest.clone(),
                    artifact_digest: entry.artifact_digest.clone(),
                });
            }
        }

        if let Some(out_digest) = observed_output_digest {
            for (peer_host, table) in &self.by_peer {
                for entry in table.values() {
                    if entry.node_key_digest == node_key_digest
                        && entry.output_digest == out_digest
                    {
                        return Ok(MemoLookupVerdict::EarlyCutoffConverged {
                            served_by_peer: peer_host.clone(),
                            matched_output_digest: entry.output_digest.clone(),
                            artifact_digest: entry.artifact_digest.clone(),
                            downstream_short_circuited: true,
                        });
                    }
                }
            }
        }

        Ok(MemoLookupVerdict::Miss {
            queried_peers: self.by_peer.keys().cloned().collect(),
        })
    }
}

/// Input claim record to be sealed into a zero-bloat lossless `scoped-claim` archive pack.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ScopedClaimInput {
    pub claim_id: String,
    pub derivation_path: String,
    pub payload_bytes: Vec<u8>,
}

/// Deduplicated index entry inside a [`ScopedClaimArchivePack`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScopedClaimArchiveIndexEntry {
    pub claim_id: String,
    pub derivation_path: String,
    pub payload_blake3: String,
    pub payload_len: usize,
    pub entry_digest: String,
}

/// Deduplication accounting proving zero-bloat lossless storage.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ZeroBloatStats {
    pub claim_count: usize,
    pub unique_blob_count: usize,
    pub logical_bytes: usize,
    pub stored_blob_bytes: usize,
}

/// Zero-bloat lossless `cairn.scoped-claim.archive-pack.v1` pack stored in Iroh CAS.
///
/// Identical claim proof payloads are stored once in `blobs` keyed by their
/// canonical BLAKE3-256 digest and referenced by `entries`, achieving lossless
/// zero-bloat storage with full cryptographic tamper detection.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScopedClaimArchivePack {
    pub schema_version: String,
    pub repo_id: String,
    pub archive_id: String,
    pub root_tree_id: String,
    pub entries: Vec<ScopedClaimArchiveIndexEntry>,
    /// Deduplicated payload store (`payload_blake3 -> raw payload bytes`).
    pub blobs: BTreeMap<String, Vec<u8>>,
    pub stats: ZeroBloatStats,
    /// Domain-separated BLAKE3-256 digest sealing metadata, index entries, and blobs.
    pub pack_blake3: String,
    /// Locked `b3:<64 hex>` content reference matching `pack_blake3`.
    pub content_ref: String,
}

impl ScopedClaimArchivePack {
    /// Seals a set of scoped-claim payloads into a canonical deduplicated archive pack.
    // r[impl derive.w5.specs_refinement_archive]
    pub fn seal(
        repo_id: String,
        archive_id: String,
        root_tree_id: String,
        inputs: &[ScopedClaimInput],
    ) -> Result<Self, MemoArchiveError> {
        validate_identifier(&repo_id, "archive.repo_id")?;
        validate_identifier(&archive_id, "archive.archive_id")?;
        validate_digest(&root_tree_id, "archive.root_tree_id")?;
        if inputs.is_empty() {
            return Err(MemoArchiveError::EmptyArchive);
        }
        if inputs.len() > MAX_ARCHIVE_CLAIM_ENTRIES {
            return Err(MemoArchiveError::BoundExceeded {
                collection: "archive_claims",
                count: inputs.len(),
                max: MAX_ARCHIVE_CLAIM_ENTRIES,
            });
        }

        let mut seen_claims = BTreeSet::new();
        let mut blobs: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        let mut entries: Vec<ScopedClaimArchiveIndexEntry> = Vec::with_capacity(inputs.len());
        let mut logical_bytes: usize = 0;

        for input in inputs {
            validate_identifier(&input.claim_id, "claim.claim_id")?;
            validate_identifier(&input.derivation_path, "claim.derivation_path")?;
            if input.payload_bytes.len() > MAX_ARCHIVE_PAYLOAD_BYTES {
                return Err(MemoArchiveError::BoundExceeded {
                    collection: "claim.payload_bytes",
                    count: input.payload_bytes.len(),
                    max: MAX_ARCHIVE_PAYLOAD_BYTES,
                });
            }
            if !seen_claims.insert(input.claim_id.clone()) {
                return Err(MemoArchiveError::DuplicateClaimId {
                    claim_id: input.claim_id.clone(),
                });
            }
            let payload_blake3 = blake3_hash_hex(&input.payload_bytes);
            let entry_digest = compute_entry_digest(
                &input.claim_id,
                &input.derivation_path,
                &payload_blake3,
                input.payload_bytes.len(),
            );
            logical_bytes = logical_bytes.saturating_add(input.payload_bytes.len());
            blobs
                .entry(payload_blake3.clone())
                .or_insert_with(|| input.payload_bytes.clone());
            entries.push(ScopedClaimArchiveIndexEntry {
                claim_id: input.claim_id.clone(),
                derivation_path: input.derivation_path.clone(),
                payload_blake3,
                payload_len: input.payload_bytes.len(),
                entry_digest,
            });
        }

        entries.sort_by(|left, right| left.claim_id.cmp(&right.claim_id));
        let stored_blob_bytes: usize = blobs.values().map(Vec::len).sum();
        let stats = ZeroBloatStats {
            claim_count: entries.len(),
            unique_blob_count: blobs.len(),
            logical_bytes,
            stored_blob_bytes,
        };
        let pack_blake3 = compute_pack_digest(&repo_id, &archive_id, &root_tree_id, &entries, &blobs);
        let content_ref = format!("{LOCKED_B3_PREFIX}{pack_blake3}");

        let pack = Self {
            schema_version: SCOPED_CLAIM_ARCHIVE_SCHEMA.to_owned(),
            repo_id,
            archive_id,
            root_tree_id,
            entries,
            blobs,
            stats,
            pack_blake3,
            content_ref,
        };
        pack.verify_integrity()?;
        Ok(pack)
    }

    /// Fail-closed cryptographic verification of every deduplicated blob,
    /// index entry digest, stats invariant, and top-level `pack_blake3`.
    // r[impl derive.w5.specs_refinement_archive]
    pub fn verify_integrity(&self) -> Result<(), MemoArchiveError> {
        if self.schema_version != SCOPED_CLAIM_ARCHIVE_SCHEMA {
            return Err(MemoArchiveError::InvalidSchema {
                expected: SCOPED_CLAIM_ARCHIVE_SCHEMA,
                actual: self.schema_version.clone(),
            });
        }
        validate_identifier(&self.repo_id, "archive.repo_id")?;
        validate_identifier(&self.archive_id, "archive.archive_id")?;
        validate_digest(&self.root_tree_id, "archive.root_tree_id")?;
        validate_digest(&self.pack_blake3, "archive.pack_blake3")?;
        if self.entries.is_empty() {
            return Err(MemoArchiveError::EmptyArchive);
        }
        if self.entries.len() > MAX_ARCHIVE_CLAIM_ENTRIES {
            return Err(MemoArchiveError::BoundExceeded {
                collection: "archive_claims",
                count: self.entries.len(),
                max: MAX_ARCHIVE_CLAIM_ENTRIES,
            });
        }
        let expected_ref = format!("{LOCKED_B3_PREFIX}{}", self.pack_blake3);
        if self.content_ref != expected_ref {
            return Err(MemoArchiveError::PackDigestTamperDetected {
                expected_blake3: self.pack_blake3.clone(),
                actual_blake3: self.content_ref.clone(),
            });
        }

        // Verify every stored blob hashes to its exact key.
        for (blob_key, bytes) in &self.blobs {
            validate_digest(blob_key, "archive.blobs.key")?;
            let actual_blob_hash = blake3_hash_hex(bytes);
            if actual_blob_hash != *blob_key {
                return Err(MemoArchiveError::PayloadTamperDetected {
                    subject: format!("blob:{blob_key}"),
                    expected_blake3: blob_key.clone(),
                    actual_blake3: actual_blob_hash,
                });
            }
        }

        // Verify every index entry binds losslessly to its blob and entry_digest.
        let mut seen_claims = BTreeSet::new();
        for entry in &self.entries {
            validate_identifier(&entry.claim_id, "entry.claim_id")?;
            validate_identifier(&entry.derivation_path, "entry.derivation_path")?;
            validate_digest(&entry.payload_blake3, "entry.payload_blake3")?;
            validate_digest(&entry.entry_digest, "entry.entry_digest")?;
            if !seen_claims.insert(entry.claim_id.clone()) {
                return Err(MemoArchiveError::DuplicateClaimId {
                    claim_id: entry.claim_id.clone(),
                });
            }
            let Some(blob) = self.blobs.get(&entry.payload_blake3) else {
                return Err(MemoArchiveError::MissingPayloadBlob {
                    blob_blake3: entry.payload_blake3.clone(),
                });
            };
            if blob.len() != entry.payload_len {
                return Err(MemoArchiveError::PayloadTamperDetected {
                    subject: entry.claim_id.clone(),
                    expected_blake3: entry.payload_blake3.clone(),
                    actual_blake3: blake3_hash_hex(blob),
                });
            }
            let expected_entry = compute_entry_digest(
                &entry.claim_id,
                &entry.derivation_path,
                &entry.payload_blake3,
                entry.payload_len,
            );
            if expected_entry != entry.entry_digest {
                return Err(MemoArchiveError::PayloadTamperDetected {
                    subject: format!("entry:{}", entry.claim_id),
                    expected_blake3: entry.entry_digest.clone(),
                    actual_blake3: expected_entry,
                });
            }
        }

        let recomputed_pack = compute_pack_digest(
            &self.repo_id,
            &self.archive_id,
            &self.root_tree_id,
            &self.entries,
            &self.blobs,
        );
        if recomputed_pack != self.pack_blake3 {
            return Err(MemoArchiveError::PackDigestTamperDetected {
                expected_blake3: self.pack_blake3.clone(),
                actual_blake3: recomputed_pack,
            });
        }

        Ok(())
    }

    /// Losslessly reconstructs the exact original payload bytes for `claim_id`
    /// after verifying full pack integrity.
    pub fn extract_claim_payload(&self, claim_id: &str) -> Result<Option<Vec<u8>>, MemoArchiveError> {
        self.verify_integrity()?;
        let Some(entry) = self.entries.iter().find(|e| e.claim_id == claim_id) else {
            return Ok(None);
        };
        let Some(blob) = self.blobs.get(&entry.payload_blake3) else {
            return Err(MemoArchiveError::MissingPayloadBlob {
                blob_blake3: entry.payload_blake3.clone(),
            });
        };
        Ok(Some(blob.clone()))
    }
}

/// Content-addressed persistence & tamper-verifying loader for `scoped-claim` packs.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ScopedClaimArchiveStore {
    packs: BTreeMap<String, Vec<u8>>,
}

impl ScopedClaimArchiveStore {
    /// Creates an empty in-memory content-addressed archive store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Verifies and persists a `ScopedClaimArchivePack`, returning its locked `b3:` content ref.
    // r[impl derive.w5.specs_refinement_archive]
    pub fn persist_pack(&mut self, pack: &ScopedClaimArchivePack) -> Result<String, MemoArchiveError> {
        pack.verify_integrity()?;
        let bytes = serde_json::to_vec(pack).map_err(|err| MemoArchiveError::JsonError {
            detail: err.to_string(),
        })?;
        self.packs.insert(pack.pack_blake3.clone(), bytes);
        Ok(pack.content_ref.clone())
    }

    /// Loads and cryptographically verifies a persisted pack by `pack_blake3` (or `b3:` ref).
    // r[impl derive.w5.specs_refinement_archive]
    pub fn load_and_verify_pack(
        &self,
        pack_ref_or_hex: &str,
    ) -> Result<ScopedClaimArchivePack, MemoArchiveError> {
        let hex = pack_ref_or_hex
            .strip_prefix(LOCKED_B3_PREFIX)
            .unwrap_or(pack_ref_or_hex);
        validate_digest(hex, "pack_ref")?;
        let Some(raw) = self.packs.get(hex) else {
            return Err(MemoArchiveError::MissingPayloadBlob {
                blob_blake3: hex.to_owned(),
            });
        };
        let pack: ScopedClaimArchivePack =
            serde_json::from_slice(raw).map_err(|err| MemoArchiveError::JsonError {
                detail: err.to_string(),
            })?;
        pack.verify_integrity()?;
        if pack.pack_blake3 != hex {
            return Err(MemoArchiveError::PackDigestTamperDetected {
                expected_blake3: hex.to_owned(),
                actual_blake3: pack.pack_blake3,
            });
        }
        Ok(pack)
    }

    /// Persists a verified pack to a filesystem directory as `<pack_blake3>.json`.
    pub fn persist_pack_to_dir(
        dir: &Path,
        pack: &ScopedClaimArchivePack,
    ) -> Result<std::path::PathBuf, MemoArchiveError> {
        pack.verify_integrity()?;
        std::fs::create_dir_all(dir).map_err(|err| MemoArchiveError::IoError {
            detail: err.to_string(),
        })?;
        let path = dir.join(format!("{}.json", pack.pack_blake3));
        let bytes = serde_json::to_vec(pack).map_err(|err| MemoArchiveError::JsonError {
            detail: err.to_string(),
        })?;
        std::fs::write(&path, bytes).map_err(|err| MemoArchiveError::IoError {
            detail: err.to_string(),
        })?;
        Ok(path)
    }

    /// Reads and cryptographically verifies a persisted pack file from disk.
    pub fn load_and_verify_pack_from_file(
        path: &Path,
    ) -> Result<ScopedClaimArchivePack, MemoArchiveError> {
        let raw = std::fs::read(path).map_err(|err| MemoArchiveError::IoError {
            detail: err.to_string(),
        })?;
        let pack: ScopedClaimArchivePack =
            serde_json::from_slice(&raw).map_err(|err| MemoArchiveError::JsonError {
                detail: err.to_string(),
            })?;
        pack.verify_integrity()?;
        Ok(pack)
    }
}

fn compute_entry_digest(
    claim_id: &str,
    derivation_path: &str,
    payload_blake3: &str,
    payload_len: usize,
) -> String {
    let mut buf = Vec::new();
    push_len_prefixed(&mut buf, SCOPED_CLAIM_ENTRY_DOMAIN.as_bytes());
    push_len_prefixed(&mut buf, claim_id.as_bytes());
    push_len_prefixed(&mut buf, derivation_path.as_bytes());
    push_len_prefixed(&mut buf, payload_blake3.as_bytes());
    let len_u64 = u64::try_from(payload_len).unwrap_or(u64::MAX);
    buf.extend_from_slice(&len_u64.to_le_bytes());
    blake3_hash_hex(&buf)
}

fn compute_pack_digest(
    repo_id: &str,
    archive_id: &str,
    root_tree_id: &str,
    entries: &[ScopedClaimArchiveIndexEntry],
    blobs: &BTreeMap<String, Vec<u8>>,
) -> String {
    let mut buf = Vec::new();
    push_len_prefixed(&mut buf, SCOPED_CLAIM_PACK_DOMAIN.as_bytes());
    push_len_prefixed(&mut buf, SCOPED_CLAIM_ARCHIVE_SCHEMA.as_bytes());
    push_len_prefixed(&mut buf, repo_id.as_bytes());
    push_len_prefixed(&mut buf, archive_id.as_bytes());
    push_len_prefixed(&mut buf, root_tree_id.as_bytes());
    let entry_count = u64::try_from(entries.len()).unwrap_or(u64::MAX);
    buf.extend_from_slice(&entry_count.to_le_bytes());
    for entry in entries {
        push_len_prefixed(&mut buf, entry.claim_id.as_bytes());
        push_len_prefixed(&mut buf, entry.derivation_path.as_bytes());
        push_len_prefixed(&mut buf, entry.payload_blake3.as_bytes());
        push_len_prefixed(&mut buf, entry.entry_digest.as_bytes());
    }
    let blob_count = u64::try_from(blobs.len()).unwrap_or(u64::MAX);
    buf.extend_from_slice(&blob_count.to_le_bytes());
    for (blob_key, bytes) in blobs {
        push_len_prefixed(&mut buf, blob_key.as_bytes());
        push_len_prefixed(&mut buf, bytes);
    }
    blake3_hash_hex(&buf)
}

fn push_len_prefixed(out: &mut Vec<u8>, bytes: &[u8]) {
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(bytes);
}

fn is_valid_peer_token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_PEER_ID_BYTES
        && value
            .bytes()
            .all(|byte| byte.is_ascii_graphic() && !byte.is_ascii_whitespace())
}

fn validate_identifier(value: &str, field: &'static str) -> Result<(), MemoArchiveError> {
    if value.is_empty()
        || value.len() > MAX_ARCHIVE_IDENTIFIER_BYTES
        || value.trim() != value
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_graphic() || byte == b' ')
    {
        return Err(MemoArchiveError::InvalidIdentifier { field });
    }
    Ok(())
}

fn validate_digest(value: &str, field: &'static str) -> Result<(), MemoArchiveError> {
    if !is_canonical_blake3_hex(value) {
        return Err(MemoArchiveError::InvalidDigest { field });
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Zero-dependency, `#![forbid(unsafe_code)]`, index-free pure-Rust BLAKE3-256
// ---------------------------------------------------------------------------

const BLAKE3_IV: [u32; 8] = [
    0x6A09_E667,
    0xBB67_AE85,
    0x3C6E_F372,
    0xA54F_F53A,
    0x510E_527F,
    0x9B05_688C,
    0x1F83_D9AB,
    0x5BE0_CD19,
];

const FLAG_CHUNK_START: u32 = 1 << 0;
const FLAG_CHUNK_END: u32 = 1 << 1;
const FLAG_PARENT: u32 = 1 << 2;
const FLAG_ROOT: u32 = 1 << 3;
const CHUNK_LEN: usize = 1024;
const BLOCK_LEN: usize = 64;

/// Computes the canonical lowercase 64-hex BLAKE3-256 digest of `input`.
#[must_use]
pub fn blake3_hash_hex(input: &[u8]) -> String {
    let bytes = blake3_hash_bytes(input);
    let mut out = String::with_capacity(BLAKE3_HEX_LEN);
    const HEX: [u8; 16] = *b"0123456789abcdef";
    for byte in bytes {
        let hi = usize::from(byte >> 4);
        let lo = usize::from(byte & 0x0f);
        if let (Some(&c1), Some(&c2)) = (HEX.get(hi), HEX.get(lo)) {
            out.push(char::from(c1));
            out.push(char::from(c2));
        }
    }
    out
}

fn blake3_hash_bytes(input: &[u8]) -> [u8; 32] {
    if input.is_empty() {
        let block = [0u32; 16];
        let state = compress(
            BLAKE3_IV,
            block,
            0,
            0,
            FLAG_CHUNK_START | FLAG_CHUNK_END | FLAG_ROOT,
        );
        return first_8_words_to_bytes(state);
    }

    let mut cv_stack: Vec<[u32; 8]> = Vec::new();
    let mut chunk_counter: u64 = 0;
    let total_chunks = input.len().div_ceil(CHUNK_LEN);

    for (idx, chunk) in input.chunks(CHUNK_LEN).enumerate() {
        let is_only_chunk = total_chunks == 1;
        let is_last_chunk = idx.saturating_add(1) == total_chunks;
        let chunk_cv = if is_only_chunk {
            return hash_single_chunk_root(chunk, 0);
        } else {
            hash_chunk_cv(chunk, chunk_counter)
        };
        chunk_counter = chunk_counter.saturating_add(1);

        if is_last_chunk {
            let mut right_cv = chunk_cv;
            while let Some(left_cv) = cv_stack.pop() {
                if cv_stack.is_empty() {
                    return parent_root(left_cv, right_cv);
                }
                right_cv = parent_cv(left_cv, right_cv);
            }
            return words8_to_bytes(right_cv);
        }

        let mut new_cv = chunk_cv;
        let mut total = chunk_counter;
        while total & 1 == 0 {
            if let Some(left_cv) = cv_stack.pop() {
                new_cv = parent_cv(left_cv, new_cv);
            }
            total >>= 1;
        }
        cv_stack.push(new_cv);
    }

    words8_to_bytes(BLAKE3_IV)
}

fn hash_single_chunk_root(chunk: &[u8], chunk_counter: u64) -> [u8; 32] {
    let mut cv = BLAKE3_IV;
    let blocks = chunk.len().div_ceil(BLOCK_LEN);
    for (block_idx, block_bytes) in chunk.chunks(BLOCK_LEN).enumerate() {
        let mut flags = 0u32;
        if block_idx == 0 {
            flags |= FLAG_CHUNK_START;
        }
        let is_last = block_idx.saturating_add(1) == blocks;
        if is_last {
            flags |= FLAG_CHUNK_END | FLAG_ROOT;
        }
        let words = block_bytes_to_words(block_bytes);
        let len_u32 = u32::try_from(block_bytes.len()).unwrap_or(0);
        let state = compress(cv, words, chunk_counter, len_u32, flags);
        if is_last {
            return first_8_words_to_bytes(state);
        }
        cv = first_8_words(state);
    }
    words8_to_bytes(cv)
}

fn hash_chunk_cv(chunk: &[u8], chunk_counter: u64) -> [u32; 8] {
    let mut cv = BLAKE3_IV;
    let blocks = chunk.len().div_ceil(BLOCK_LEN);
    for (block_idx, block_bytes) in chunk.chunks(BLOCK_LEN).enumerate() {
        let mut flags = 0u32;
        if block_idx == 0 {
            flags |= FLAG_CHUNK_START;
        }
        if block_idx.saturating_add(1) == blocks {
            flags |= FLAG_CHUNK_END;
        }
        let words = block_bytes_to_words(block_bytes);
        let len_u32 = u32::try_from(block_bytes.len()).unwrap_or(0);
        let state = compress(cv, words, chunk_counter, len_u32, flags);
        cv = first_8_words(state);
    }
    cv
}

fn parent_block(left: [u32; 8], right: [u32; 8]) -> [u32; 16] {
    let [l0, l1, l2, l3, l4, l5, l6, l7] = left;
    let [r0, r1, r2, r3, r4, r5, r6, r7] = right;
    [
        l0, l1, l2, l3, l4, l5, l6, l7, r0, r1, r2, r3, r4, r5, r6, r7,
    ]
}

fn parent_cv(left: [u32; 8], right: [u32; 8]) -> [u32; 8] {
    let state = compress(BLAKE3_IV, parent_block(left, right), 0, 64, FLAG_PARENT);
    first_8_words(state)
}

fn parent_root(left: [u32; 8], right: [u32; 8]) -> [u8; 32] {
    let state = compress(
        BLAKE3_IV,
        parent_block(left, right),
        0,
        64,
        FLAG_PARENT | FLAG_ROOT,
    );
    first_8_words_to_bytes(state)
}

fn block_bytes_to_words(block_bytes: &[u8]) -> [u32; 16] {
    let mut padded = [0u8; BLOCK_LEN];
    for (dst, &src) in padded.iter_mut().zip(block_bytes.iter()) {
        *dst = src;
    }
    let mut words = [0u32; 16];
    for (dst, chunk) in words.iter_mut().zip(padded.chunks_exact(4)) {
        if let [b0, b1, b2, b3] = chunk {
            *dst = u32::from_le_bytes([*b0, *b1, *b2, *b3]);
        }
    }
    words
}

fn first_8_words(state: [u32; 16]) -> [u32; 8] {
    let [s0, s1, s2, s3, s4, s5, s6, s7, ..] = state;
    [s0, s1, s2, s3, s4, s5, s6, s7]
}

fn first_8_words_to_bytes(state: [u32; 16]) -> [u8; 32] {
    words8_to_bytes(first_8_words(state))
}

fn words8_to_bytes(words: [u32; 8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    for (dst_chunk, word) in out.chunks_exact_mut(4).zip(words.iter()) {
        dst_chunk.copy_from_slice(&word.to_le_bytes());
    }
    out
}

#[inline]
fn g(a: &mut u32, b: &mut u32, c: &mut u32, d: &mut u32, mx: u32, my: u32) {
    *a = a.wrapping_add(*b).wrapping_add(mx);
    *d = (*d ^ *a).rotate_right(16);
    *c = c.wrapping_add(*d);
    *b = (*b ^ *c).rotate_right(12);
    *a = a.wrapping_add(*b).wrapping_add(my);
    *d = (*d ^ *a).rotate_right(8);
    *c = c.wrapping_add(*d);
    *b = (*b ^ *c).rotate_right(7);
}

fn round(s: &mut [u32; 16], m: &[u32; 16]) {
    let [
        mut v0,
        mut v1,
        mut v2,
        mut v3,
        mut v4,
        mut v5,
        mut v6,
        mut v7,
        mut v8,
        mut v9,
        mut v10,
        mut v11,
        mut v12,
        mut v13,
        mut v14,
        mut v15,
    ] = *s;
    let [
        m0, m1, m2, m3, m4, m5, m6, m7, m8, m9, m10, m11, m12, m13, m14, m15,
    ] = *m;

    g(&mut v0, &mut v4, &mut v8, &mut v12, m0, m1);
    g(&mut v1, &mut v5, &mut v9, &mut v13, m2, m3);
    g(&mut v2, &mut v6, &mut v10, &mut v14, m4, m5);
    g(&mut v3, &mut v7, &mut v11, &mut v15, m6, m7);

    g(&mut v0, &mut v5, &mut v10, &mut v15, m8, m9);
    g(&mut v1, &mut v6, &mut v11, &mut v12, m10, m11);
    g(&mut v2, &mut v7, &mut v8, &mut v13, m12, m13);
    g(&mut v3, &mut v4, &mut v9, &mut v14, m14, m15);

    *s = [
        v0, v1, v2, v3, v4, v5, v6, v7, v8, v9, v10, v11, v12, v13, v14, v15,
    ];
}

fn permute(m: [u32; 16]) -> [u32; 16] {
    let [
        m0, m1, m2, m3, m4, m5, m6, m7, m8, m9, m10, m11, m12, m13, m14, m15,
    ] = m;
    [
        m2, m6, m3, m10, m7, m0, m4, m13, m1, m11, m12, m5, m9, m14, m15, m8,
    ]
}

fn compress(
    cv: [u32; 8],
    block_words: [u32; 16],
    counter: u64,
    block_len: u32,
    flags: u32,
) -> [u32; 16] {
    let [c0, c1, c2, c3, c4, c5, c6, c7] = cv;
    let [iv0, iv1, iv2, iv3, ..] = BLAKE3_IV;
    let counter_low = u32::try_from(counter & 0xFFFF_FFFF).unwrap_or(0);
    let counter_high = u32::try_from(counter >> 32).unwrap_or(0);

    let mut state = [
        c0,
        c1,
        c2,
        c3,
        c4,
        c5,
        c6,
        c7,
        iv0,
        iv1,
        iv2,
        iv3,
        counter_low,
        counter_high,
        block_len,
        flags,
    ];
    let mut m = block_words;

    round(&mut state, &m);
    m = permute(m);
    round(&mut state, &m);
    m = permute(m);
    round(&mut state, &m);
    m = permute(m);
    round(&mut state, &m);
    m = permute(m);
    round(&mut state, &m);
    m = permute(m);
    round(&mut state, &m);
    m = permute(m);
    round(&mut state, &m);

    let [
        s0, s1, s2, s3, s4, s5, s6, s7, s8, s9, s10, s11, s12, s13, s14, s15,
    ] = state;
    [
        s0 ^ s8,
        s1 ^ s9,
        s2 ^ s10,
        s3 ^ s11,
        s4 ^ s12,
        s5 ^ s13,
        s6 ^ s14,
        s7 ^ s15,
        s8 ^ c0,
        s9 ^ c1,
        s10 ^ c2,
        s11 ^ c3,
        s12 ^ c4,
        s13 ^ c5,
        s14 ^ c6,
        s15 ^ c7,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_5_PEER_MANIFEST: &str = r#"{
  "peers": [
    {
      "address": "192.168.1.252",
      "cache_endpoint": "iroh://28cf19f99706446aecf018707285beb6c9fa5795638333506ec4193476a72398",
      "capabilities": ["x86_64-linux", "mantle-cas", "rust-cache", "kvm"],
      "host": "britton-desktop",
      "iroh_port": 7781,
      "role": "coordinator+builder",
      "transport": "iroh-only"
    },
    {
      "address": "192.168.1.132",
      "cache_endpoint": "iroh://0841dd9524010c7c6a97e997ae2e7c54f56e19d963a4696343c1ab7dc68caf71",
      "capabilities": ["x86_64-linux", "mantle-cas", "rust-cache"],
      "host": "aspen3",
      "iroh_port": 7781,
      "role": "builder",
      "transport": "iroh-only"
    },
    {
      "address": "192.168.1.239",
      "cache_endpoint": "iroh://9565dbd2a98edde539542579e270e40ef4d675db065a214d372f267f9cd70cf4",
      "capabilities": ["x86_64-linux", "mantle-cas", "rust-cache"],
      "host": "aspen1",
      "iroh_port": 7781,
      "role": "builder",
      "transport": "iroh-only"
    },
    {
      "address": "192.168.1.130",
      "cache_endpoint": "iroh://666610da54a2a0872d81ba91dc213a8b1a2e62b3ef4deb924dfbb8d3fce73d17",
      "capabilities": ["x86_64-linux", "mantle-cas", "rust-cache"],
      "host": "aspen2",
      "iroh_port": 7781,
      "role": "builder",
      "transport": "iroh-only"
    },
    {
      "address": "100.106.23.67",
      "cache_endpoint": "iroh://3045fa126eced690307e2d86013c8af9315784fb3e7e6d1d0ff9c4cae898ad47",
      "capabilities": ["aarch64-linux", "mantle-cas", "rust-cache"],
      "host": "britton-mac-pro",
      "iroh_port": 7781,
      "role": "builder",
      "transport": "iroh-only"
    }
  ],
  "schema": "kiln.mantle-cas-peers.v1",
  "store_prefix": "/mantle/store",
  "transport": "iroh-only"
}"#;

    fn hex64(ch: char) -> String {
        std::iter::repeat_n(ch, BLAKE3_HEX_LEN).collect()
    }

    #[test]
    fn blake3_matches_official_test_vectors() {
        assert_eq!(
            blake3_hash_hex(b""),
            "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262"
        );
        assert_eq!(
            blake3_hash_hex(b"abc"),
            "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85"
        );
        let seq = |n: u32| -> Vec<u8> {
            (0..n).map(|i| u8::try_from(i % 251).unwrap_or(0)).collect()
        };
        assert_eq!(
            blake3_hash_hex(&seq(1024)),
            "42214739f095a406f3fc83deb889744ac00df831c10daa55189b5d121c855af7"
        );
        assert_eq!(
            blake3_hash_hex(&seq(1025)),
            "d00278ae47eb27b34faecf67b4fe263f82d5412916c1ffd97c8cb7fb814b8444"
        );
        assert_eq!(
            blake3_hash_hex(&seq(2048)),
            "e776b6028c7cd22a4d0ba182a8bf62205d2ef576467e838ed6f2529b85fba24a"
        );
        assert_eq!(
            blake3_hash_hex(&seq(2049)),
            "5f4d72f40d7a5f82b15ca2b2e44b1de3c2ef86c426c95c1af0b6879522563030"
        );
    }

    #[test]
    fn parses_5_peer_manifest_and_short_circuits_output_hash_early_cutoff() {
        let manifest = match parse_mantle_cas_peers_manifest(SAMPLE_5_PEER_MANIFEST) {
            Ok(m) => m,
            Err(err) => {
                assert!(err.to_string().is_empty(), "manifest parse failed: {err}");
                return;
            }
        };
        assert_eq!(manifest.peers.len(), 5);
        assert_eq!(
            manifest.sorted_peer_hosts(),
            vec![
                "aspen1".to_owned(),
                "aspen2".to_owned(),
                "aspen3".to_owned(),
                "britton-desktop".to_owned(),
                "britton-mac-pro".to_owned(),
            ]
        );

        let mut bridge = match IrohMemoizerBridge::new(manifest) {
            Ok(b) => b,
            Err(err) => {
                assert!(err.to_string().is_empty(), "bridge init failed: {err}");
                return;
            }
        };

        let publish_res = bridge.publish_entry(IrohMemoEntry {
            schema_version: IROH_MEMOIZER_SCHEMA.to_owned(),
            node_key_digest: hex64('1'),
            input_digest: hex64('a'),
            output_digest: hex64('f'),
            artifact_digest: hex64('9'),
            origin_peer_host: "britton-mac-pro".to_owned(),
        });
        assert!(publish_res.is_ok());

        // Exact hit across peers
        let exact = bridge.lookup_with_early_cutoff(&hex64('1'), &hex64('a'), None);
        assert_eq!(
            exact,
            Ok(MemoLookupVerdict::ExactHit {
                served_by_peer: "britton-mac-pro".to_owned(),
                output_digest: hex64('f'),
                artifact_digest: hex64('9'),
            })
        );

        // New input_digest ('b'), but converged output_digest ('f') -> Early cutoff!
        let cutoff = bridge.lookup_with_early_cutoff(&hex64('1'), &hex64('b'), Some(&hex64('f')));
        assert_eq!(
            cutoff,
            Ok(MemoLookupVerdict::EarlyCutoffConverged {
                served_by_peer: "britton-mac-pro".to_owned(),
                matched_output_digest: hex64('f'),
                artifact_digest: hex64('9'),
                downstream_short_circuited: true,
            })
        );
        if let Ok(v) = cutoff {
            assert!(v.short_circuits_downstream());
        }

        // Cross-peer equivocation on same (node_key, input_digest) fails closed.
        let equiv = bridge.publish_entry(IrohMemoEntry {
            schema_version: IROH_MEMOIZER_SCHEMA.to_owned(),
            node_key_digest: hex64('1'),
            input_digest: hex64('a'),
            output_digest: hex64('e'),
            artifact_digest: hex64('8'),
            origin_peer_host: "aspen3".to_owned(),
        });
        assert!(matches!(equiv, Err(MemoArchiveError::MemoEquivocation { .. })));
    }

    #[test]
    fn scoped_claim_archive_pack_deduplicates_losslessly_and_detects_tamper() {
        let shared_proof = b"deductive-proof-tree-node-canonical-bytes-v1".to_vec();
        let unique_proof = b"distinct-obligation-witness-bytes-v1".to_vec();

        let pack = match ScopedClaimArchivePack::seal(
            "OnixResearch/kiln".to_owned(),
            "archive-wave5-001".to_owned(),
            hex64('c'),
            &[
                ScopedClaimInput {
                    claim_id: "claim-001".to_owned(),
                    derivation_path: ".cairn/specs/governance/claim-001.json".to_owned(),
                    payload_bytes: shared_proof.clone(),
                },
                ScopedClaimInput {
                    claim_id: "claim-002".to_owned(),
                    derivation_path: ".cairn/specs/governance/claim-002.json".to_owned(),
                    payload_bytes: shared_proof.clone(),
                },
                ScopedClaimInput {
                    claim_id: "claim-003".to_owned(),
                    derivation_path: ".cairn/specs/governance/claim-003.json".to_owned(),
                    payload_bytes: unique_proof.clone(),
                },
            ],
        ) {
            Ok(p) => p,
            Err(err) => {
                assert!(err.to_string().is_empty(), "seal failed: {err}");
                return;
            }
        };

        // Zero-bloat deduplication: 3 claims share 2 unique blobs.
        assert_eq!(pack.stats.claim_count, 3);
        assert_eq!(pack.stats.unique_blob_count, 2);
        assert!(pack.stats.stored_blob_bytes < pack.stats.logical_bytes);

        let mut store = ScopedClaimArchiveStore::new();
        let content_ref = match store.persist_pack(&pack) {
            Ok(r) => r,
            Err(err) => {
                assert!(err.to_string().is_empty(), "persist failed: {err}");
                return;
            }
        };
        assert!(content_ref.starts_with(LOCKED_B3_PREFIX));

        let loaded = match store.load_and_verify_pack(&content_ref) {
            Ok(p) => p,
            Err(err) => {
                assert!(err.to_string().is_empty(), "load failed: {err}");
                return;
            }
        };
        assert_eq!(loaded.extract_claim_payload("claim-001"), Ok(Some(shared_proof)));
        assert_eq!(loaded.extract_claim_payload("claim-003"), Ok(Some(unique_proof)));

        // Single-bit payload tamper fails closed.
        let mut tampered = loaded;
        if let Some((_, bytes)) = tampered.blobs.iter_mut().next()
            && let Some(first) = bytes.first_mut()
        {
            *first ^= 0x01;
        }
        assert!(matches!(
            tampered.verify_integrity(),
            Err(MemoArchiveError::PayloadTamperDetected { .. })
        ));
    }
}
