use std::collections::{BTreeMap, BTreeSet};

use onix_fleet_wire_core::hex::blake3_hash_hex;
use serde::{Deserialize, Serialize};

use super::protocol::{P2pPoolError, parse_blake3_hex};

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
pub(super) const MAX_BAO_ACTOR_ID_BYTES: usize = 256;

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

pub(super) fn verify_inline_bao_blobs(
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
