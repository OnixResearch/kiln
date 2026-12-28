//! Wave 3 Noble + Vermilion proof-carrying commit provenance chain
//! (`noble.iroh-store.proof-chain.v1`).
//!
//! Links newline-aligned chunked `leanexport` deduplication in
//! `noble-iroh-store` to `mantle-vcs` `drv_id`s, offline triple-kernel
//! attestations (`nanoda_bin`, `con-ron`, `leanchecker-paranoid`), and
//! early-cutoff `.npkg` + LMS/HSS package signatures without conflating
//! package authentication with theorem replay.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use kiln_types::push_framed_bytes;
use serde::{Deserialize, Serialize};

use crate::commit_derivation::{BLAKE3_HEX_LEN, is_canonical_blake3_hex};

/// Canonical schema version for `noble-iroh-store` proof-commit chain links.
pub const NOBLE_PROOF_CHAIN_SCHEMA: &str = "noble.iroh-store.proof-chain.v1";

/// Domain tag separating newline-aligned `leanexport` chunk manifest roots.
pub const LEANEXPORT_MANIFEST_ROOT_DOMAIN: &str = "noble.iroh-store.leanexport-manifest.v1";

/// Domain tag separating sealed `drv_id -> leanexport -> .npkg` chain links.
pub const NOBLE_PROOF_CHAIN_LINK_DOMAIN: &str = "noble.iroh-store.proof-chain-link.v1";

/// Default maximum bytes per newline-aligned `leanexport` chunk.
pub const DEFAULT_LEANEXPORT_MAX_CHUNK_BYTES: usize = 64 * 1024;

/// Maximum number of chunks permitted in one `leanexport` manifest.
pub const MAX_LEANEXPORT_CHUNKS: usize = 65_536;

/// Fail-closed errors for newline-aligned `leanexport` dedup and Noble proof-chain links.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NobleProofChainError {
    InvalidSchemaVersion {
        actual: String,
    },
    InvalidDigest {
        field: String,
    },
    InvalidMaxChunkBytes {
        max_chunk_bytes: usize,
    },
    EmptyLeanexportStream,
    LineExceedsMaxChunkBytes {
        line_bytes: usize,
        max_chunk_bytes: usize,
    },
    ChunkCountBoundExceeded {
        count: usize,
        max: usize,
    },
    MissingLeanexportChunk {
        chunk_digest: String,
    },
    ChunkDigestMismatch {
        expected: String,
        actual: String,
    },
    ManifestRootMismatch {
        expected: String,
        actual: String,
    },
    ManifestByteLengthMismatch {
        expected: u64,
        actual: u64,
    },
    TripleKernelRejected {
        detail: String,
    },
    ConflatedAuthAndReplayDigest {
        field: String,
    },
    ChainLinkDigestMismatch {
        expected: String,
        actual: String,
    },
    EarlyCutoffViolation {
        detail: String,
    },
    EncodingFailed,
}

impl fmt::Display for NobleProofChainError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSchemaVersion { actual } => write!(
                f,
                "invalid schema_version '{actual}'; expected '{NOBLE_PROOF_CHAIN_SCHEMA}'"
            ),
            Self::InvalidDigest { field } => write!(
                f,
                "field '{field}' must be a canonical lowercase {BLAKE3_HEX_LEN}-hex BLAKE3 digest"
            ),
            Self::InvalidMaxChunkBytes { max_chunk_bytes } => {
                write!(f, "max_chunk_bytes {max_chunk_bytes} must be > 0")
            }
            Self::EmptyLeanexportStream => f.write_str("leanexport stream must be non-empty"),
            Self::LineExceedsMaxChunkBytes {
                line_bytes,
                max_chunk_bytes,
            } => write!(
                f,
                "single leanexport line ({line_bytes} bytes) exceeds max_chunk_bytes ({max_chunk_bytes})"
            ),
            Self::ChunkCountBoundExceeded { count, max } => {
                write!(f, "leanexport chunk count {count} exceeds bound {max}")
            }
            Self::MissingLeanexportChunk { chunk_digest } => {
                write!(f, "missing leanexport chunk '{chunk_digest}' in iroh store")
            }
            Self::ChunkDigestMismatch { expected, actual } => write!(
                f,
                "tampered leanexport chunk: expected '{expected}', recomputed '{actual}'"
            ),
            Self::ManifestRootMismatch { expected, actual } => write!(
                f,
                "leanexport manifest root mismatch: expected '{expected}', recomputed '{actual}'"
            ),
            Self::ManifestByteLengthMismatch { expected, actual } => write!(
                f,
                "leanexport total_bytes mismatch: expected {expected}, observed {actual}"
            ),
            Self::TripleKernelRejected { detail } => {
                write!(
                    f,
                    "proof commit rejected by offline triple-kernel gate: {detail}"
                )
            }
            Self::ConflatedAuthAndReplayDigest { field } => write!(
                f,
                "package authentication field '{field}' must remain distinct from theorem replay digest"
            ),
            Self::ChainLinkDigestMismatch { expected, actual } => write!(
                f,
                "chain_link_digest mismatch: expected '{expected}', observed '{actual}'"
            ),
            Self::EarlyCutoffViolation { detail } => {
                write!(f, "floating .npkg early-cutoff violation: {detail}")
            }
            Self::EncodingFailed => {
                f.write_str("failed to encode canonical Noble proof chain framing")
            }
        }
    }
}

impl std::error::Error for NobleProofChainError {}

/// Content-addressed chunk store modeling `noble-iroh-store` newline-aligned
/// `leanexport` chunk deduplication.
// r[impl derive.noble.iroh_chain]
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct LeanexportChunkStore {
    chunks: BTreeMap<String, Vec<u8>>,
}

impl LeanexportChunkStore {
    /// Construct an empty chunk store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert a chunk by its canonical BLAKE3 digest; returns `true` if newly inserted
    /// and `false` if deduplicated against an existing identical chunk.
    pub fn put_chunk(&mut self, bytes: Vec<u8>) -> (String, bool) {
        let digest = blake3::hash(&bytes).to_hex().to_string();
        if self.chunks.contains_key(&digest) {
            (digest, false)
        } else {
            self.chunks.insert(digest.clone(), bytes);
            (digest, true)
        }
    }

    /// Fetch raw chunk bytes by digest.
    #[must_use]
    pub fn get_chunk(&self, digest: &str) -> Option<&[u8]> {
        self.chunks.get(digest).map(Vec::as_slice)
    }

    /// Total number of unique chunks retained in the store.
    #[must_use]
    pub fn unique_chunk_count(&self) -> usize {
        self.chunks.len()
    }

    /// Overwrite a chunk entry for tamper testing or store diagnostics.
    #[cfg(test)]
    pub(crate) fn overwrite_chunk_for_test(&mut self, digest: &str, tampered_bytes: Vec<u8>) {
        self.chunks.insert(digest.to_owned(), tampered_bytes);
    }

    /// Remove a chunk entry for missing-chunk testing.
    #[cfg(test)]
    pub(crate) fn remove_chunk_for_test(&mut self, digest: &str) {
        self.chunks.remove(digest);
    }
}

/// Ordered manifest of newline-aligned deduplicated `leanexport` chunks.
// r[impl derive.noble.iroh_chain]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LeanexportChunkManifest {
    pub chunk_digests: Vec<String>,
    pub total_bytes: u64,
    pub unique_chunks: usize,
    pub reused_chunks: usize,
    pub saved_bytes: u64,
    pub root_digest: String,
}

impl LeanexportChunkManifest {
    /// Compute canonical domain-separated BLAKE3 manifest root digest.
    pub fn compute_root_digest(
        chunk_digests: &[String],
        total_bytes: u64,
    ) -> Result<String, NobleProofChainError> {
        if chunk_digests.is_empty() {
            return Err(NobleProofChainError::EmptyLeanexportStream);
        }
        if chunk_digests.len() > MAX_LEANEXPORT_CHUNKS {
            return Err(NobleProofChainError::ChunkCountBoundExceeded {
                count: chunk_digests.len(),
                max: MAX_LEANEXPORT_CHUNKS,
            });
        }
        let chunk_count =
            u32::try_from(chunk_digests.len()).map_err(|_| NobleProofChainError::EncodingFailed)?;
        let mut framed = Vec::new();
        push_framed_bytes(
            &mut framed,
            LEANEXPORT_MANIFEST_ROOT_DOMAIN.as_bytes(),
            "domain",
        )
        .map_err(|_| NobleProofChainError::EncodingFailed)?;
        push_framed_bytes(&mut framed, &total_bytes.to_le_bytes(), "total_bytes")
            .map_err(|_| NobleProofChainError::EncodingFailed)?;
        push_framed_bytes(&mut framed, &chunk_count.to_le_bytes(), "chunk_count")
            .map_err(|_| NobleProofChainError::EncodingFailed)?;
        for digest in chunk_digests {
            validate_digest(digest, "leanexport_manifest.chunk_digests")?;
            push_framed_bytes(&mut framed, digest.as_bytes(), "chunk_digest")
                .map_err(|_| NobleProofChainError::EncodingFailed)?;
        }
        Ok(blake3::hash(&framed).to_hex().to_string())
    }
}

/// Split a `leanexport` byte stream strictly on `\n` line boundaries up to
/// `max_chunk_bytes`, store deduplicated chunks in `store`, and return the
/// canonical [`LeanexportChunkManifest`].
// r[impl derive.noble.iroh_chain]
pub fn chunk_leanexport_newline_aligned(
    stream: &[u8],
    max_chunk_bytes: usize,
    store: &mut LeanexportChunkStore,
) -> Result<LeanexportChunkManifest, NobleProofChainError> {
    if max_chunk_bytes == 0 {
        return Err(NobleProofChainError::InvalidMaxChunkBytes { max_chunk_bytes });
    }
    if stream.is_empty() {
        return Err(NobleProofChainError::EmptyLeanexportStream);
    }

    let mut chunk_digests = Vec::new();
    let mut current = Vec::new();
    let mut reused_chunks: usize = 0;
    let mut saved_bytes: u64 = 0;
    let mut unique_in_manifest = BTreeSet::new();

    for line in stream.split_inclusive(|&byte| byte == b'\n') {
        if line.len() > max_chunk_bytes {
            return Err(NobleProofChainError::LineExceedsMaxChunkBytes {
                line_bytes: line.len(),
                max_chunk_bytes,
            });
        }
        if !current.is_empty() && current.len().saturating_add(line.len()) > max_chunk_bytes {
            let chunk_len =
                u64::try_from(current.len()).map_err(|_| NobleProofChainError::EncodingFailed)?;
            let (digest, newly_inserted) = store.put_chunk(std::mem::take(&mut current));
            if !newly_inserted {
                reused_chunks = reused_chunks.saturating_add(1);
                saved_bytes = saved_bytes.saturating_add(chunk_len);
            }
            unique_in_manifest.insert(digest.clone());
            chunk_digests.push(digest);
            if chunk_digests.len() > MAX_LEANEXPORT_CHUNKS {
                return Err(NobleProofChainError::ChunkCountBoundExceeded {
                    count: chunk_digests.len(),
                    max: MAX_LEANEXPORT_CHUNKS,
                });
            }
        }
        current.extend_from_slice(line);
    }

    if !current.is_empty() {
        let chunk_len =
            u64::try_from(current.len()).map_err(|_| NobleProofChainError::EncodingFailed)?;
        let (digest, newly_inserted) = store.put_chunk(current);
        if !newly_inserted {
            reused_chunks = reused_chunks.saturating_add(1);
            saved_bytes = saved_bytes.saturating_add(chunk_len);
        }
        unique_in_manifest.insert(digest.clone());
        chunk_digests.push(digest);
        if chunk_digests.len() > MAX_LEANEXPORT_CHUNKS {
            return Err(NobleProofChainError::ChunkCountBoundExceeded {
                count: chunk_digests.len(),
                max: MAX_LEANEXPORT_CHUNKS,
            });
        }
    }

    let total_bytes =
        u64::try_from(stream.len()).map_err(|_| NobleProofChainError::EncodingFailed)?;
    let root_digest = LeanexportChunkManifest::compute_root_digest(&chunk_digests, total_bytes)?;

    Ok(LeanexportChunkManifest {
        chunk_digests,
        total_bytes,
        unique_chunks: unique_in_manifest.len(),
        reused_chunks,
        saved_bytes,
        root_digest,
    })
}

/// Verify every chunk digest, newline alignment, byte length, and manifest root
/// in `store`, returning the losslessly reassembled `leanexport` stream.
// r[impl derive.noble.iroh_chain]
pub fn reassemble_leanexport_verified(
    manifest: &LeanexportChunkManifest,
    store: &LeanexportChunkStore,
) -> Result<Vec<u8>, NobleProofChainError> {
    let expected_root = LeanexportChunkManifest::compute_root_digest(
        &manifest.chunk_digests,
        manifest.total_bytes,
    )?;
    if expected_root != manifest.root_digest {
        return Err(NobleProofChainError::ManifestRootMismatch {
            expected: expected_root,
            actual: manifest.root_digest.clone(),
        });
    }

    let mut out = Vec::new();
    for (idx, chunk_digest) in manifest.chunk_digests.iter().enumerate() {
        validate_digest(chunk_digest, "leanexport_manifest.chunk_digests")?;
        let Some(bytes) = store.get_chunk(chunk_digest) else {
            return Err(NobleProofChainError::MissingLeanexportChunk {
                chunk_digest: chunk_digest.clone(),
            });
        };
        let actual_digest = blake3::hash(bytes).to_hex().to_string();
        if actual_digest != *chunk_digest {
            return Err(NobleProofChainError::ChunkDigestMismatch {
                expected: chunk_digest.clone(),
                actual: actual_digest,
            });
        }
        // Every non-final chunk in a newline-aligned stream must end with '\n'.
        let is_last = idx.saturating_add(1) == manifest.chunk_digests.len();
        if !is_last && !bytes.ends_with(b"\n") {
            return Err(NobleProofChainError::TripleKernelRejected {
                detail: format!("non-final leanexport chunk {idx} is not newline-aligned"),
            });
        }
        out.extend_from_slice(bytes);
    }

    let actual_len = u64::try_from(out.len()).map_err(|_| NobleProofChainError::EncodingFailed)?;
    if actual_len != manifest.total_bytes {
        return Err(NobleProofChainError::ManifestByteLengthMismatch {
            expected: manifest.total_bytes,
            actual: actual_len,
        });
    }
    Ok(out)
}

/// Offline Verus + triple-kernel Lean 4.35 verification attestation.
// r[impl derive.noble.proof_commit]
// r[impl derive.noble.unrepresentable_broken]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TripleKernelAttestation {
    pub verus_passed: bool,
    pub nanoda_passed: bool,
    pub con_ron_passed: bool,
    pub leanchecker_paranoid_passed: bool,
    pub offline_sandbox: bool,
    pub sorry_count: u64,
    pub attestation_digest: String,
}

impl TripleKernelAttestation {
    /// Fail-closed validation requiring 3/3 Lean kernels + Verus + offline sandbox + zero `sorry`.
    // r[impl derive.noble.proof_commit]
    // r[impl derive.noble.unrepresentable_broken]
    pub fn validate(&self) -> Result<(), NobleProofChainError> {
        validate_digest(&self.attestation_digest, "triple_kernel.attestation_digest")?;
        if !self.offline_sandbox {
            return Err(NobleProofChainError::TripleKernelRejected {
                detail: "triple-kernel replay must execute in an offline Mantle sandbox".to_owned(),
            });
        }
        if self.sorry_count > 0 {
            return Err(NobleProofChainError::TripleKernelRejected {
                detail: format!("proof contains {} sorry placeholder(s)", self.sorry_count),
            });
        }
        if !self.verus_passed {
            return Err(NobleProofChainError::TripleKernelRejected {
                detail: "Verus verification failed".to_owned(),
            });
        }
        if !self.nanoda_passed {
            return Err(NobleProofChainError::TripleKernelRejected {
                detail: "nanoda_bin kernel rejected proof export".to_owned(),
            });
        }
        if !self.con_ron_passed {
            return Err(NobleProofChainError::TripleKernelRejected {
                detail: "con-ron --verified --jobs=1 kernel rejected proof export".to_owned(),
            });
        }
        if !self.leanchecker_paranoid_passed {
            return Err(NobleProofChainError::TripleKernelRejected {
                detail: "leanchecker-paranoid --fresh kernel rejected proof export".to_owned(),
            });
        }
        Ok(())
    }
}

/// Input parameters for constructing a sealed [`NobleProofCommitChainLink`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NobleProofChainLinkInput {
    pub drv_id: String,
    pub verified_tree_id: String,
    pub vermilion_tactic_digest: String,
    pub triple_kernel: TripleKernelAttestation,
    pub leanexport_manifest: LeanexportChunkManifest,
    pub npkg_digest: String,
    pub npkg_text_manifest_digest: String,
    pub lms_hss_signature_digest: String,
    pub early_cutoff_reused_npkg: bool,
}

/// Sealed provenance link connecting a `mantle-vcs` `drv_id` to deduplicated
/// `noble-iroh-store` `leanexport` chunks, Vermilion tactic digest, offline
/// triple-kernel attestation, and separately authenticated `.npkg` + LMS/HSS
/// signature.
// r[impl derive.noble.iroh_chain]
// r[impl derive.noble.floating_npkg_cutoff]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NobleProofCommitChainLink {
    pub schema_version: String,
    pub drv_id: String,
    pub verified_tree_id: String,
    pub vermilion_tactic_digest: String,
    pub triple_kernel: TripleKernelAttestation,
    pub leanexport_manifest: LeanexportChunkManifest,
    pub npkg_digest: String,
    pub npkg_text_manifest_digest: String,
    pub lms_hss_signature_digest: String,
    pub early_cutoff_reused_npkg: bool,
    pub chain_link_digest: String,
}

/// Record and seal a [`NobleProofCommitChainLink`] verified against `store`.
// r[impl derive.noble.iroh_chain]
pub fn record_noble_proof_chain_link(
    input: NobleProofChainLinkInput,
    store: &LeanexportChunkStore,
) -> Result<NobleProofCommitChainLink, NobleProofChainError> {
    let mut link = NobleProofCommitChainLink {
        schema_version: NOBLE_PROOF_CHAIN_SCHEMA.to_owned(),
        drv_id: input.drv_id,
        verified_tree_id: input.verified_tree_id,
        vermilion_tactic_digest: input.vermilion_tactic_digest,
        triple_kernel: input.triple_kernel,
        leanexport_manifest: input.leanexport_manifest,
        npkg_digest: input.npkg_digest,
        npkg_text_manifest_digest: input.npkg_text_manifest_digest,
        lms_hss_signature_digest: input.lms_hss_signature_digest,
        early_cutoff_reused_npkg: input.early_cutoff_reused_npkg,
        chain_link_digest: String::new(),
    };
    validate_link_body(&link, store)?;
    link.chain_link_digest = compute_chain_link_digest(&link)?;
    Ok(link)
}

/// Verify a sealed [`NobleProofCommitChainLink`] fail-closed against `store`.
// r[impl derive.noble.iroh_chain]
pub fn verify_noble_proof_chain_link(
    link: &NobleProofCommitChainLink,
    store: &LeanexportChunkStore,
) -> Result<Vec<u8>, NobleProofChainError> {
    let reassembled = validate_link_body(link, store)?;
    validate_digest(&link.chain_link_digest, "chain_link_digest")?;
    let expected = compute_chain_link_digest(link)?;
    if expected != link.chain_link_digest {
        return Err(NobleProofChainError::ChainLinkDigestMismatch {
            expected,
            actual: link.chain_link_digest.clone(),
        });
    }
    Ok(reassembled)
}

/// Verify floating `.npkg` early-cutoff reuse between a prior signed proof link
/// and a subsequent proof-only refactor commit.
// r[impl derive.noble.floating_npkg_cutoff]
pub fn verify_floating_npkg_early_cutoff(
    prior: &NobleProofCommitChainLink,
    next: &NobleProofCommitChainLink,
) -> Result<bool, NobleProofChainError> {
    validate_digest(
        &prior.npkg_text_manifest_digest,
        "prior.npkg_text_manifest_digest",
    )?;
    validate_digest(
        &next.npkg_text_manifest_digest,
        "next.npkg_text_manifest_digest",
    )?;
    let text_manifest_matched = prior.npkg_text_manifest_digest == next.npkg_text_manifest_digest;
    if next.early_cutoff_reused_npkg {
        if !text_manifest_matched {
            return Err(NobleProofChainError::EarlyCutoffViolation {
                detail: "early_cutoff_reused_npkg=true while BLAKE3(.text + manifest) changed"
                    .to_owned(),
            });
        }
        if next.npkg_digest != prior.npkg_digest
            || next.lms_hss_signature_digest != prior.lms_hss_signature_digest
        {
            return Err(NobleProofChainError::EarlyCutoffViolation {
                detail: "early cutoff claimed without reusing prior .npkg and LMS/HSS signature"
                    .to_owned(),
            });
        }
        return Ok(true);
    }
    Ok(false)
}

fn validate_link_body(
    link: &NobleProofCommitChainLink,
    store: &LeanexportChunkStore,
) -> Result<Vec<u8>, NobleProofChainError> {
    if link.schema_version != NOBLE_PROOF_CHAIN_SCHEMA {
        return Err(NobleProofChainError::InvalidSchemaVersion {
            actual: link.schema_version.clone(),
        });
    }
    validate_digest(&link.drv_id, "drv_id")?;
    validate_digest(&link.verified_tree_id, "verified_tree_id")?;
    validate_digest(&link.vermilion_tactic_digest, "vermilion_tactic_digest")?;
    validate_digest(&link.npkg_digest, "npkg_digest")?;
    validate_digest(&link.npkg_text_manifest_digest, "npkg_text_manifest_digest")?;
    validate_digest(&link.lms_hss_signature_digest, "lms_hss_signature_digest")?;
    link.triple_kernel.validate()?;

    // Preserve Noble's Scope Card invariant: package authentication and theorem
    // replay remain explicitly linked yet never conflated.
    if link.npkg_digest == link.triple_kernel.attestation_digest {
        return Err(NobleProofChainError::ConflatedAuthAndReplayDigest {
            field: "npkg_digest".to_owned(),
        });
    }
    if link.lms_hss_signature_digest == link.triple_kernel.attestation_digest {
        return Err(NobleProofChainError::ConflatedAuthAndReplayDigest {
            field: "lms_hss_signature_digest".to_owned(),
        });
    }

    reassemble_leanexport_verified(&link.leanexport_manifest, store)
}

fn compute_chain_link_digest(
    link: &NobleProofCommitChainLink,
) -> Result<String, NobleProofChainError> {
    let mut framed = Vec::new();
    for (label, value) in [
        ("domain", NOBLE_PROOF_CHAIN_LINK_DOMAIN),
        ("schema_version", link.schema_version.as_str()),
        ("drv_id", link.drv_id.as_str()),
        ("verified_tree_id", link.verified_tree_id.as_str()),
        (
            "vermilion_tactic_digest",
            link.vermilion_tactic_digest.as_str(),
        ),
        (
            "triple_kernel_attestation_digest",
            link.triple_kernel.attestation_digest.as_str(),
        ),
        (
            "leanexport_root_digest",
            link.leanexport_manifest.root_digest.as_str(),
        ),
        ("npkg_digest", link.npkg_digest.as_str()),
        (
            "npkg_text_manifest_digest",
            link.npkg_text_manifest_digest.as_str(),
        ),
        (
            "lms_hss_signature_digest",
            link.lms_hss_signature_digest.as_str(),
        ),
    ] {
        push_framed_bytes(&mut framed, value.as_bytes(), label)
            .map_err(|_| NobleProofChainError::EncodingFailed)?;
    }
    let flags = [u8::from(link.early_cutoff_reused_npkg)];
    push_framed_bytes(&mut framed, &flags, "early_cutoff_reused_npkg")
        .map_err(|_| NobleProofChainError::EncodingFailed)?;
    Ok(blake3::hash(&framed).to_hex().to_string())
}

fn validate_digest(value: &str, field: &'static str) -> Result<(), NobleProofChainError> {
    if !is_canonical_blake3_hex(value) {
        return Err(NobleProofChainError::InvalidDigest {
            field: field.to_owned(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex64(ch: char) -> String {
        std::iter::repeat_n(ch, BLAKE3_HEX_LEN).collect()
    }

    fn passing_triple_kernel(tag: char) -> TripleKernelAttestation {
        TripleKernelAttestation {
            verus_passed: true,
            nanoda_passed: true,
            con_ron_passed: true,
            leanchecker_paranoid_passed: true,
            offline_sandbox: true,
            sorry_count: 0,
            attestation_digest: hex64(tag),
        }
    }

    // r[verify derive.noble.iroh_chain]
    // r[verify derive.noble.floating_npkg_cutoff]
    #[test]
    fn newline_aligned_leanexport_dedup_links_to_drv_id_and_reuses_unchanged_npkg() {
        let mut store = LeanexportChunkStore::new();
        let shared_prelude = b"#N 1 Nat\n#N 2 Nat.zero\n#N 3 Nat.succ\n";
        let theorem_v1 = b"#DEF 10 proof_v1 1 2 3\n#END 10\n";
        let theorem_v2 = b"#DEF 11 proof_v2_refactored 1 2 3\n#END 11\n";

        let mut stream_v1 = Vec::new();
        stream_v1.extend_from_slice(shared_prelude);
        stream_v1.extend_from_slice(theorem_v1);

        let mut stream_v2 = Vec::new();
        stream_v2.extend_from_slice(shared_prelude);
        stream_v2.extend_from_slice(theorem_v2);

        // Max chunk size 48 bytes puts shared_prelude (39B) in chunk 0 and theorem in chunk 1.
        let manifest_v1 = chunk_leanexport_newline_aligned(&stream_v1, 48, &mut store)
            .unwrap_or_else(|e| unreachable!("{e}"));
        assert_eq!(manifest_v1.chunk_digests.len(), 2);
        assert_eq!(manifest_v1.reused_chunks, 0);

        let manifest_v2 = chunk_leanexport_newline_aligned(&stream_v2, 48, &mut store)
            .unwrap_or_else(|e| unreachable!("{e}"));
        assert_eq!(manifest_v2.chunk_digests.len(), 2);
        // Shared prelude chunk is deduplicated across commits!
        assert_eq!(manifest_v2.reused_chunks, 1);
        assert_eq!(
            manifest_v2.saved_bytes,
            u64::try_from(shared_prelude.len()).unwrap_or(0)
        );
        assert_eq!(
            manifest_v1.chunk_digests.first(),
            manifest_v2.chunk_digests.first()
        );
        assert_eq!(store.unique_chunk_count(), 3);

        let link_v1 = record_noble_proof_chain_link(
            NobleProofChainLinkInput {
                drv_id: hex64('1'),
                verified_tree_id: hex64('2'),
                vermilion_tactic_digest: hex64('3'),
                triple_kernel: passing_triple_kernel('4'),
                leanexport_manifest: manifest_v1,
                npkg_digest: hex64('5'),
                npkg_text_manifest_digest: hex64('6'),
                lms_hss_signature_digest: hex64('7'),
                early_cutoff_reused_npkg: false,
            },
            &store,
        )
        .unwrap_or_else(|e| unreachable!("{e}"));

        // Proof-only refactor keeps identical BLAKE3(.text + manifest) -> reuses .npkg + LMS/HSS.
        let link_v2 = record_noble_proof_chain_link(
            NobleProofChainLinkInput {
                drv_id: hex64('a'),
                verified_tree_id: hex64('b'),
                vermilion_tactic_digest: hex64('c'),
                triple_kernel: passing_triple_kernel('d'),
                leanexport_manifest: manifest_v2,
                npkg_digest: hex64('5'),
                npkg_text_manifest_digest: hex64('6'),
                lms_hss_signature_digest: hex64('7'),
                early_cutoff_reused_npkg: true,
            },
            &store,
        )
        .unwrap_or_else(|e| unreachable!("{e}"));

        let reassembled_v1 =
            verify_noble_proof_chain_link(&link_v1, &store).unwrap_or_else(|e| unreachable!("{e}"));
        let reassembled_v2 =
            verify_noble_proof_chain_link(&link_v2, &store).unwrap_or_else(|e| unreachable!("{e}"));
        assert_eq!(reassembled_v1, stream_v1);
        assert_eq!(reassembled_v2, stream_v2);
        assert_eq!(
            verify_floating_npkg_early_cutoff(&link_v1, &link_v2),
            Ok(true)
        );
    }

    // r[verify derive.noble.iroh_chain]
    // r[verify derive.noble.proof_commit]
    // r[verify derive.noble.unrepresentable_broken]
    #[test]
    fn tamper_missing_chunk_kernel_rejection_and_conflated_digests_fail_closed() {
        let mut store = LeanexportChunkStore::new();
        let stream = b"#N 1 Nat\n#N 2 Bool\n#DEF 3 thm 1 2\n";
        let manifest = chunk_leanexport_newline_aligned(stream, 24, &mut store)
            .unwrap_or_else(|e| unreachable!("{e}"));

        let valid_link = record_noble_proof_chain_link(
            NobleProofChainLinkInput {
                drv_id: hex64('1'),
                verified_tree_id: hex64('2'),
                vermilion_tactic_digest: hex64('3'),
                triple_kernel: passing_triple_kernel('4'),
                leanexport_manifest: manifest.clone(),
                npkg_digest: hex64('5'),
                npkg_text_manifest_digest: hex64('6'),
                lms_hss_signature_digest: hex64('7'),
                early_cutoff_reused_npkg: false,
            },
            &store,
        )
        .unwrap_or_else(|e| unreachable!("{e}"));

        // 1. Tampering with drv_id fails closed with ChainLinkDigestMismatch.
        let mut tampered_drv = valid_link.clone();
        tampered_drv.drv_id = hex64('f');
        assert!(matches!(
            verify_noble_proof_chain_link(&tampered_drv, &store),
            Err(NobleProofChainError::ChainLinkDigestMismatch { .. })
        ));

        // 2. Tampering with chunk bytes in iroh store fails closed with ChunkDigestMismatch.
        let mut tampered_store = store.clone();
        let first_chunk = valid_link
            .leanexport_manifest
            .chunk_digests
            .first()
            .cloned()
            .unwrap_or_else(|| unreachable!());
        tampered_store.overwrite_chunk_for_test(&first_chunk, b"#N 1 Tampered\n".to_vec());
        assert!(matches!(
            verify_noble_proof_chain_link(&valid_link, &tampered_store),
            Err(NobleProofChainError::ChunkDigestMismatch { .. })
        ));

        // 3. Missing chunk in iroh store fails closed.
        let mut missing_store = store.clone();
        missing_store.remove_chunk_for_test(&first_chunk);
        assert!(matches!(
            verify_noble_proof_chain_link(&valid_link, &missing_store),
            Err(NobleProofChainError::MissingLeanexportChunk { .. })
        ));

        // 4. Sorry / failed kernel / non-offline sandbox fail closed.
        let mut sorry_kernel = passing_triple_kernel('4');
        sorry_kernel.sorry_count = 1;
        assert!(matches!(
            record_noble_proof_chain_link(
                NobleProofChainLinkInput {
                    drv_id: hex64('1'),
                    verified_tree_id: hex64('2'),
                    vermilion_tactic_digest: hex64('3'),
                    triple_kernel: sorry_kernel,
                    leanexport_manifest: manifest.clone(),
                    npkg_digest: hex64('5'),
                    npkg_text_manifest_digest: hex64('6'),
                    lms_hss_signature_digest: hex64('7'),
                    early_cutoff_reused_npkg: false,
                },
                &store,
            ),
            Err(NobleProofChainError::TripleKernelRejected { .. })
        ));

        let mut failed_con_ron = passing_triple_kernel('4');
        failed_con_ron.con_ron_passed = false;
        assert!(matches!(
            failed_con_ron.validate(),
            Err(NobleProofChainError::TripleKernelRejected { .. })
        ));

        // 5. Conflating LMS/HSS package auth with theorem replay digest fails closed.
        assert!(matches!(
            record_noble_proof_chain_link(
                NobleProofChainLinkInput {
                    drv_id: hex64('1'),
                    verified_tree_id: hex64('2'),
                    vermilion_tactic_digest: hex64('3'),
                    triple_kernel: passing_triple_kernel('4'),
                    leanexport_manifest: manifest,
                    npkg_digest: hex64('5'),
                    npkg_text_manifest_digest: hex64('6'),
                    lms_hss_signature_digest: hex64('4'),
                    early_cutoff_reused_npkg: false,
                },
                &store,
            ),
            Err(NobleProofChainError::ConflatedAuthAndReplayDigest { .. })
        ));

        // 6. Claiming early cutoff when .text + manifest changed fails closed.
        let mut bad_cutoff = valid_link.clone();
        bad_cutoff.npkg_text_manifest_digest = hex64('e');
        bad_cutoff.early_cutoff_reused_npkg = true;
        assert!(matches!(
            verify_floating_npkg_early_cutoff(&valid_link, &bad_cutoff),
            Err(NobleProofChainError::EarlyCutoffViolation { .. })
        ));

        // 7. Single line exceeding max_chunk_bytes fails closed instead of mid-line splitting.
        let mut oversized_store = LeanexportChunkStore::new();
        assert!(matches!(
            chunk_leanexport_newline_aligned(
                b"#DEF oversized_line_without_break\n",
                10,
                &mut oversized_store
            ),
            Err(NobleProofChainError::LineExceedsMaxChunkBytes { .. })
        ));
    }
}
