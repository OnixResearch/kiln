//! Pure dual-host bit-for-bit reproducibility verifier for Mantle builds.
//!
//! Verifies that at least two distinct fleet hosts produced identical BLAKE3
//! output digests and NAR SHA-256 hashes for the exact same candidate and
//! derivation identity.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use ed25519_dalek::Signer as _;
use kiln_types::ContentId;
use serde::{Deserialize, Serialize};

/// Maximum number of host attestations evaluated in one reproducibility proof.
pub const MAX_REPRODUCIBILITY_ATTESTATIONS: usize = 64;

const CANONICAL_HEX64_LEN: usize = 64;
const PROVENANCE_CHAIN_DOMAIN: &str = "kiln.mantle.reproducibility-chain.v1";
const REPRODUCIBILITY_PROOF_DOMAIN: &str = "kiln.mantle.reproducibility-proof.v1";

/// Single host's build attestation for a Mantle candidate/derivation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostBuildAttestation {
    pub host_id: String,
    pub candidate_identity: ContentId,
    pub derivation_identity: ContentId,
    /// Canonical 64-char lowercase hex BLAKE3 digest of the realized output.
    pub output_blake3: String,
    /// Canonical 64-char lowercase hex SHA-256 digest of the output NAR.
    pub nar_sha256: String,
    pub receipt_identity: ContentId,
    pub store_prefix: String,
}

/// Closed-world verdict of a dual-host reproducibility verification.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReproducibilityVerdict {
    VerifiedBitForBit,
    EquivocationDetected,
    SingleHostOnly,
    SameHostRejected,
    InvalidDigest,
}

impl ReproducibilityVerdict {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::VerifiedBitForBit => "verified_bit_for_bit",
            Self::EquivocationDetected => "equivocation_detected",
            Self::SingleHostOnly => "single_host_only",
            Self::SameHostRejected => "same_host_rejected",
            Self::InvalidDigest => "invalid_digest",
        }
    }
}

/// Deterministic provenance chain summary aggregated across attestations.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProvenanceChainSummary {
    pub candidate_identity: ContentId,
    pub derivation_identity: ContentId,
    pub distinct_hosts: Vec<String>,
    pub attestation_count: usize,
    pub agreed_output_blake3: Option<String>,
    pub agreed_nar_sha256: Option<String>,
    pub receipt_identities: Vec<ContentId>,
    pub chain_digest: ContentId,
}

/// Typed bound error for [`DualHostReproducibilityProof::verify`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReproducibilityError {
    TooManyAttestations { count: usize, max: usize },
}

impl fmt::Display for ReproducibilityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooManyAttestations { count, max } => {
                write!(f, "attestation count {count} exceeds bound {max}")
            }
        }
    }
}

impl std::error::Error for ReproducibilityError {}

/// Dual-host reproducibility proof tying a [`ReproducibilityVerdict`] to its
/// canonical [`ProvenanceChainSummary`] and BLAKE3 `proof_digest`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DualHostReproducibilityProof {
    pub verdict: ReproducibilityVerdict,
    pub summary: ProvenanceChainSummary,
    pub proof_digest: ContentId,
    pub detail: Option<String>,
}

impl DualHostReproducibilityProof {
    /// Verifies that `attestations` contain at least two distinct fleet hosts
    /// producing identical BLAKE3 output and NAR SHA-256 digests for
    /// `(expected_candidate, expected_derivation)`.
    ///
    /// Order-independent: permuting `attestations` produces the exact same
    /// verdict, `ProvenanceChainSummary`, and `proof_digest`.
    pub fn verify(
        expected_candidate: &ContentId,
        expected_derivation: &ContentId,
        attestations: &[HostBuildAttestation],
    ) -> Result<Self, ReproducibilityError> {
        if attestations.len() > MAX_REPRODUCIBILITY_ATTESTATIONS {
            return Err(ReproducibilityError::TooManyAttestations {
                count: attestations.len(),
                max: MAX_REPRODUCIBILITY_ATTESTATIONS,
            });
        }

        let distinct_host_set: BTreeSet<String> = attestations
            .iter()
            .filter(|att| !att.host_id.trim().is_empty())
            .map(|att| att.host_id.clone())
            .collect();
        let distinct_hosts: Vec<String> = distinct_host_set.into_iter().collect();

        let receipt_set: BTreeSet<ContentId> = attestations
            .iter()
            .map(|att| att.receipt_identity.clone())
            .collect();
        let receipt_identities: Vec<ContentId> = receipt_set.into_iter().collect();

        let (verdict, agreed_output_blake3, agreed_nar_sha256, detail) = evaluate_verdict(
            expected_candidate,
            expected_derivation,
            attestations,
            &distinct_hosts,
        );

        let chain_digest = compute_chain_digest(
            expected_candidate,
            expected_derivation,
            &distinct_hosts,
            attestations.len(),
            agreed_output_blake3.as_deref(),
            agreed_nar_sha256.as_deref(),
            &receipt_identities,
        );

        let summary = ProvenanceChainSummary {
            candidate_identity: expected_candidate.clone(),
            derivation_identity: expected_derivation.clone(),
            distinct_hosts,
            attestation_count: attestations.len(),
            agreed_output_blake3,
            agreed_nar_sha256,
            receipt_identities,
            chain_digest,
        };

        let proof_digest = compute_proof_digest(verdict, &summary.chain_digest);

        Ok(Self {
            verdict,
            summary,
            proof_digest,
            detail,
        })
    }

    #[must_use]
    pub const fn is_verified(&self) -> bool {
        matches!(self.verdict, ReproducibilityVerdict::VerifiedBitForBit)
    }
}

fn evaluate_verdict(
    expected_candidate: &ContentId,
    expected_derivation: &ContentId,
    attestations: &[HostBuildAttestation],
    distinct_hosts: &[String],
) -> (
    ReproducibilityVerdict,
    Option<String>,
    Option<String>,
    Option<String>,
) {
    for att in attestations {
        if att.host_id.trim().is_empty() || att.host_id != att.host_id.trim() {
            return (
                ReproducibilityVerdict::InvalidDigest,
                None,
                None,
                Some("attestation contains empty or untrimmed host_id".to_owned()),
            );
        }
        if att.store_prefix.trim().is_empty() {
            return (
                ReproducibilityVerdict::InvalidDigest,
                None,
                None,
                Some(format!(
                    "host `{}` reported empty store_prefix",
                    att.host_id
                )),
            );
        }
        if !is_canonical_hex64(&att.output_blake3) {
            return (
                ReproducibilityVerdict::InvalidDigest,
                None,
                None,
                Some(format!(
                    "host `{}` reported malformed output_blake3 digest",
                    att.host_id
                )),
            );
        }
        if !is_canonical_hex64(&att.nar_sha256) {
            return (
                ReproducibilityVerdict::InvalidDigest,
                None,
                None,
                Some(format!(
                    "host `{}` reported malformed nar_sha256 digest",
                    att.host_id
                )),
            );
        }
        if &att.candidate_identity != expected_candidate {
            return (
                ReproducibilityVerdict::InvalidDigest,
                None,
                None,
                Some(format!(
                    "host `{}` candidate_identity does not match expected candidate",
                    att.host_id
                )),
            );
        }
        if &att.derivation_identity != expected_derivation {
            return (
                ReproducibilityVerdict::InvalidDigest,
                None,
                None,
                Some(format!(
                    "host `{}` derivation_identity does not match expected derivation",
                    att.host_id
                )),
            );
        }
    }

    let Some(first) = attestations.first() else {
        return (
            ReproducibilityVerdict::SingleHostOnly,
            None,
            None,
            Some("no host attestations provided".to_owned()),
        );
    };

    if attestations.len() == 1 {
        return (
            ReproducibilityVerdict::SingleHostOnly,
            None,
            None,
            Some(format!(
                "only one attestation from host `{}` is available",
                first.host_id
            )),
        );
    }

    if distinct_hosts.len() < 2 {
        return (
            ReproducibilityVerdict::SameHostRejected,
            None,
            None,
            Some(format!(
                "all {} attestations originated from the same host `{}`",
                attestations.len(),
                first.host_id
            )),
        );
    }

    let mut distinct_blake3: BTreeSet<&str> = BTreeSet::new();
    let mut distinct_nar: BTreeSet<&str> = BTreeSet::new();
    for att in attestations {
        distinct_blake3.insert(att.output_blake3.as_str());
        distinct_nar.insert(att.nar_sha256.as_str());
    }

    if distinct_blake3.len() > 1 || distinct_nar.len() > 1 {
        return (
            ReproducibilityVerdict::EquivocationDetected,
            None,
            None,
            Some(format!(
                "divergent digests across {} distinct hosts: {} output_blake3 values, {} nar_sha256 values",
                distinct_hosts.len(),
                distinct_blake3.len(),
                distinct_nar.len()
            )),
        );
    }

    (
        ReproducibilityVerdict::VerifiedBitForBit,
        Some(first.output_blake3.clone()),
        Some(first.nar_sha256.clone()),
        None,
    )
}

fn is_canonical_hex64(value: &str) -> bool {
    value.len() == CANONICAL_HEX64_LEN
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn update_str(hasher: &mut blake3::Hasher, value: &str) {
    hasher.update(&(value.len() as u64).to_le_bytes());
    hasher.update(value.as_bytes());
}

fn update_opt_str(hasher: &mut blake3::Hasher, value: Option<&str>) {
    match value {
        Some(text) => {
            hasher.update(&[1]);
            update_str(hasher, text);
        }
        None => {
            hasher.update(&[0]);
        }
    }
}

fn compute_chain_digest(
    candidate_identity: &ContentId,
    derivation_identity: &ContentId,
    distinct_hosts: &[String],
    attestation_count: usize,
    agreed_output_blake3: Option<&str>,
    agreed_nar_sha256: Option<&str>,
    receipt_identities: &[ContentId],
) -> ContentId {
    let mut hasher = blake3::Hasher::new();
    hasher.update(PROVENANCE_CHAIN_DOMAIN.as_bytes());
    hasher.update(&[0]);
    update_str(&mut hasher, candidate_identity.as_str());
    update_str(&mut hasher, derivation_identity.as_str());
    hasher.update(&(attestation_count as u64).to_le_bytes());
    hasher.update(&(distinct_hosts.len() as u64).to_le_bytes());
    for host in distinct_hosts {
        update_str(&mut hasher, host);
    }
    update_opt_str(&mut hasher, agreed_output_blake3);
    update_opt_str(&mut hasher, agreed_nar_sha256);
    hasher.update(&(receipt_identities.len() as u64).to_le_bytes());
    for receipt in receipt_identities {
        update_str(&mut hasher, receipt.as_str());
    }
    let hex = hasher.finalize().to_hex().to_string();
    ContentId::from_blake3_hex(hex).unwrap_or_else(|_| candidate_identity.clone())
}

fn compute_proof_digest(verdict: ReproducibilityVerdict, chain_digest: &ContentId) -> ContentId {
    let mut hasher = blake3::Hasher::new();
    hasher.update(REPRODUCIBILITY_PROOF_DOMAIN.as_bytes());
    hasher.update(&[0]);
    update_str(&mut hasher, verdict.as_str());
    update_str(&mut hasher, chain_digest.as_str());
    let hex = hasher.finalize().to_hex().to_string();
    ContentId::from_blake3_hex(hex).unwrap_or_else(|_| chain_digest.clone())
}

// ============================================================================
// Mantle Ed25519 Multi-Builder Quorum Receipt Bridge
// ============================================================================
//
// Matches Mantle's canonical wire schema and signing / digest algorithms in
// `crunch-rust-cache-core/src/quorum.rs` byte-for-byte so receipts emitted by
// `mantle-rust-cache-quorum` verify verbatim inside Kiln.

/// Schema identifier for signed Mantle per-builder Rust build attestations.
pub const MANTLE_BUILDER_ATTESTATION_SCHEMA: &str = "mantle.rust-builder-attestation.v1";

/// Schema identifier for canonical Mantle multi-builder quorum promotion receipts.
pub const MANTLE_QUORUM_RECEIPT_SCHEMA: &str = "mantle.rust-quorum-promotion-receipt.v1";

/// Domain separation prefix for canonical Ed25519 attestation signatures.
pub const MANTLE_ATTESTATION_SIGNATURE_DOMAIN: &[u8] = b"mantle.rust-builder-attestation.sig.v1";

/// Domain separation prefix for canonical order-independent BLAKE3 receipt digests.
pub const MANTLE_QUORUM_RECEIPT_DOMAIN: &[u8] = b"mantle.rust-quorum-promotion-receipt.v1";

/// Minimum number of distinct trusted builders required for a valid Mantle quorum policy.
pub const MIN_MANTLE_QUORUM_BUILDERS: usize = 2;

/// Maximum number of distinct trusted builders permitted in a Mantle quorum policy.
pub const MAX_MANTLE_QUORUM_BUILDERS: usize = 16;

/// Maximum number of signed builder attestations evaluated in a single Mantle quorum check.
pub const MAX_MANTLE_ATTESTATIONS: usize = 32;

/// Maximum byte length of builder IDs, key IDs, and host architecture labels.
pub const MAX_MANTLE_QUORUM_IDENTIFIER_BYTES: usize = 128;

/// Raw Ed25519 public key byte width.
pub const ED25519_PUBLIC_KEY_BYTES: usize = 32;

/// Raw Ed25519 detached signature byte width.
pub const ED25519_SIGNATURE_BYTES: usize = 64;

/// Lowercase hexadecimal length of an Ed25519 public key.
pub const ED25519_PUBLIC_KEY_HEX_CHARS: usize = 64;

/// Lowercase hexadecimal length of an Ed25519 signature.
pub const ED25519_SIGNATURE_HEX_CHARS: usize = 128;

const MANTLE_FIELD_SEPARATOR: u8 = 0;

/// Trusted Mantle builder identity and pinned Ed25519 verifying key.
///
/// Mirrors Mantle's `TrustedBuilderKey` canonical JSON schema verbatim.
#[derive(Clone, Debug, Eq, PartialEq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MantleTrustedBuilder {
    pub builder_id: String,
    pub key_id: String,
    pub public_key_hex: String,
}

/// Fail-closed multi-builder Mantle quorum verification policy.
///
/// Mirrors Mantle's `QuorumPromotionPolicy` canonical JSON schema verbatim.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MantleQuorumPolicy {
    pub min_distinct_builders: usize,
    pub trusted_builders: Vec<MantleTrustedBuilder>,
    pub require_abi_cutoff_digest: bool,
}

/// Canonical Mantle builder attestation payload bound to `output_tree_blake3`
/// and optional `abi_cutoff_digest_blake3`.
///
/// Mirrors Mantle's `BuilderAttestationPayload` canonical JSON schema verbatim.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MantleBuilderAttestationPayload {
    pub schema: String,
    pub action_digest_blake3: String,
    pub output_tree_blake3: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abi_cutoff_digest_blake3: Option<String>,
    pub builder_id: String,
    pub host_arch: String,
    pub rustc_version_digest: String,
}

/// Ed25519-signed Mantle builder attestation over canonical domain-separated bytes.
///
/// Mirrors Mantle's `SignedBuilderAttestation` canonical JSON schema verbatim.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MantleBuilderAttestation {
    pub payload: MantleBuilderAttestationPayload,
    pub signer_key_id: String,
    pub signature_hex: String,
}

/// Self-verifying canonical Mantle quorum promotion receipt emitted when
/// `>= required_builders` distinct trusted builders agree bit-for-bit.
///
/// Mirrors Mantle's `QuorumPromotionReceipt` canonical JSON schema verbatim.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MantleQuorumReceipt {
    pub schema: String,
    pub receipt_digest_blake3: String,
    pub action_digest_blake3: String,
    pub output_tree_blake3: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abi_cutoff_digest_blake3: Option<String>,
    pub attesting_builders: Vec<String>,
    pub attesting_key_ids: Vec<String>,
    pub required_builders: usize,
    pub host_arches: Vec<String>,
}

/// Structured fail-closed reason why Mantle quorum verification did not reach
/// [`ReproducibilityVerdict::VerifiedBitForBit`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MantleQuorumFailure {
    InvalidPolicy {
        detail: String,
    },
    UnsupportedSchema {
        field: String,
        expected: String,
        actual: String,
    },
    InvalidField {
        field: String,
        detail: String,
    },
    InvalidDigest {
        field: String,
        detail: String,
    },
    InvalidPublicKey {
        field: String,
    },
    UntrustedBuilder {
        builder_id: String,
    },
    MismatchedBuilderKey {
        builder_id: String,
        expected_key_id: String,
        actual_key_id: String,
    },
    InvalidSignature {
        builder_id: String,
        signer_key_id: String,
    },
    MissingRequiredAbiCutoffDigest {
        builder_id: String,
    },
    ActionDigestMismatch {
        builder_id: String,
        expected: String,
        actual: String,
    },
    TooManyAttestations {
        count: usize,
        max: usize,
    },
    DuplicateBuilder {
        builder_id: String,
    },
    DuplicatePublicKey {
        public_key_hex: String,
    },
    InsufficientQuorum {
        verified_count: usize,
        required_builders: usize,
    },
    EquivocationDetected {
        action_digest_blake3: String,
        expected_output_tree_blake3: String,
        conflicting_builder_id: String,
        conflicting_output_tree_blake3: String,
        abi_cutoff_diverged: bool,
    },
    ReceiptDigestMismatch {
        expected: String,
        actual: String,
    },
    ReceiptMismatch {
        detail: String,
    },
}

impl MantleQuorumFailure {
    /// Map this typed Mantle failure onto Kiln's closed-world
    /// [`ReproducibilityVerdict`] without breaking existing enum consumers.
    #[must_use]
    pub const fn to_verdict(&self) -> ReproducibilityVerdict {
        match self {
            Self::EquivocationDetected { .. } => ReproducibilityVerdict::EquivocationDetected,
            Self::DuplicateBuilder { .. } | Self::DuplicatePublicKey { .. } => {
                ReproducibilityVerdict::SameHostRejected
            }
            Self::InsufficientQuorum { .. } => ReproducibilityVerdict::SingleHostOnly,
            Self::InvalidPolicy { .. }
            | Self::UnsupportedSchema { .. }
            | Self::InvalidField { .. }
            | Self::InvalidDigest { .. }
            | Self::InvalidPublicKey { .. }
            | Self::UntrustedBuilder { .. }
            | Self::MismatchedBuilderKey { .. }
            | Self::InvalidSignature { .. }
            | Self::MissingRequiredAbiCutoffDigest { .. }
            | Self::ActionDigestMismatch { .. }
            | Self::TooManyAttestations { .. }
            | Self::ReceiptDigestMismatch { .. }
            | Self::ReceiptMismatch { .. } => ReproducibilityVerdict::InvalidDigest,
        }
    }
}

impl fmt::Display for MantleQuorumFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPolicy { detail } => write!(f, "invalid Mantle quorum policy: {detail}"),
            Self::UnsupportedSchema {
                field,
                expected,
                actual,
            } => write!(
                f,
                "unsupported schema on `{field}`: expected `{expected}`, got `{actual}`"
            ),
            Self::InvalidField { field, detail } => {
                write!(f, "invalid Mantle quorum field `{field}`: {detail}")
            }
            Self::InvalidDigest { field, detail } => {
                write!(f, "invalid hex digest on `{field}`: {detail}")
            }
            Self::InvalidPublicKey { field } => {
                write!(f, "invalid Ed25519 public key on `{field}`")
            }
            Self::UntrustedBuilder { builder_id } => {
                write!(f, "untrusted Mantle builder `{builder_id}`")
            }
            Self::MismatchedBuilderKey {
                builder_id,
                expected_key_id,
                actual_key_id,
            } => write!(
                f,
                "builder `{builder_id}` signed with key `{actual_key_id}` (expected `{expected_key_id}`)"
            ),
            Self::InvalidSignature {
                builder_id,
                signer_key_id,
            } => write!(
                f,
                "Ed25519 signature verification failed for builder `{builder_id}` (key `{signer_key_id}`)"
            ),
            Self::MissingRequiredAbiCutoffDigest { builder_id } => write!(
                f,
                "builder `{builder_id}` omitted required abi_cutoff_digest_blake3"
            ),
            Self::ActionDigestMismatch {
                builder_id,
                expected,
                actual,
            } => write!(
                f,
                "builder `{builder_id}` attested action `{actual}` (expected `{expected}`)"
            ),
            Self::TooManyAttestations { count, max } => {
                write!(f, "attestation count {count} exceeds bound {max}")
            }
            Self::DuplicateBuilder { builder_id } => {
                write!(f, "duplicate attestation from builder `{builder_id}`")
            }
            Self::DuplicatePublicKey { public_key_hex } => {
                write!(f, "duplicate attestation for public key `{public_key_hex}`")
            }
            Self::InsufficientQuorum {
                verified_count,
                required_builders,
            } => write!(
                f,
                "quorum not met: {verified_count} distinct verified builders < required {required_builders}"
            ),
            Self::EquivocationDetected {
                action_digest_blake3,
                expected_output_tree_blake3,
                conflicting_builder_id,
                conflicting_output_tree_blake3,
                abi_cutoff_diverged,
            } => write!(
                f,
                "reproducibility equivocation on action `{action_digest_blake3}`: builder `{conflicting_builder_id}` reported output `{conflicting_output_tree_blake3}` vs `{expected_output_tree_blake3}` (abi_cutoff_diverged={abi_cutoff_diverged})"
            ),
            Self::ReceiptDigestMismatch { expected, actual } => write!(
                f,
                "receipt_digest_blake3 mismatch: expected `{expected}`, got `{actual}`"
            ),
            Self::ReceiptMismatch { detail } => {
                write!(f, "receipt does not match verified attestations: {detail}")
            }
        }
    }
}

impl std::error::Error for MantleQuorumFailure {}

/// Result of verifying a Mantle Ed25519 multi-builder quorum receipt or
/// attestation set against a [`MantleQuorumPolicy`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MantleQuorumVerification {
    pub verdict: ReproducibilityVerdict,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<MantleQuorumFailure>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt_digest_blake3: Option<String>,
    pub action_digest_blake3: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agreed_output_tree_blake3: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agreed_abi_cutoff_digest_blake3: Option<String>,
    pub verified_builders: Vec<String>,
    pub verified_key_ids: Vec<String>,
    pub host_arches: Vec<String>,
    pub required_builders: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl MantleQuorumVerification {
    /// Returns `true` iff every Ed25519 signature, trust binding, digest
    /// agreement check, and `receipt_digest_blake3` seal passed with quorum met.
    #[must_use]
    pub const fn is_verified(&self) -> bool {
        matches!(self.verdict, ReproducibilityVerdict::VerifiedBitForBit) && self.failure.is_none()
    }

    fn failed(
        action_digest_blake3: String,
        required_builders: usize,
        failure: MantleQuorumFailure,
    ) -> Self {
        let verdict = failure.to_verdict();
        let detail = Some(failure.to_string());
        Self {
            verdict,
            failure: Some(failure),
            receipt_digest_blake3: None,
            action_digest_blake3,
            agreed_output_tree_blake3: None,
            agreed_abi_cutoff_digest_blake3: None,
            verified_builders: Vec::new(),
            verified_key_ids: Vec::new(),
            host_arches: Vec::new(),
            required_builders,
            detail,
        }
    }
}

/// Construct the exact canonical length-prefixed, domain-separated bytes signed
/// by Mantle builders (`mantle.rust-builder-attestation.sig.v1`).
#[must_use]
pub fn canonical_mantle_attestation_signing_bytes(
    payload: &MantleBuilderAttestationPayload,
    signer_key_id: &str,
) -> Vec<u8> {
    let mut message = Vec::with_capacity(512);
    message.extend_from_slice(MANTLE_ATTESTATION_SIGNATURE_DOMAIN);
    message.push(MANTLE_FIELD_SEPARATOR);
    push_tagged_str(&mut message, b"schema", &payload.schema);
    push_tagged_str(
        &mut message,
        b"action_digest_blake3",
        &payload.action_digest_blake3,
    );
    push_tagged_str(
        &mut message,
        b"output_tree_blake3",
        &payload.output_tree_blake3,
    );
    push_tagged_opt_str(
        &mut message,
        b"abi_cutoff_digest_blake3",
        payload.abi_cutoff_digest_blake3.as_deref(),
    );
    push_tagged_str(&mut message, b"builder_id", &payload.builder_id);
    push_tagged_str(&mut message, b"host_arch", &payload.host_arch);
    push_tagged_str(
        &mut message,
        b"rustc_version_digest",
        &payload.rustc_version_digest,
    );
    push_tagged_str(&mut message, b"signer_key_id", signer_key_id);
    message
}

/// Sign a [`MantleBuilderAttestationPayload`] using an Ed25519 signing key over
/// Mantle's exact canonical signing payload.
///
/// # Errors
/// Returns [`MantleQuorumFailure`] if payload fields or `signer_key_id` fail
/// strict validation.
pub fn sign_mantle_builder_attestation(
    payload: MantleBuilderAttestationPayload,
    signer_key_id: String,
    signing_key: &ed25519_dalek::SigningKey,
) -> Result<MantleBuilderAttestation, MantleQuorumFailure> {
    validate_mantle_attestation_payload(&payload)?;
    validate_mantle_key_id(&signer_key_id, "signer_key_id")?;

    let message = canonical_mantle_attestation_signing_bytes(&payload, &signer_key_id);
    let signature = signing_key.sign(&message);
    let signature_hex = encode_lower_hex(&signature.to_bytes());
    Ok(MantleBuilderAttestation {
        payload,
        signer_key_id,
        signature_hex,
    })
}

/// Recompute the canonical order-independent domain-separated BLAKE3 hex digest
/// for a [`MantleQuorumReceipt`], matching Mantle's `compute_quorum_receipt_digest`
/// byte-for-byte.
///
/// # Errors
/// Returns [`MantleQuorumFailure`] if any receipt field violates schema, bounds,
/// canonical hex, or strict sorting invariants.
pub fn compute_mantle_quorum_receipt_digest(
    receipt: &MantleQuorumReceipt,
) -> Result<String, MantleQuorumFailure> {
    validate_mantle_receipt_fields(receipt)?;

    let mut hasher = blake3::Hasher::new();
    hasher.update(MANTLE_QUORUM_RECEIPT_DOMAIN);
    hasher.update(&[MANTLE_FIELD_SEPARATOR]);
    hash_tagged_str(&mut hasher, b"schema", &receipt.schema);
    hash_tagged_str(
        &mut hasher,
        b"action_digest_blake3",
        &receipt.action_digest_blake3,
    );
    hash_tagged_str(
        &mut hasher,
        b"output_tree_blake3",
        &receipt.output_tree_blake3,
    );
    hash_tagged_opt_str(
        &mut hasher,
        b"abi_cutoff_digest_blake3",
        receipt.abi_cutoff_digest_blake3.as_deref(),
    );
    hash_tagged_u64(
        &mut hasher,
        b"required_builders",
        u64::try_from(receipt.required_builders).unwrap_or(u64::MAX),
    );
    hash_tagged_str_slice(
        &mut hasher,
        b"attesting_builders",
        &receipt.attesting_builders,
    );
    hash_tagged_str_slice(
        &mut hasher,
        b"attesting_key_ids",
        &receipt.attesting_key_ids,
    );
    hash_tagged_str_slice(&mut hasher, b"host_arches", &receipt.host_arches);

    Ok(hasher.finalize().to_hex().to_string())
}

/// Evaluate a slice of signed [`MantleBuilderAttestation`] values against
/// `policy` for `expected_action_digest`, enforcing strict Ed25519 signature
/// verification (`VerifyingKey::verify_strict`), distinct trusted builders and
/// keys, bit-for-bit output and optional ABI cutoff agreement, and canonical
/// order-independent `receipt_digest_blake3` synthesis.
#[must_use]
pub fn evaluate_mantle_quorum_attestations(
    policy: &MantleQuorumPolicy,
    expected_action_digest: &str,
    attestations: &[MantleBuilderAttestation],
) -> (MantleQuorumVerification, Option<MantleQuorumReceipt>) {
    match evaluate_mantle_quorum_inner(policy, expected_action_digest, attestations) {
        Ok(receipt) => {
            let verification = MantleQuorumVerification {
                verdict: ReproducibilityVerdict::VerifiedBitForBit,
                failure: None,
                receipt_digest_blake3: Some(receipt.receipt_digest_blake3.clone()),
                action_digest_blake3: receipt.action_digest_blake3.clone(),
                agreed_output_tree_blake3: Some(receipt.output_tree_blake3.clone()),
                agreed_abi_cutoff_digest_blake3: receipt.abi_cutoff_digest_blake3.clone(),
                verified_builders: receipt.attesting_builders.clone(),
                verified_key_ids: receipt.attesting_key_ids.clone(),
                host_arches: receipt.host_arches.clone(),
                required_builders: receipt.required_builders,
                detail: None,
            };
            (verification, Some(receipt))
        }
        Err(failure) => (
            MantleQuorumVerification::failed(
                expected_action_digest.to_owned(),
                policy.min_distinct_builders,
                failure,
            ),
            None,
        ),
    }
}

/// Strictly verify a [`MantleQuorumReceipt`] against `policy` and its backing
/// signed [`MantleBuilderAttestation`] slice using
/// [`ed25519_dalek::VerifyingKey::verify_strict`].
///
/// Enforces:
/// 1. `policy.min_distinct_builders >= 2` and unique trusted `(builder_id, key_id, public_key_hex)`.
/// 2. Self-verifying `receipt.receipt_digest_blake3` matches recomputed order-independent BLAKE3.
/// 3. Every backing attestation strictly verifies under Ed25519 against the exact Mantle signing payload.
/// 4. No duplicate `builder_id` or duplicate `public_key_hex`, and zero untrusted builders.
/// 5. Bit-for-bit agreement on `output_tree_blake3` and optional `abi_cutoff_digest_blake3`.
/// 6. Exact structural match between `receipt` and the canonical receipt derived from `attestations`.
#[must_use]
pub fn verify_mantle_quorum_receipt(
    policy: &MantleQuorumPolicy,
    receipt: &MantleQuorumReceipt,
    attestations: &[MantleBuilderAttestation],
) -> MantleQuorumVerification {
    let action_digest = receipt.action_digest_blake3.clone();
    if let Err(failure) = validate_mantle_quorum_policy(policy) {
        return MantleQuorumVerification::failed(
            action_digest,
            policy.min_distinct_builders,
            failure,
        );
    }
    if let Err(failure) = validate_mantle_receipt_seal(receipt) {
        return MantleQuorumVerification::failed(
            action_digest,
            policy.min_distinct_builders,
            failure,
        );
    }
    if policy.require_abi_cutoff_digest && receipt.abi_cutoff_digest_blake3.is_none() {
        return MantleQuorumVerification::failed(
            action_digest,
            policy.min_distinct_builders,
            MantleQuorumFailure::MissingRequiredAbiCutoffDigest {
                builder_id: "receipt".to_owned(),
            },
        );
    }

    let (verification, recomputed) =
        evaluate_mantle_quorum_attestations(policy, &receipt.action_digest_blake3, attestations);
    let Some(recomputed_receipt) = recomputed else {
        return verification;
    };

    if recomputed_receipt != *receipt {
        return MantleQuorumVerification::failed(
            action_digest,
            policy.min_distinct_builders,
            MantleQuorumFailure::ReceiptMismatch {
                detail: "receipt does not match canonical verification of backing attestations"
                    .to_owned(),
            },
        );
    }

    verification
}

/// Bridge a verified [`MantleQuorumVerification`] into Kiln [`HostBuildAttestation`]
/// records that feed directly into [`DualHostReproducibilityProof::verify`].
///
/// # Errors
/// Fails closed if `verification` is not [`ReproducibilityVerdict::VerifiedBitForBit`],
/// if `nar_sha256` is not a canonical 64-char lowercase hex digest, or if
/// `store_prefix` is empty.
pub fn to_host_build_attestations(
    verification: &MantleQuorumVerification,
    candidate_identity: &ContentId,
    derivation_identity: &ContentId,
    nar_sha256: &str,
    store_prefix: &str,
) -> Result<Vec<HostBuildAttestation>, MantleQuorumFailure> {
    if !verification.is_verified() {
        return Err(verification.failure.clone().unwrap_or_else(|| {
            MantleQuorumFailure::ReceiptMismatch {
                detail: "cannot bridge unverified Mantle quorum result".to_owned(),
            }
        }));
    }
    if !is_canonical_hex64(nar_sha256) {
        return Err(MantleQuorumFailure::InvalidDigest {
            field: "nar_sha256".to_owned(),
            detail: "expected 64 lowercase hex characters".to_owned(),
        });
    }
    if store_prefix.trim().is_empty() {
        return Err(MantleQuorumFailure::InvalidField {
            field: "store_prefix".to_owned(),
            detail: "must not be empty".to_owned(),
        });
    }

    let Some(output_blake3) = verification.agreed_output_tree_blake3.as_deref() else {
        return Err(MantleQuorumFailure::ReceiptMismatch {
            detail: "verified Mantle quorum missing agreed_output_tree_blake3".to_owned(),
        });
    };
    let Some(receipt_digest_hex) = verification.receipt_digest_blake3.as_deref() else {
        return Err(MantleQuorumFailure::ReceiptMismatch {
            detail: "verified Mantle quorum missing receipt_digest_blake3".to_owned(),
        });
    };
    let receipt_identity =
        ContentId::from_blake3_hex(receipt_digest_hex.to_owned()).map_err(|_| {
            MantleQuorumFailure::InvalidDigest {
                field: "receipt_digest_blake3".to_owned(),
                detail: "not a canonical BLAKE3 content id".to_owned(),
            }
        })?;

    let mut bridged = Vec::with_capacity(verification.verified_builders.len());
    for builder_id in &verification.verified_builders {
        bridged.push(HostBuildAttestation {
            host_id: builder_id.clone(),
            candidate_identity: candidate_identity.clone(),
            derivation_identity: derivation_identity.clone(),
            output_blake3: output_blake3.to_owned(),
            nar_sha256: nar_sha256.to_owned(),
            receipt_identity: receipt_identity.clone(),
            store_prefix: store_prefix.to_owned(),
        });
    }
    Ok(bridged)
}

fn evaluate_mantle_quorum_inner(
    policy: &MantleQuorumPolicy,
    expected_action_digest: &str,
    attestations: &[MantleBuilderAttestation],
) -> Result<MantleQuorumReceipt, MantleQuorumFailure> {
    validate_mantle_quorum_policy(policy)?;
    validate_mantle_blake3_hex(expected_action_digest, "expected_action_digest")?;

    if attestations.is_empty() {
        return Err(MantleQuorumFailure::InsufficientQuorum {
            verified_count: 0,
            required_builders: policy.min_distinct_builders,
        });
    }
    if attestations.len() > MAX_MANTLE_ATTESTATIONS {
        return Err(MantleQuorumFailure::TooManyAttestations {
            count: attestations.len(),
            max: MAX_MANTLE_ATTESTATIONS,
        });
    }

    let mut consensus_output: Option<String> = None;
    let mut consensus_abi_cutoff: Option<Option<String>> = None;
    let mut distinct_builders: BTreeMap<String, String> = BTreeMap::new();
    let mut seen_public_keys: BTreeSet<String> = BTreeSet::new();
    let mut host_arches: BTreeSet<String> = BTreeSet::new();

    for attestation in attestations {
        let verified_pub_hex = verify_single_mantle_attestation(policy, attestation)?;
        if attestation.payload.action_digest_blake3 != expected_action_digest {
            return Err(MantleQuorumFailure::ActionDigestMismatch {
                builder_id: attestation.payload.builder_id.clone(),
                expected: expected_action_digest.to_owned(),
                actual: attestation.payload.action_digest_blake3.clone(),
            });
        }

        if distinct_builders.contains_key(&attestation.payload.builder_id) {
            return Err(MantleQuorumFailure::DuplicateBuilder {
                builder_id: attestation.payload.builder_id.clone(),
            });
        }
        if seen_public_keys.contains(&verified_pub_hex) {
            return Err(MantleQuorumFailure::DuplicatePublicKey {
                public_key_hex: verified_pub_hex,
            });
        }

        match (&consensus_output, &consensus_abi_cutoff) {
            (None, None) => {
                consensus_output = Some(attestation.payload.output_tree_blake3.clone());
                consensus_abi_cutoff = Some(attestation.payload.abi_cutoff_digest_blake3.clone());
            }
            (Some(expected_output), Some(expected_abi)) => {
                let output_diverged = attestation.payload.output_tree_blake3 != *expected_output;
                let abi_diverged = attestation.payload.abi_cutoff_digest_blake3 != *expected_abi;
                if output_diverged || abi_diverged {
                    return Err(MantleQuorumFailure::EquivocationDetected {
                        action_digest_blake3: expected_action_digest.to_owned(),
                        expected_output_tree_blake3: expected_output.clone(),
                        conflicting_builder_id: attestation.payload.builder_id.clone(),
                        conflicting_output_tree_blake3: attestation
                            .payload
                            .output_tree_blake3
                            .clone(),
                        abi_cutoff_diverged: abi_diverged,
                    });
                }
            }
            (Some(_), None) | (None, Some(_)) => {
                return Err(MantleQuorumFailure::ReceiptMismatch {
                    detail: "inconsistent internal consensus state".to_owned(),
                });
            }
        }

        distinct_builders.insert(
            attestation.payload.builder_id.clone(),
            attestation.signer_key_id.clone(),
        );
        seen_public_keys.insert(verified_pub_hex);
        host_arches.insert(attestation.payload.host_arch.clone());
    }

    if distinct_builders.len() < policy.min_distinct_builders {
        return Err(MantleQuorumFailure::InsufficientQuorum {
            verified_count: distinct_builders.len(),
            required_builders: policy.min_distinct_builders,
        });
    }

    let Some(output_tree_blake3) = consensus_output else {
        return Err(MantleQuorumFailure::InsufficientQuorum {
            verified_count: 0,
            required_builders: policy.min_distinct_builders,
        });
    };
    let Some(abi_cutoff_digest_blake3) = consensus_abi_cutoff else {
        return Err(MantleQuorumFailure::InsufficientQuorum {
            verified_count: 0,
            required_builders: policy.min_distinct_builders,
        });
    };

    let attesting_builders: Vec<String> = distinct_builders.keys().cloned().collect();
    let mut attesting_key_ids: Vec<String> = distinct_builders.into_values().collect();
    attesting_key_ids.sort();
    attesting_key_ids.dedup();
    let host_arches_vec: Vec<String> = host_arches.into_iter().collect();

    let mut receipt = MantleQuorumReceipt {
        schema: MANTLE_QUORUM_RECEIPT_SCHEMA.to_owned(),
        receipt_digest_blake3: String::new(),
        action_digest_blake3: expected_action_digest.to_owned(),
        output_tree_blake3,
        abi_cutoff_digest_blake3,
        attesting_builders,
        attesting_key_ids,
        required_builders: policy.min_distinct_builders,
        host_arches: host_arches_vec,
    };
    receipt.receipt_digest_blake3 = compute_mantle_quorum_receipt_digest(&receipt)?;
    validate_mantle_receipt_seal(&receipt)?;
    Ok(receipt)
}

fn verify_single_mantle_attestation(
    policy: &MantleQuorumPolicy,
    attestation: &MantleBuilderAttestation,
) -> Result<String, MantleQuorumFailure> {
    validate_mantle_attestation_payload(&attestation.payload)?;
    validate_mantle_key_id(&attestation.signer_key_id, "signer_key_id")?;
    let signature = parse_ed25519_signature(&attestation.signature_hex, "signature_hex")?;

    if policy.require_abi_cutoff_digest && attestation.payload.abi_cutoff_digest_blake3.is_none() {
        return Err(MantleQuorumFailure::MissingRequiredAbiCutoffDigest {
            builder_id: attestation.payload.builder_id.clone(),
        });
    }

    let Some(trusted) = policy
        .trusted_builders
        .iter()
        .find(|entry| entry.builder_id == attestation.payload.builder_id)
    else {
        return Err(MantleQuorumFailure::UntrustedBuilder {
            builder_id: attestation.payload.builder_id.clone(),
        });
    };

    if trusted.key_id != attestation.signer_key_id {
        return Err(MantleQuorumFailure::MismatchedBuilderKey {
            builder_id: attestation.payload.builder_id.clone(),
            expected_key_id: trusted.key_id.clone(),
            actual_key_id: attestation.signer_key_id.clone(),
        });
    }

    let verifying_key =
        parse_ed25519_verifying_key(&trusted.public_key_hex, "trusted_builders.public_key_hex")?;
    let message = canonical_mantle_attestation_signing_bytes(
        &attestation.payload,
        &attestation.signer_key_id,
    );
    verifying_key
        .verify_strict(&message, &signature)
        .map_err(|_| MantleQuorumFailure::InvalidSignature {
            builder_id: attestation.payload.builder_id.clone(),
            signer_key_id: attestation.signer_key_id.clone(),
        })?;

    Ok(trusted.public_key_hex.clone())
}

fn validate_mantle_quorum_policy(policy: &MantleQuorumPolicy) -> Result<(), MantleQuorumFailure> {
    if policy.min_distinct_builders < MIN_MANTLE_QUORUM_BUILDERS
        || policy.min_distinct_builders > MAX_MANTLE_QUORUM_BUILDERS
    {
        return Err(MantleQuorumFailure::InvalidPolicy {
            detail: format!(
                "min_distinct_builders {} not in {MIN_MANTLE_QUORUM_BUILDERS}..={MAX_MANTLE_QUORUM_BUILDERS}",
                policy.min_distinct_builders
            ),
        });
    }
    if policy.trusted_builders.len() < policy.min_distinct_builders
        || policy.trusted_builders.len() > MAX_MANTLE_QUORUM_BUILDERS
    {
        return Err(MantleQuorumFailure::InvalidPolicy {
            detail: format!(
                "trusted_builders count {} not in {}..={MAX_MANTLE_QUORUM_BUILDERS}",
                policy.trusted_builders.len(),
                policy.min_distinct_builders
            ),
        });
    }

    let mut seen_builders = BTreeSet::new();
    let mut seen_key_ids = BTreeSet::new();
    let mut seen_public_keys = BTreeSet::new();

    for entry in &policy.trusted_builders {
        validate_mantle_builder_id(&entry.builder_id, "trusted_builders.builder_id")?;
        validate_mantle_key_id(&entry.key_id, "trusted_builders.key_id")?;
        let _key =
            parse_ed25519_verifying_key(&entry.public_key_hex, "trusted_builders.public_key_hex")?;

        if !seen_builders.insert(entry.builder_id.as_str()) {
            return Err(MantleQuorumFailure::InvalidPolicy {
                detail: format!("duplicate trusted builder_id `{}`", entry.builder_id),
            });
        }
        if !seen_key_ids.insert(entry.key_id.as_str()) {
            return Err(MantleQuorumFailure::InvalidPolicy {
                detail: format!("duplicate trusted key_id `{}`", entry.key_id),
            });
        }
        if !seen_public_keys.insert(entry.public_key_hex.as_str()) {
            return Err(MantleQuorumFailure::InvalidPolicy {
                detail: format!(
                    "duplicate trusted public_key_hex `{}`",
                    entry.public_key_hex
                ),
            });
        }
    }
    Ok(())
}

fn validate_mantle_attestation_payload(
    payload: &MantleBuilderAttestationPayload,
) -> Result<(), MantleQuorumFailure> {
    if payload.schema != MANTLE_BUILDER_ATTESTATION_SCHEMA {
        return Err(MantleQuorumFailure::UnsupportedSchema {
            field: "payload.schema".to_owned(),
            expected: MANTLE_BUILDER_ATTESTATION_SCHEMA.to_owned(),
            actual: payload.schema.clone(),
        });
    }
    validate_mantle_blake3_hex(
        &payload.action_digest_blake3,
        "payload.action_digest_blake3",
    )?;
    validate_mantle_blake3_hex(&payload.output_tree_blake3, "payload.output_tree_blake3")?;
    if let Some(abi) = &payload.abi_cutoff_digest_blake3 {
        validate_mantle_blake3_hex(abi, "payload.abi_cutoff_digest_blake3")?;
    }
    validate_mantle_builder_id(&payload.builder_id, "payload.builder_id")?;
    validate_mantle_host_arch(&payload.host_arch, "payload.host_arch")?;
    validate_mantle_blake3_hex(
        &payload.rustc_version_digest,
        "payload.rustc_version_digest",
    )?;
    Ok(())
}

fn validate_mantle_receipt_fields(
    receipt: &MantleQuorumReceipt,
) -> Result<(), MantleQuorumFailure> {
    if receipt.schema != MANTLE_QUORUM_RECEIPT_SCHEMA {
        return Err(MantleQuorumFailure::UnsupportedSchema {
            field: "receipt.schema".to_owned(),
            expected: MANTLE_QUORUM_RECEIPT_SCHEMA.to_owned(),
            actual: receipt.schema.clone(),
        });
    }
    validate_mantle_blake3_hex(
        &receipt.action_digest_blake3,
        "receipt.action_digest_blake3",
    )?;
    validate_mantle_blake3_hex(&receipt.output_tree_blake3, "receipt.output_tree_blake3")?;
    if let Some(abi) = &receipt.abi_cutoff_digest_blake3 {
        validate_mantle_blake3_hex(abi, "receipt.abi_cutoff_digest_blake3")?;
    }
    if receipt.required_builders < MIN_MANTLE_QUORUM_BUILDERS
        || receipt.required_builders > MAX_MANTLE_QUORUM_BUILDERS
    {
        return Err(MantleQuorumFailure::InvalidField {
            field: "receipt.required_builders".to_owned(),
            detail: "out-of-range".to_owned(),
        });
    }
    if receipt.attesting_builders.len() < receipt.required_builders
        || receipt.attesting_builders.len() > MAX_MANTLE_QUORUM_BUILDERS
    {
        return Err(MantleQuorumFailure::InvalidField {
            field: "receipt.attesting_builders".to_owned(),
            detail: "count-out-of-range".to_owned(),
        });
    }
    if receipt.attesting_key_ids.len() != receipt.attesting_builders.len() {
        return Err(MantleQuorumFailure::InvalidField {
            field: "receipt.attesting_key_ids".to_owned(),
            detail: "count-mismatch".to_owned(),
        });
    }
    if receipt.host_arches.is_empty() || receipt.host_arches.len() > MAX_MANTLE_QUORUM_BUILDERS {
        return Err(MantleQuorumFailure::InvalidField {
            field: "receipt.host_arches".to_owned(),
            detail: "count-out-of-range".to_owned(),
        });
    }

    for builder_id in &receipt.attesting_builders {
        validate_mantle_builder_id(builder_id, "receipt.attesting_builders")?;
    }
    for key_id in &receipt.attesting_key_ids {
        validate_mantle_key_id(key_id, "receipt.attesting_key_ids")?;
    }
    for arch in &receipt.host_arches {
        validate_mantle_host_arch(arch, "receipt.host_arches")?;
    }

    if !is_strictly_sorted_unique(&receipt.attesting_builders) {
        return Err(MantleQuorumFailure::InvalidField {
            field: "receipt.attesting_builders".to_owned(),
            detail: "not-sorted-unique".to_owned(),
        });
    }
    if !is_strictly_sorted_unique(&receipt.attesting_key_ids) {
        return Err(MantleQuorumFailure::InvalidField {
            field: "receipt.attesting_key_ids".to_owned(),
            detail: "not-sorted-unique".to_owned(),
        });
    }
    if !is_strictly_sorted_unique(&receipt.host_arches) {
        return Err(MantleQuorumFailure::InvalidField {
            field: "receipt.host_arches".to_owned(),
            detail: "not-sorted-unique".to_owned(),
        });
    }

    Ok(())
}

fn validate_mantle_receipt_seal(receipt: &MantleQuorumReceipt) -> Result<(), MantleQuorumFailure> {
    validate_mantle_receipt_fields(receipt)?;
    validate_mantle_blake3_hex(
        &receipt.receipt_digest_blake3,
        "receipt.receipt_digest_blake3",
    )?;
    let expected = compute_mantle_quorum_receipt_digest(receipt)?;
    if receipt.receipt_digest_blake3 != expected {
        return Err(MantleQuorumFailure::ReceiptDigestMismatch {
            expected,
            actual: receipt.receipt_digest_blake3.clone(),
        });
    }
    Ok(())
}

fn validate_mantle_builder_id(value: &str, field: &'static str) -> Result<(), MantleQuorumFailure> {
    if value.is_empty() {
        return Err(MantleQuorumFailure::InvalidField {
            field: field.to_owned(),
            detail: "empty".to_owned(),
        });
    }
    if value.len() > MAX_MANTLE_QUORUM_IDENTIFIER_BYTES {
        return Err(MantleQuorumFailure::InvalidField {
            field: field.to_owned(),
            detail: "exceeds-max-bytes".to_owned(),
        });
    }
    if matches!(value, "." | "..") {
        return Err(MantleQuorumFailure::InvalidField {
            field: field.to_owned(),
            detail: "reserved-path-component".to_owned(),
        });
    }
    if !value
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        return Err(MantleQuorumFailure::InvalidField {
            field: field.to_owned(),
            detail: "disallowed-character".to_owned(),
        });
    }
    Ok(())
}

fn validate_mantle_key_id(value: &str, field: &'static str) -> Result<(), MantleQuorumFailure> {
    if value.is_empty() {
        return Err(MantleQuorumFailure::InvalidField {
            field: field.to_owned(),
            detail: "empty".to_owned(),
        });
    }
    if value.len() > MAX_MANTLE_QUORUM_IDENTIFIER_BYTES {
        return Err(MantleQuorumFailure::InvalidField {
            field: field.to_owned(),
            detail: "exceeds-max-bytes".to_owned(),
        });
    }
    if !value
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b':'))
    {
        return Err(MantleQuorumFailure::InvalidField {
            field: field.to_owned(),
            detail: "disallowed-character".to_owned(),
        });
    }
    Ok(())
}

fn validate_mantle_host_arch(value: &str, field: &'static str) -> Result<(), MantleQuorumFailure> {
    if value.is_empty() {
        return Err(MantleQuorumFailure::InvalidField {
            field: field.to_owned(),
            detail: "empty".to_owned(),
        });
    }
    if value.len() > MAX_MANTLE_QUORUM_IDENTIFIER_BYTES {
        return Err(MantleQuorumFailure::InvalidField {
            field: field.to_owned(),
            detail: "exceeds-max-bytes".to_owned(),
        });
    }
    if !value
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        return Err(MantleQuorumFailure::InvalidField {
            field: field.to_owned(),
            detail: "disallowed-character".to_owned(),
        });
    }
    Ok(())
}

fn validate_mantle_blake3_hex(value: &str, field: &'static str) -> Result<(), MantleQuorumFailure> {
    if !is_canonical_hex64(value) {
        return Err(MantleQuorumFailure::InvalidDigest {
            field: field.to_owned(),
            detail: format!("expected 64 lowercase hex chars, got len {}", value.len()),
        });
    }
    Ok(())
}

fn is_strictly_sorted_unique(values: &[String]) -> bool {
    values.windows(2).all(|pair| match pair {
        [left, right] => left < right,
        _ => false,
    })
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => byte.checked_sub(b'0'),
        b'a'..=b'f' => byte.checked_sub(b'a').map(|v| v.saturating_add(10)),
        _ => None,
    }
}

fn decode_exact_lower_hex<const N: usize>(
    value: &str,
    field: &'static str,
) -> Result<[u8; N], MantleQuorumFailure> {
    let expected_chars = N.saturating_mul(2);
    if value.len() != expected_chars {
        return Err(MantleQuorumFailure::InvalidDigest {
            field: field.to_owned(),
            detail: format!(
                "expected {expected_chars} lowercase hex chars, got {}",
                value.len()
            ),
        });
    }
    let mut out = [0_u8; N];
    for (slot, pair) in out.iter_mut().zip(value.as_bytes().chunks_exact(2)) {
        let [hi_ch, lo_ch] = pair else {
            return Err(MantleQuorumFailure::InvalidDigest {
                field: field.to_owned(),
                detail: "odd hex length".to_owned(),
            });
        };
        let Some(hi) = hex_nibble(*hi_ch) else {
            return Err(MantleQuorumFailure::InvalidDigest {
                field: field.to_owned(),
                detail: "non-lowercase-hex character".to_owned(),
            });
        };
        let Some(lo) = hex_nibble(*lo_ch) else {
            return Err(MantleQuorumFailure::InvalidDigest {
                field: field.to_owned(),
                detail: "non-lowercase-hex character".to_owned(),
            });
        };
        *slot = (hi << 4) | lo;
    }
    Ok(out)
}

fn encode_lower_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len().saturating_mul(2));
    for &byte in bytes {
        let hi = usize::from(byte >> 4);
        let lo = usize::from(byte & 0x0f);
        if let (Some(&hi_ch), Some(&lo_ch)) = (HEX.get(hi), HEX.get(lo)) {
            out.push(char::from(hi_ch));
            out.push(char::from(lo_ch));
        }
    }
    out
}

fn parse_ed25519_verifying_key(
    hex: &str,
    field: &'static str,
) -> Result<ed25519_dalek::VerifyingKey, MantleQuorumFailure> {
    let bytes = decode_exact_lower_hex::<ED25519_PUBLIC_KEY_BYTES>(hex, field)?;
    ed25519_dalek::VerifyingKey::from_bytes(&bytes).map_err(|_| {
        MantleQuorumFailure::InvalidPublicKey {
            field: field.to_owned(),
        }
    })
}

fn parse_ed25519_signature(
    hex: &str,
    field: &'static str,
) -> Result<ed25519_dalek::Signature, MantleQuorumFailure> {
    let bytes = decode_exact_lower_hex::<ED25519_SIGNATURE_BYTES>(hex, field)?;
    Ok(ed25519_dalek::Signature::from_bytes(&bytes))
}

fn push_len(buf: &mut Vec<u8>, len: usize) {
    let len_u64 = u64::try_from(len).unwrap_or(u64::MAX);
    buf.extend_from_slice(&len_u64.to_le_bytes());
}

fn push_tagged_str(buf: &mut Vec<u8>, tag: &[u8], value: &str) {
    buf.extend_from_slice(tag);
    buf.push(MANTLE_FIELD_SEPARATOR);
    push_len(buf, value.len());
    buf.extend_from_slice(value.as_bytes());
}

fn push_tagged_opt_str(buf: &mut Vec<u8>, tag: &[u8], value: Option<&str>) {
    buf.extend_from_slice(tag);
    buf.push(MANTLE_FIELD_SEPARATOR);
    match value {
        Some(text) => {
            buf.push(1);
            push_len(buf, text.len());
            buf.extend_from_slice(text.as_bytes());
        }
        None => {
            buf.push(0);
        }
    }
}

fn hash_len(hasher: &mut blake3::Hasher, len: usize) {
    let len_u64 = u64::try_from(len).unwrap_or(u64::MAX);
    hasher.update(&len_u64.to_le_bytes());
}

fn hash_tagged_str(hasher: &mut blake3::Hasher, tag: &[u8], value: &str) {
    hasher.update(tag);
    hasher.update(&[MANTLE_FIELD_SEPARATOR]);
    hash_len(hasher, value.len());
    hasher.update(value.as_bytes());
}

fn hash_tagged_opt_str(hasher: &mut blake3::Hasher, tag: &[u8], value: Option<&str>) {
    hasher.update(tag);
    hasher.update(&[MANTLE_FIELD_SEPARATOR]);
    match value {
        Some(text) => {
            hasher.update(&[1]);
            hash_len(hasher, text.len());
            hasher.update(text.as_bytes());
        }
        None => {
            hasher.update(&[0]);
        }
    }
}

fn hash_tagged_u64(hasher: &mut blake3::Hasher, tag: &[u8], value: u64) {
    hasher.update(tag);
    hasher.update(&[MANTLE_FIELD_SEPARATOR]);
    hasher.update(&value.to_le_bytes());
}

fn hash_tagged_str_slice(hasher: &mut blake3::Hasher, tag: &[u8], values: &[String]) {
    hasher.update(tag);
    hasher.update(&[MANTLE_FIELD_SEPARATOR]);
    hash_len(hasher, values.len());
    for value in values {
        hash_len(hasher, value.len());
        hasher.update(value.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cid(ch: char) -> ContentId {
        ContentId::from_blake3_hex(ch.to_string().repeat(64)).unwrap_or_else(|_| unreachable!())
    }

    fn hex64(ch: char) -> String {
        ch.to_string().repeat(64)
    }

    fn attestation(host: &str, receipt_char: char) -> HostBuildAttestation {
        HostBuildAttestation {
            host_id: host.to_owned(),
            candidate_identity: cid('1'),
            derivation_identity: cid('2'),
            output_blake3: hex64('a'),
            nar_sha256: hex64('b'),
            receipt_identity: cid(receipt_char),
            store_prefix: "/nix/store".to_owned(),
        }
    }

    #[test]
    fn verifies_bit_for_bit_across_two_distinct_hosts_order_independently() {
        let a = attestation("britton-desktop", '3');
        let b = attestation("aspen3", '4');

        let Ok(forward) =
            DualHostReproducibilityProof::verify(&cid('1'), &cid('2'), &[a.clone(), b.clone()])
        else {
            unreachable!("verification must succeed");
        };
        let Ok(reversed) = DualHostReproducibilityProof::verify(&cid('1'), &cid('2'), &[b, a])
        else {
            unreachable!("reversed verification must succeed");
        };

        assert!(forward.is_verified());
        assert_eq!(forward.verdict, ReproducibilityVerdict::VerifiedBitForBit);
        assert_eq!(
            forward.summary.distinct_hosts,
            vec!["aspen3".to_owned(), "britton-desktop".to_owned()]
        );
        assert_eq!(forward.summary.agreed_output_blake3, Some(hex64('a')));
        assert_eq!(forward.summary.agreed_nar_sha256, Some(hex64('b')));
        assert_eq!(forward, reversed);
    }

    #[test]
    fn detects_equivocation_on_output_blake3_or_nar_sha256() {
        let a = attestation("britton-desktop", '3');
        let mut b = attestation("aspen3", '4');
        b.output_blake3 = hex64('f');

        let Ok(proof_b3) =
            DualHostReproducibilityProof::verify(&cid('1'), &cid('2'), &[a.clone(), b])
        else {
            unreachable!("verification must return equivocation verdict");
        };
        assert!(!proof_b3.is_verified());
        assert_eq!(
            proof_b3.verdict,
            ReproducibilityVerdict::EquivocationDetected
        );
        assert_eq!(proof_b3.summary.agreed_output_blake3, None);

        let mut c = attestation("aspen3", '5');
        c.nar_sha256 = hex64('e');
        let Ok(proof_nar) = DualHostReproducibilityProof::verify(&cid('1'), &cid('2'), &[a, c])
        else {
            unreachable!("verification must return equivocation verdict");
        };
        assert_eq!(
            proof_nar.verdict,
            ReproducibilityVerdict::EquivocationDetected
        );
    }

    #[test]
    fn rejects_same_host_spoof() {
        let a = attestation("britton-desktop", '3');
        let b = attestation("britton-desktop", '4');
        let Ok(proof) = DualHostReproducibilityProof::verify(&cid('1'), &cid('2'), &[a, b]) else {
            unreachable!("same-host spoof must yield SameHostRejected");
        };
        assert!(!proof.is_verified());
        assert_eq!(proof.verdict, ReproducibilityVerdict::SameHostRejected);
        assert_eq!(proof.summary.agreed_output_blake3, None);
    }

    #[test]
    fn single_host_only_when_zero_or_one_attestation() {
        let Ok(empty) = DualHostReproducibilityProof::verify(&cid('1'), &cid('2'), &[]) else {
            unreachable!("empty attestation slice must return SingleHostOnly");
        };
        assert_eq!(empty.verdict, ReproducibilityVerdict::SingleHostOnly);

        let a = attestation("aspen3", '3');
        let Ok(single) = DualHostReproducibilityProof::verify(&cid('1'), &cid('2'), &[a]) else {
            unreachable!("single attestation must return SingleHostOnly");
        };
        assert_eq!(single.verdict, ReproducibilityVerdict::SingleHostOnly);
    }

    #[test]
    fn rejects_malformed_digests_and_mismatched_candidate_identity() {
        let a = attestation("britton-desktop", '3');
        let mut bad_hex = attestation("aspen3", '4');
        bad_hex.output_blake3 = "NOT-HEX".to_owned();

        let Ok(proof_hex) =
            DualHostReproducibilityProof::verify(&cid('1'), &cid('2'), &[a.clone(), bad_hex])
        else {
            unreachable!("malformed hex must return InvalidDigest");
        };
        assert_eq!(proof_hex.verdict, ReproducibilityVerdict::InvalidDigest);

        let mut wrong_cand = attestation("aspen3", '5');
        wrong_cand.candidate_identity = cid('9');
        let Ok(proof_cand) =
            DualHostReproducibilityProof::verify(&cid('1'), &cid('2'), &[a, wrong_cand])
        else {
            unreachable!("mismatched candidate must return InvalidDigest");
        };
        assert_eq!(proof_cand.verdict, ReproducibilityVerdict::InvalidDigest);
    }

    #[test]
    fn rejects_over_bound_attestation_slice() {
        let too_many: Vec<HostBuildAttestation> = (0..=MAX_REPRODUCIBILITY_ATTESTATIONS)
            .map(|i| attestation(&format!("host-{i:03}"), '3'))
            .collect();
        assert_eq!(
            DualHostReproducibilityProof::verify(&cid('1'), &cid('2'), &too_many),
            Err(ReproducibilityError::TooManyAttestations {
                count: MAX_REPRODUCIBILITY_ATTESTATIONS + 1,
                max: MAX_REPRODUCIBILITY_ATTESTATIONS,
            })
        );
    }

    struct DeterministicRng {
        state: u64,
    }

    impl DeterministicRng {
        const fn new(seed: u64) -> Self {
            let mut x = if seed == 0 {
                0x9E37_79B9_7F4A_7C15
            } else {
                seed
            };
            x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
            x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            let mixed = x ^ (x >> 31);
            Self {
                state: if mixed == 0 {
                    0x9E37_79B9_7F4A_7C15
                } else {
                    mixed
                },
            }
        }

        fn next_u64(&mut self) -> u64 {
            let mut x = self.state;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.state = x;
            x
        }

        fn next_usize(&mut self, upper_exclusive: usize) -> usize {
            if upper_exclusive <= 1 {
                let _ = self.next_u64();
                return 0;
            }
            let bound = u64::try_from(upper_exclusive).unwrap_or(u64::MAX);
            usize::try_from(self.next_u64() % bound).unwrap_or(0)
        }

        fn next_bytes_32(&mut self) -> [u8; 32] {
            let mut out = [0_u8; 32];
            for chunk in out.chunks_exact_mut(8) {
                chunk.copy_from_slice(&self.next_u64().to_le_bytes());
            }
            out
        }

        fn shuffle<T>(&mut self, slice: &mut [T]) {
            let mut idx = slice.len();
            while idx > 1 {
                let pick = self.next_usize(idx);
                idx = idx.saturating_sub(1);
                slice.swap(idx, pick);
            }
        }
    }

    fn deterministic_signing_key(rng: &mut DeterministicRng) -> ed25519_dalek::SigningKey {
        let seed = rng.next_bytes_32();
        ed25519_dalek::SigningKey::from_bytes(&seed)
    }

    fn flip_hex_bit(hex: &str, byte_idx: usize, bit_idx: u8) -> String {
        let mut bytes = Vec::with_capacity(hex.len() / 2);
        for pair in hex.as_bytes().chunks_exact(2) {
            if let [hi_ch, lo_ch] = pair {
                let hi = hex_nibble(*hi_ch).unwrap_or(0);
                let lo = hex_nibble(*lo_ch).unwrap_or(0);
                bytes.push((hi << 4) | lo);
            }
        }
        let len = bytes.len();
        if len > 0
            && let Some(target) = bytes.get_mut(byte_idx % len)
        {
            *target ^= 1_u8 << (bit_idx % 8);
        }
        encode_lower_hex(&bytes)
    }

    fn make_builder_payload(
        action_digest: &str,
        output_digest: &str,
        abi_cutoff: Option<&str>,
        builder_id: &str,
        host_arch: &str,
        rustc_digest: &str,
    ) -> MantleBuilderAttestationPayload {
        MantleBuilderAttestationPayload {
            schema: MANTLE_BUILDER_ATTESTATION_SCHEMA.to_owned(),
            action_digest_blake3: action_digest.to_owned(),
            output_tree_blake3: output_digest.to_owned(),
            abi_cutoff_digest_blake3: abi_cutoff.map(str::to_owned),
            builder_id: builder_id.to_owned(),
            host_arch: host_arch.to_owned(),
            rustc_version_digest: rustc_digest.to_owned(),
        }
    }

    #[test]
    fn mantle_quorum_verifies_verbatim_json_and_bridges_into_dual_host_proof() {
        let mut rng = DeterministicRng::new(0x5EED_6100_0000_0001);
        let key_a = deterministic_signing_key(&mut rng);
        let key_b = deterministic_signing_key(&mut rng);

        let policy_json = serde_json::json!({
            "min_distinct_builders": 2,
            "trusted_builders": [
                {
                    "builder_id": "aspen3",
                    "key_id": "aspen3-k1",
                    "public_key_hex": encode_lower_hex(key_a.verifying_key().as_bytes()),
                },
                {
                    "builder_id": "britton-desktop",
                    "key_id": "britton-desktop-k1",
                    "public_key_hex": encode_lower_hex(key_b.verifying_key().as_bytes()),
                }
            ],
            "require_abi_cutoff_digest": true
        })
        .to_string();

        let Ok(policy) = serde_json::from_str::<MantleQuorumPolicy>(&policy_json) else {
            unreachable!("canonical Mantle policy JSON must deserialize");
        };

        let action = blake3::hash(b"mantle-w61-action").to_hex().to_string();
        let output = blake3::hash(b"mantle-w61-output").to_hex().to_string();
        let abi = blake3::hash(b"mantle-w61-abi").to_hex().to_string();
        let rustc = blake3::hash(b"mantle-w61-rustc").to_hex().to_string();

        let Ok(att_a) = sign_mantle_builder_attestation(
            make_builder_payload(
                &action,
                &output,
                Some(&abi),
                "aspen3",
                "x86_64-linux",
                &rustc,
            ),
            "aspen3-k1".to_owned(),
            &key_a,
        ) else {
            unreachable!("signing builder a must succeed");
        };
        let Ok(att_b) = sign_mantle_builder_attestation(
            make_builder_payload(
                &action,
                &output,
                Some(&abi),
                "britton-desktop",
                "x86_64-linux",
                &rustc,
            ),
            "britton-desktop-k1".to_owned(),
            &key_b,
        ) else {
            unreachable!("signing builder b must succeed");
        };

        // Round-trip both attestations through Mantle's exact canonical JSON wire format.
        let Ok(att_a_json) = serde_json::to_string(&att_a) else {
            unreachable!("serialize att_a");
        };
        let Ok(att_b_json) = serde_json::to_string(&att_b) else {
            unreachable!("serialize att_b");
        };
        let Ok(att_a_rt) = serde_json::from_str::<MantleBuilderAttestation>(&att_a_json) else {
            unreachable!("deserialize att_a");
        };
        let Ok(att_b_rt) = serde_json::from_str::<MantleBuilderAttestation>(&att_b_json) else {
            unreachable!("deserialize att_b");
        };

        let (eval_fwd, receipt_opt) = evaluate_mantle_quorum_attestations(
            &policy,
            &action,
            &[att_a_rt.clone(), att_b_rt.clone()],
        );
        assert!(eval_fwd.is_verified());
        let Some(receipt) = receipt_opt else {
            unreachable!("quorum must emit receipt");
        };

        // Round-trip receipt through canonical JSON and verify in reversed attestation order.
        let Ok(receipt_json) = serde_json::to_string(&receipt) else {
            unreachable!("serialize receipt");
        };
        let Ok(receipt_rt) = serde_json::from_str::<MantleQuorumReceipt>(&receipt_json) else {
            unreachable!("deserialize receipt");
        };

        let verified = verify_mantle_quorum_receipt(&policy, &receipt_rt, &[att_b_rt, att_a_rt]);
        assert!(verified.is_verified());
        assert_eq!(verified.verdict, ReproducibilityVerdict::VerifiedBitForBit);
        assert_eq!(
            verified.receipt_digest_blake3.as_deref(),
            Some(receipt.receipt_digest_blake3.as_str())
        );
        assert_eq!(
            verified.verified_builders,
            vec!["aspen3".to_owned(), "britton-desktop".to_owned()]
        );

        // Bridge into Kiln's DualHostReproducibilityProof pipeline.
        let candidate = cid('1');
        let Ok(derivation) = ContentId::from_blake3_hex(action) else {
            unreachable!("action is canonical blake3 hex");
        };
        let Ok(host_attestations) = to_host_build_attestations(
            &verified,
            &candidate,
            &derivation,
            &hex64('c'),
            "/nix/store",
        ) else {
            unreachable!("bridging verified Mantle receipt must succeed");
        };
        let Ok(dual_proof) =
            DualHostReproducibilityProof::verify(&candidate, &derivation, &host_attestations)
        else {
            unreachable!("dual-host proof verification must succeed");
        };
        assert!(dual_proof.is_verified());
        assert_eq!(
            dual_proof.verdict,
            ReproducibilityVerdict::VerifiedBitForBit
        );
        assert_eq!(dual_proof.summary.agreed_output_blake3, Some(output));
        assert_eq!(
            dual_proof.summary.distinct_hosts,
            vec!["aspen3".to_owned(), "britton-desktop".to_owned()]
        );
    }

    #[test]
    fn mantle_quorum_policy_rejects_below_two_and_duplicates() {
        let mut rng = DeterministicRng::new(0x5EED_6100_0000_0002);
        let key_a = deterministic_signing_key(&mut rng);
        let key_b = deterministic_signing_key(&mut rng);
        let pub_a = encode_lower_hex(key_a.verifying_key().as_bytes());
        let pub_b = encode_lower_hex(key_b.verifying_key().as_bytes());
        let action = blake3::hash(b"policy-action").to_hex().to_string();

        let single_policy = MantleQuorumPolicy {
            min_distinct_builders: 1,
            trusted_builders: vec![MantleTrustedBuilder {
                builder_id: "b1".to_owned(),
                key_id: "b1-k1".to_owned(),
                public_key_hex: pub_a.clone(),
            }],
            require_abi_cutoff_digest: false,
        };
        let (res, receipt) = evaluate_mantle_quorum_attestations(&single_policy, &action, &[]);
        assert!(!res.is_verified());
        assert!(receipt.is_none());
        assert!(matches!(
            res.failure,
            Some(MantleQuorumFailure::InvalidPolicy { .. })
        ));

        let dup_pubkey_policy = MantleQuorumPolicy {
            min_distinct_builders: 2,
            trusted_builders: vec![
                MantleTrustedBuilder {
                    builder_id: "b1".to_owned(),
                    key_id: "b1-k1".to_owned(),
                    public_key_hex: pub_a.clone(),
                },
                MantleTrustedBuilder {
                    builder_id: "b2".to_owned(),
                    key_id: "b2-k1".to_owned(),
                    public_key_hex: pub_a,
                },
            ],
            require_abi_cutoff_digest: false,
        };
        let (res_dup, _) = evaluate_mantle_quorum_attestations(&dup_pubkey_policy, &action, &[]);
        assert!(!res_dup.is_verified());
        assert!(matches!(
            res_dup.failure,
            Some(MantleQuorumFailure::InvalidPolicy { .. })
        ));

        let dup_id_policy = MantleQuorumPolicy {
            min_distinct_builders: 2,
            trusted_builders: vec![
                MantleTrustedBuilder {
                    builder_id: "b1".to_owned(),
                    key_id: "b1-k1".to_owned(),
                    public_key_hex: encode_lower_hex(key_a.verifying_key().as_bytes()),
                },
                MantleTrustedBuilder {
                    builder_id: "b1".to_owned(),
                    key_id: "b1-k2".to_owned(),
                    public_key_hex: pub_b,
                },
            ],
            require_abi_cutoff_digest: false,
        };
        let (res_id, _) = evaluate_mantle_quorum_attestations(&dup_id_policy, &action, &[]);
        assert!(!res_id.is_verified());
        assert!(matches!(
            res_id.failure,
            Some(MantleQuorumFailure::InvalidPolicy { .. })
        ));
    }

    #[test]
    fn mantle_quorum_dst_64_seeds_order_independence_and_fault_injection() {
        let env_seed = std::env::var("REPRO_SEED").ok().and_then(|raw| {
            let trimmed = raw.trim();
            if let Some(hex) = trimmed
                .strip_prefix("0x")
                .or_else(|| trimmed.strip_prefix("0X"))
            {
                u64::from_str_radix(hex, 16).ok()
            } else {
                trimmed.parse::<u64>().ok()
            }
        });

        let seeds: Vec<u64> = match env_seed {
            Some(single) => vec![single],
            None => (0_u64..64_u64)
                .map(|idx| 0x6100_D570_0000_0001_u64.wrapping_add(idx.wrapping_mul(0x9E37_79B9)))
                .collect(),
        };

        let arches = ["x86_64-linux", "aarch64-linux", "x86_64-darwin"];

        for seed in seeds {
            let tag = format!("REPRO_SEED=0x{seed:016x}");
            let mut rng = DeterministicRng::new(seed);

            let builder_count = 3 + rng.next_usize(3); // 3..=5 trusted builders
            let required_quorum = 2 + rng.next_usize(2); // 2..=3 required
            let require_abi = rng.next_usize(2) == 0;

            let action_digest = encode_lower_hex(&rng.next_bytes_32());
            let output_digest = encode_lower_hex(&rng.next_bytes_32());
            let abi_digest = encode_lower_hex(&rng.next_bytes_32());
            let rustc_digest = encode_lower_hex(&rng.next_bytes_32());
            let nar_digest = encode_lower_hex(&rng.next_bytes_32());

            let mut keys = Vec::with_capacity(builder_count);
            let mut trusted_builders = Vec::with_capacity(builder_count);
            let mut attestations = Vec::with_capacity(builder_count);

            for idx in 0..builder_count {
                let signing_key = deterministic_signing_key(&mut rng);
                let builder_id = format!("builder-{idx:02}");
                let key_id = format!("key-{idx:02}:v1");
                let host_arch = arches
                    .get(rng.next_usize(arches.len()))
                    .copied()
                    .unwrap_or("x86_64-linux");

                trusted_builders.push(MantleTrustedBuilder {
                    builder_id: builder_id.clone(),
                    key_id: key_id.clone(),
                    public_key_hex: encode_lower_hex(signing_key.verifying_key().as_bytes()),
                });
                let payload = make_builder_payload(
                    &action_digest,
                    &output_digest,
                    Some(&abi_digest),
                    &builder_id,
                    host_arch,
                    &rustc_digest,
                );
                let Ok(signed) = sign_mantle_builder_attestation(payload, key_id, &signing_key)
                else {
                    unreachable!("{tag}: signing valid attestation must succeed");
                };
                keys.push(signing_key);
                attestations.push(signed);
            }

            let policy = MantleQuorumPolicy {
                min_distinct_builders: required_quorum,
                trusted_builders,
                require_abi_cutoff_digest: require_abi,
            };

            // 1. Arrival-order independence across 4 deterministic permutations.
            let (base_ver, base_receipt_opt) =
                evaluate_mantle_quorum_attestations(&policy, &action_digest, &attestations);
            assert!(
                base_ver.is_verified(),
                "{tag}: nominal quorum must verify: {base_ver:?}"
            );
            let Some(base_receipt) = base_receipt_opt else {
                unreachable!("{tag}: nominal quorum must emit receipt");
            };

            let Ok(cand_id) = ContentId::from_blake3_hex(encode_lower_hex(&rng.next_bytes_32()))
            else {
                unreachable!("{tag}: candidate content id");
            };
            let Ok(drv_id) = ContentId::from_blake3_hex(action_digest.clone()) else {
                unreachable!("{tag}: derivation content id");
            };
            let Ok(base_bridged) =
                to_host_build_attestations(&base_ver, &cand_id, &drv_id, &nar_digest, "/nix/store")
            else {
                unreachable!("{tag}: base bridge must succeed");
            };
            let Ok(base_dual_proof) =
                DualHostReproducibilityProof::verify(&cand_id, &drv_id, &base_bridged)
            else {
                unreachable!("{tag}: base dual proof must succeed");
            };
            assert!(base_dual_proof.is_verified(), "{tag}: base dual proof");

            for _ in 0..4 {
                let mut permuted = attestations.clone();
                rng.shuffle(&mut permuted);
                let (perm_ver, perm_receipt_opt) =
                    evaluate_mantle_quorum_attestations(&policy, &action_digest, &permuted);
                assert!(perm_ver.is_verified(), "{tag}: permuted quorum must verify");
                assert_eq!(
                    perm_ver.receipt_digest_blake3, base_ver.receipt_digest_blake3,
                    "{tag}: receipt_digest_blake3 must be 100% arrival-order independent"
                );
                assert_eq!(
                    perm_receipt_opt.as_ref(),
                    Some(&base_receipt),
                    "{tag}: canonical receipt must be arrival-order independent"
                );
                let receipt_check = verify_mantle_quorum_receipt(&policy, &base_receipt, &permuted);
                assert!(
                    receipt_check.is_verified(),
                    "{tag}: verify_mantle_quorum_receipt must pass under permutation"
                );
                let Ok(perm_bridged) = to_host_build_attestations(
                    &receipt_check,
                    &cand_id,
                    &drv_id,
                    &nar_digest,
                    "/nix/store",
                ) else {
                    unreachable!("{tag}: permuted bridge must succeed");
                };
                let Ok(perm_dual_proof) =
                    DualHostReproducibilityProof::verify(&cand_id, &drv_id, &perm_bridged)
                else {
                    unreachable!("{tag}: permuted dual proof");
                };
                assert_eq!(
                    perm_dual_proof.proof_digest, base_dual_proof.proof_digest,
                    "{tag}: bridged proof_digest must be arrival-order independent"
                );
            }

            // 2. Fault: duplicate builder injection -> SameHostRejected + DuplicateBuilder.
            let mut dup_atts = attestations.clone();
            let src_idx = rng.next_usize(dup_atts.len());
            let dst_idx = (src_idx + 1) % dup_atts.len();
            if let (Some(src), Some(dst)) =
                (dup_atts.get(src_idx).cloned(), dup_atts.get_mut(dst_idx))
            {
                *dst = src;
            }
            rng.shuffle(&mut dup_atts);
            let dup_check = verify_mantle_quorum_receipt(&policy, &base_receipt, &dup_atts);
            assert!(
                !dup_check.is_verified(),
                "{tag}: duplicate builder must fail closed"
            );
            assert_eq!(
                dup_check.verdict,
                ReproducibilityVerdict::SameHostRejected,
                "{tag}: duplicate builder verdict"
            );
            assert!(
                matches!(
                    dup_check.failure,
                    Some(MantleQuorumFailure::DuplicateBuilder { .. })
                ),
                "{tag}: duplicate builder failure: {:?}",
                dup_check.failure
            );

            // 3. Fault: forged 1-bit signature flip -> InvalidSignature.
            let mut forged_atts = attestations.clone();
            let victim = rng.next_usize(forged_atts.len());
            let byte_pos = rng.next_usize(ED25519_SIGNATURE_BYTES);
            let bit_pos = u8::try_from(rng.next_usize(8)).unwrap_or(0);
            if let Some(att) = forged_atts.get_mut(victim) {
                att.signature_hex = flip_hex_bit(&att.signature_hex, byte_pos, bit_pos);
            }
            let forged_check = verify_mantle_quorum_receipt(&policy, &base_receipt, &forged_atts);
            assert!(
                !forged_check.is_verified(),
                "{tag}: 1-bit flipped sig must fail closed"
            );
            assert_eq!(
                forged_check.verdict,
                ReproducibilityVerdict::InvalidDigest,
                "{tag}: forged sig verdict"
            );
            assert!(
                matches!(
                    forged_check.failure,
                    Some(MantleQuorumFailure::InvalidSignature { .. })
                ),
                "{tag}: forged sig failure: {:?}",
                forged_check.failure
            );

            // 4. Fault: untrusted builder with valid Ed25519 signature -> UntrustedBuilder.
            let rogue_key = deterministic_signing_key(&mut rng);
            let rogue_payload = make_builder_payload(
                &action_digest,
                &output_digest,
                Some(&abi_digest),
                "rogue-builder",
                "x86_64-linux",
                &rustc_digest,
            );
            let Ok(rogue_att) =
                sign_mantle_builder_attestation(rogue_payload, "rogue-k1".to_owned(), &rogue_key)
            else {
                unreachable!("{tag}: signing rogue attestation");
            };
            let mut untrusted_atts = attestations.clone();
            let replace_idx = rng.next_usize(untrusted_atts.len());
            if let Some(slot) = untrusted_atts.get_mut(replace_idx) {
                *slot = rogue_att;
            }
            let untrusted_check =
                verify_mantle_quorum_receipt(&policy, &base_receipt, &untrusted_atts);
            assert!(
                !untrusted_check.is_verified(),
                "{tag}: untrusted builder must fail closed"
            );
            assert!(
                matches!(
                    untrusted_check.failure,
                    Some(MantleQuorumFailure::UntrustedBuilder { .. })
                ),
                "{tag}: untrusted builder failure: {:?}",
                untrusted_check.failure
            );

            // 5. Fault: output digest equivocation (validly signed by a trusted builder) -> EquivocationDetected.
            let mut eq_out_atts = attestations.clone();
            let eq_idx = 1 + rng.next_usize(eq_out_atts.len() - 1);
            if let (Some(att), Some(signing_key)) = (eq_out_atts.get(eq_idx), keys.get(eq_idx)) {
                let mut mutated = att.payload.clone();
                mutated.output_tree_blake3 = flip_hex_bit(&mutated.output_tree_blake3, 0, 0);
                let Ok(resigned) = sign_mantle_builder_attestation(
                    mutated,
                    att.signer_key_id.clone(),
                    signing_key,
                ) else {
                    unreachable!("{tag}: re-signing equivocating output attestation");
                };
                if let Some(slot) = eq_out_atts.get_mut(eq_idx) {
                    *slot = resigned;
                }
            }
            rng.shuffle(&mut eq_out_atts);
            let eq_out_check = verify_mantle_quorum_receipt(&policy, &base_receipt, &eq_out_atts);
            assert!(
                !eq_out_check.is_verified(),
                "{tag}: output equivocation must fail closed"
            );
            assert_eq!(
                eq_out_check.verdict,
                ReproducibilityVerdict::EquivocationDetected,
                "{tag}: output equivocation verdict"
            );
            assert!(
                matches!(
                    eq_out_check.failure,
                    Some(MantleQuorumFailure::EquivocationDetected {
                        abi_cutoff_diverged: false,
                        ..
                    })
                ),
                "{tag}: output equivocation failure: {:?}",
                eq_out_check.failure
            );

            // 6. Fault: ABI cutoff digest equivocation (validly signed by a trusted builder) -> EquivocationDetected.
            let mut eq_abi_atts = attestations.clone();
            let abi_idx = 1 + rng.next_usize(eq_abi_atts.len() - 1);
            if let (Some(att), Some(signing_key)) = (eq_abi_atts.get(abi_idx), keys.get(abi_idx)) {
                let mut mutated = att.payload.clone();
                mutated.abi_cutoff_digest_blake3 = Some(flip_hex_bit(&abi_digest, 3, 2));
                let Ok(resigned) = sign_mantle_builder_attestation(
                    mutated,
                    att.signer_key_id.clone(),
                    signing_key,
                ) else {
                    unreachable!("{tag}: re-signing equivocating abi attestation");
                };
                if let Some(slot) = eq_abi_atts.get_mut(abi_idx) {
                    *slot = resigned;
                }
            }
            rng.shuffle(&mut eq_abi_atts);
            let eq_abi_check = verify_mantle_quorum_receipt(&policy, &base_receipt, &eq_abi_atts);
            assert!(
                !eq_abi_check.is_verified(),
                "{tag}: abi equivocation must fail closed"
            );
            assert_eq!(
                eq_abi_check.verdict,
                ReproducibilityVerdict::EquivocationDetected,
                "{tag}: abi equivocation verdict"
            );
            assert!(
                matches!(
                    eq_abi_check.failure,
                    Some(MantleQuorumFailure::EquivocationDetected {
                        abi_cutoff_diverged: true,
                        ..
                    })
                ),
                "{tag}: abi equivocation failure: {:?}",
                eq_abi_check.failure
            );

            // 7. Fault: receipt_digest_blake3 tamper -> ReceiptDigestMismatch.
            let mut tampered_receipt = base_receipt.clone();
            tampered_receipt.receipt_digest_blake3 =
                flip_hex_bit(&tampered_receipt.receipt_digest_blake3, 7, 1);
            let tamper_check =
                verify_mantle_quorum_receipt(&policy, &tampered_receipt, &attestations);
            assert!(
                !tamper_check.is_verified(),
                "{tag}: tampered receipt digest must fail closed"
            );
            assert!(
                matches!(
                    tamper_check.failure,
                    Some(MantleQuorumFailure::ReceiptDigestMismatch { .. })
                ),
                "{tag}: tampered receipt failure: {:?}",
                tamper_check.failure
            );

            // 8. Fault: single-host / below-quorum submission -> SingleHostOnly + InsufficientQuorum.
            let single_att = attestations
                .first()
                .cloned()
                .into_iter()
                .collect::<Vec<_>>();
            let (single_ver, single_rcpt) =
                evaluate_mantle_quorum_attestations(&policy, &action_digest, &single_att);
            assert!(
                !single_ver.is_verified(),
                "{tag}: single attestation must fail closed"
            );
            assert!(
                single_rcpt.is_none(),
                "{tag}: single attestation must emit no receipt"
            );
            assert_eq!(
                single_ver.verdict,
                ReproducibilityVerdict::SingleHostOnly,
                "{tag}: single attestation verdict"
            );
            assert!(
                matches!(
                    single_ver.failure,
                    Some(MantleQuorumFailure::InsufficientQuorum {
                        verified_count: 1,
                        ..
                    })
                ),
                "{tag}: single attestation failure: {:?}",
                single_ver.failure
            );
            assert!(
                to_host_build_attestations(
                    &single_ver,
                    &cand_id,
                    &drv_id,
                    &nar_digest,
                    "/nix/store"
                )
                .is_err(),
                "{tag}: bridging unverified quorum must fail closed"
            );
        }
    }
}
