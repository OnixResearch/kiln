use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Exact lowercase hexadecimal length of a BLAKE3-256 digest.
pub const BLAKE3_HEX_LEN: usize = 64;

/// Domain separation prefix for deterministic co-evolution aggregate digests.
pub const COEVOLUTION_RECEIPT_DOMAIN: &str = "kiln.lattice.coevolution_receipt.v1";

/// Exhaustive set of repositories participating in an Onix co-evolution cassette.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum CoevolutionRepoKind {
    Kiln,
    Mantle,
    OnixOs,
    Aspen,
    ChaosControl,
    Lattice,
    Cairn,
    Mneme,
}

impl CoevolutionRepoKind {
    /// Canonical stable identifier used in deterministic digest encoding.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Kiln => "kiln",
            Self::Mantle => "mantle",
            Self::OnixOs => "onixos",
            Self::Aspen => "aspen",
            Self::ChaosControl => "chaoscontrol",
            Self::Lattice => "lattice",
            Self::Cairn => "cairn",
            Self::Mneme => "mneme",
        }
    }
}

/// Proof for a single repository arm inside a Lattice co-evolution cassette.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoevolutionArmProof {
    pub repo: CoevolutionRepoKind,
    pub commit_sha: String,
    pub passed: bool,
    pub receipt_blake3: String,
}

/// Complete Lattice co-evolution cassette receipt across repository arms.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LatticeCoevolutionReceipt {
    pub workflow_identity_blake3: String,
    pub cassette_blake3: String,
    pub arms: Vec<CoevolutionArmProof>,
}

/// Exhaustive verdict produced by [`verify_coevolution_receipt`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CoevolutionReceiptVerdict {
    Verified { aggregate_digest: String },
    FailedArm(CoevolutionRepoKind),
    MissingRequiredRepo(CoevolutionRepoKind),
    DuplicateRepo(CoevolutionRepoKind),
    InvalidDigest,
    EmptyArms,
}

impl CoevolutionReceiptVerdict {
    /// Returns `true` only when the co-evolution receipt is fully verified.
    #[must_use]
    pub fn is_verified(&self) -> bool {
        match self {
            Self::Verified { .. } => true,
            Self::FailedArm(_)
            | Self::MissingRequiredRepo(_)
            | Self::DuplicateRepo(_)
            | Self::InvalidDigest
            | Self::EmptyArms => false,
        }
    }
}

/// Verifies a Lattice co-evolution cassette receipt against the required repos.
///
/// This function is pure and deterministic: it computes a canonical BLAKE3
/// `aggregate_digest` ordered by [`CoevolutionRepoKind`] so verification is
/// invariant to arm ordering in `receipt.arms`.
#[must_use]
pub fn verify_coevolution_receipt(
    receipt: &LatticeCoevolutionReceipt,
    required_repos: &[CoevolutionRepoKind],
) -> CoevolutionReceiptVerdict {
    if !is_valid_blake3_hex(&receipt.workflow_identity_blake3)
        || !is_valid_blake3_hex(&receipt.cassette_blake3)
    {
        return CoevolutionReceiptVerdict::InvalidDigest;
    }

    if receipt.arms.is_empty() {
        return CoevolutionReceiptVerdict::EmptyArms;
    }

    let mut seen: BTreeMap<CoevolutionRepoKind, &CoevolutionArmProof> = BTreeMap::new();
    for arm in &receipt.arms {
        if seen.contains_key(&arm.repo) {
            return CoevolutionReceiptVerdict::DuplicateRepo(arm.repo);
        }
        if !is_valid_blake3_hex(&arm.receipt_blake3) || arm.commit_sha.trim().is_empty() {
            return CoevolutionReceiptVerdict::InvalidDigest;
        }
        if !arm.passed {
            return CoevolutionReceiptVerdict::FailedArm(arm.repo);
        }
        seen.insert(arm.repo, arm);
    }

    for &required in required_repos {
        if !seen.contains_key(&required) {
            return CoevolutionReceiptVerdict::MissingRequiredRepo(required);
        }
    }

    let aggregate_digest = compute_aggregate_digest(receipt, &seen);
    CoevolutionReceiptVerdict::Verified { aggregate_digest }
}

fn is_valid_blake3_hex(value: &str) -> bool {
    value.len() == BLAKE3_HEX_LEN
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn update_length_prefixed(hasher: &mut blake3::Hasher, field: &str) {
    let bytes = field.as_bytes();
    let len = bytes.len() as u64;
    hasher.update(&len.to_le_bytes());
    hasher.update(bytes);
}

fn compute_aggregate_digest(
    receipt: &LatticeCoevolutionReceipt,
    canonical_arms: &BTreeMap<CoevolutionRepoKind, &CoevolutionArmProof>,
) -> String {
    let mut hasher = blake3::Hasher::new();
    update_length_prefixed(&mut hasher, COEVOLUTION_RECEIPT_DOMAIN);
    update_length_prefixed(&mut hasher, &receipt.workflow_identity_blake3);
    update_length_prefixed(&mut hasher, &receipt.cassette_blake3);

    let arm_count = canonical_arms.len() as u64;
    hasher.update(&arm_count.to_le_bytes());

    for (repo, arm) in canonical_arms {
        update_length_prefixed(&mut hasher, repo.as_str());
        update_length_prefixed(&mut hasher, &arm.commit_sha);
        update_length_prefixed(&mut hasher, &arm.receipt_blake3);
        hasher.update(&[u8::from(arm.passed)]);
    }

    hasher.finalize().to_hex().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex_digest(ch: char) -> String {
        std::iter::repeat_n(ch, BLAKE3_HEX_LEN).collect()
    }

    fn arm(repo: CoevolutionRepoKind, ch: char, passed: bool) -> CoevolutionArmProof {
        CoevolutionArmProof {
            repo,
            commit_sha: format!("commit-{}", repo.as_str()),
            passed,
            receipt_blake3: hex_digest(ch),
        }
    }

    fn valid_receipt() -> LatticeCoevolutionReceipt {
        LatticeCoevolutionReceipt {
            workflow_identity_blake3: hex_digest('1'),
            cassette_blake3: hex_digest('2'),
            arms: vec![
                arm(CoevolutionRepoKind::Kiln, 'a', true),
                arm(CoevolutionRepoKind::Mantle, 'b', true),
                arm(CoevolutionRepoKind::OnixOs, 'c', true),
                arm(CoevolutionRepoKind::Lattice, 'd', true),
                arm(CoevolutionRepoKind::Cairn, 'e', true),
            ],
        }
    }

    #[test]
    fn verified_produces_order_independent_deterministic_digest() {
        let required = [
            CoevolutionRepoKind::Kiln,
            CoevolutionRepoKind::Mantle,
            CoevolutionRepoKind::OnixOs,
        ];
        let receipt_a = valid_receipt();
        let mut receipt_b = valid_receipt();
        receipt_b.arms.reverse();

        let verdict_a = verify_coevolution_receipt(&receipt_a, &required);
        let verdict_b = verify_coevolution_receipt(&receipt_b, &required);

        assert_eq!(verdict_a, verdict_b);
        assert!(verdict_a.is_verified());

        match verdict_a {
            CoevolutionReceiptVerdict::Verified { aggregate_digest } => {
                assert_eq!(aggregate_digest.len(), BLAKE3_HEX_LEN);
                assert!(is_valid_blake3_hex(&aggregate_digest));
            }
            other => {
                assert!(other.is_verified(), "expected Verified, got {other:?}");
            }
        }
    }

    #[test]
    fn verified_covers_all_eight_coevolution_repo_kinds() {
        let all_repos = [
            CoevolutionRepoKind::Kiln,
            CoevolutionRepoKind::Mantle,
            CoevolutionRepoKind::OnixOs,
            CoevolutionRepoKind::Aspen,
            CoevolutionRepoKind::ChaosControl,
            CoevolutionRepoKind::Lattice,
            CoevolutionRepoKind::Cairn,
            CoevolutionRepoKind::Mneme,
        ];
        let receipt = LatticeCoevolutionReceipt {
            workflow_identity_blake3: hex_digest('0'),
            cassette_blake3: hex_digest('1'),
            arms: vec![
                arm(CoevolutionRepoKind::Kiln, '2', true),
                arm(CoevolutionRepoKind::Mantle, '3', true),
                arm(CoevolutionRepoKind::OnixOs, '4', true),
                arm(CoevolutionRepoKind::Aspen, '5', true),
                arm(CoevolutionRepoKind::ChaosControl, '6', true),
                arm(CoevolutionRepoKind::Lattice, '7', true),
                arm(CoevolutionRepoKind::Cairn, '8', true),
                arm(CoevolutionRepoKind::Mneme, '9', true),
            ],
        };

        let verdict = verify_coevolution_receipt(&receipt, &all_repos);
        assert!(verdict.is_verified());
    }

    #[test]
    fn rejects_failed_arm() {
        let mut receipt = valid_receipt();
        receipt
            .arms
            .push(arm(CoevolutionRepoKind::ChaosControl, 'f', false));

        let verdict = verify_coevolution_receipt(&receipt, &[CoevolutionRepoKind::Kiln]);
        assert_eq!(
            verdict,
            CoevolutionReceiptVerdict::FailedArm(CoevolutionRepoKind::ChaosControl)
        );
        assert!(!verdict.is_verified());
    }

    #[test]
    fn rejects_missing_required_repo() {
        let receipt = valid_receipt();
        let verdict = verify_coevolution_receipt(
            &receipt,
            &[CoevolutionRepoKind::Kiln, CoevolutionRepoKind::Mneme],
        );
        assert_eq!(
            verdict,
            CoevolutionReceiptVerdict::MissingRequiredRepo(CoevolutionRepoKind::Mneme)
        );
    }

    #[test]
    fn rejects_duplicate_repo() {
        let mut receipt = valid_receipt();
        receipt.arms.push(arm(CoevolutionRepoKind::Mantle, 'f', true));

        let verdict = verify_coevolution_receipt(&receipt, &[CoevolutionRepoKind::Mantle]);
        assert_eq!(
            verdict,
            CoevolutionReceiptVerdict::DuplicateRepo(CoevolutionRepoKind::Mantle)
        );
    }

    #[test]
    fn rejects_invalid_digests() {
        let mut bad_workflow = valid_receipt();
        bad_workflow.workflow_identity_blake3 = hex_digest('A');
        assert_eq!(
            verify_coevolution_receipt(&bad_workflow, &[]),
            CoevolutionReceiptVerdict::InvalidDigest
        );

        let mut bad_cassette = valid_receipt();
        bad_cassette.cassette_blake3 = "short".to_string();
        assert_eq!(
            verify_coevolution_receipt(&bad_cassette, &[]),
            CoevolutionReceiptVerdict::InvalidDigest
        );

        let mut bad_arm_digest = valid_receipt();
        bad_arm_digest.arms.push(CoevolutionArmProof {
            repo: CoevolutionRepoKind::Aspen,
            commit_sha: "abc1234".to_string(),
            passed: true,
            receipt_blake3: hex_digest('z'),
        });
        assert_eq!(
            verify_coevolution_receipt(&bad_arm_digest, &[]),
            CoevolutionReceiptVerdict::InvalidDigest
        );

        let mut empty_commit = valid_receipt();
        empty_commit.arms.push(CoevolutionArmProof {
            repo: CoevolutionRepoKind::Aspen,
            commit_sha: "   ".to_string(),
            passed: true,
            receipt_blake3: hex_digest('a'),
        });
        assert_eq!(
            verify_coevolution_receipt(&empty_commit, &[]),
            CoevolutionReceiptVerdict::InvalidDigest
        );
    }

    #[test]
    fn rejects_empty_arms() {
        let receipt = LatticeCoevolutionReceipt {
            workflow_identity_blake3: hex_digest('1'),
            cassette_blake3: hex_digest('2'),
            arms: Vec::new(),
        };
        assert_eq!(
            verify_coevolution_receipt(&receipt, &[]),
            CoevolutionReceiptVerdict::EmptyArms
        );
    }
}
