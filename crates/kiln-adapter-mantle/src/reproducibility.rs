//! Pure dual-host bit-for-bit reproducibility verifier for Mantle builds.
//!
//! Verifies that at least two distinct fleet hosts produced identical BLAKE3
//! output digests and NAR SHA-256 hashes for the exact same candidate and
//! derivation identity.

use std::collections::BTreeSet;
use std::fmt;

use kiln_core::types::ContentId;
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

        let (verdict, agreed_output_blake3, agreed_nar_sha256, detail) =
            evaluate_verdict(expected_candidate, expected_derivation, attestations, &distinct_hosts);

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
                Some(format!("host `{}` reported empty store_prefix", att.host_id)),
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

fn compute_proof_digest(
    verdict: ReproducibilityVerdict,
    chain_digest: &ContentId,
) -> ContentId {
    let mut hasher = blake3::Hasher::new();
    hasher.update(REPRODUCIBILITY_PROOF_DOMAIN.as_bytes());
    hasher.update(&[0]);
    update_str(&mut hasher, verdict.as_str());
    update_str(&mut hasher, chain_digest.as_str());
    let hex = hasher.finalize().to_hex().to_string();
    ContentId::from_blake3_hex(hex).unwrap_or_else(|_| chain_digest.clone())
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

        let Ok(forward) = DualHostReproducibilityProof::verify(&cid('1'), &cid('2'), &[a.clone(), b.clone()]) else {
            unreachable!("verification must succeed");
        };
        let Ok(reversed) = DualHostReproducibilityProof::verify(&cid('1'), &cid('2'), &[b, a]) else {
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

        let Ok(proof_b3) = DualHostReproducibilityProof::verify(&cid('1'), &cid('2'), &[a.clone(), b]) else {
            unreachable!("verification must return equivocation verdict");
        };
        assert!(!proof_b3.is_verified());
        assert_eq!(proof_b3.verdict, ReproducibilityVerdict::EquivocationDetected);
        assert_eq!(proof_b3.summary.agreed_output_blake3, None);

        let mut c = attestation("aspen3", '5');
        c.nar_sha256 = hex64('e');
        let Ok(proof_nar) = DualHostReproducibilityProof::verify(&cid('1'), &cid('2'), &[a, c]) else {
            unreachable!("verification must return equivocation verdict");
        };
        assert_eq!(proof_nar.verdict, ReproducibilityVerdict::EquivocationDetected);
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

        let Ok(proof_hex) = DualHostReproducibilityProof::verify(&cid('1'), &cid('2'), &[a.clone(), bad_hex]) else {
            unreachable!("malformed hex must return InvalidDigest");
        };
        assert_eq!(proof_hex.verdict, ReproducibilityVerdict::InvalidDigest);

        let mut wrong_cand = attestation("aspen3", '5');
        wrong_cand.candidate_identity = cid('9');
        let Ok(proof_cand) = DualHostReproducibilityProof::verify(&cid('1'), &cid('2'), &[a, wrong_cand]) else {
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
}
