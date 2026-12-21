use alloc::collections::BTreeSet;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

use super::conflict::MechanicalAllowlist;
use super::error::MergeTrainError;
use super::types::MergeTrainEntry;
use super::validation::{validate_blake3_digest, validate_ident};

/// Maximum number of commutativity proofs retained in [`super::MergeTrainState`].
pub const MAX_COMMUTATIVITY_PROOFS: usize = 512;

/// Cryptographic reference to a deterministic transform derivation attached to a queued PR.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TransformDerivationRef {
    pub derivation_blake3: String,
    pub parent_tree_blake3: String,
    pub output_tree_blake3: String,
    pub op_kind: String,
    pub early_cutoff_hit: bool,
}

impl TransformDerivationRef {
    /// Validates all BLAKE3 digests and the bounded `op_kind` identifier.
    pub fn validate(&self) -> Result<(), MergeTrainError> {
        validate_blake3_digest("derivation.derivation_blake3", &self.derivation_blake3)?;
        validate_blake3_digest("derivation.parent_tree_blake3", &self.parent_tree_blake3)?;
        validate_blake3_digest("derivation.output_tree_blake3", &self.output_tree_blake3)?;
        validate_ident("derivation.op_kind", &self.op_kind)?;
        Ok(())
    }
}

/// Pairwise commutativity witness asserting whether applying `pr_a` then `pr_b`
/// produces the exact same canonical tree digest as applying `pr_b` then `pr_a`
/// on `base_sha` / `base_tree_blake3`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CommutativityProof {
    pub pr_a: u64,
    pub pr_b: u64,
    pub base_sha: String,
    pub base_tree_blake3: String,
    pub ab_tree_blake3: String,
    pub ba_tree_blake3: String,
    pub proof_blake3: String,
    pub disjoint_paths: bool,
}

impl CommutativityProof {
    /// Returns the canonical unordered PR pair `(min(pr_a, pr_b), max(pr_a, pr_b))`.
    #[must_use]
    pub const fn canonical_pair(&self) -> (u64, u64) {
        canonical_pr_pair(self.pr_a, self.pr_b)
    }

    /// Returns `true` iff this proof passes strict validation and both application
    /// orders yielded the exact same output tree digest.
    #[must_use]
    pub fn is_commutative(&self) -> bool {
        self.validate().is_ok() && self.ab_tree_blake3 == self.ba_tree_blake3
    }

    /// Returns `true` iff this proof refers to the unordered pair `{x, y}`.
    #[must_use]
    pub const fn matches_pair(&self, x: u64, y: u64) -> bool {
        let (a, b) = self.canonical_pair();
        let (lo, hi) = canonical_pr_pair(x, y);
        a == lo && b == hi
    }

    /// Strictly validates PR numbers, `base_sha`, and all BLAKE3 digests.
    pub fn validate(&self) -> Result<(), MergeTrainError> {
        if self.pr_a == 0 || self.pr_b == 0 {
            return Err(MergeTrainError::InvalidInput {
                field: "commutativity_proof.pr_pair".to_string(),
                reason: "pr_a and pr_b must both be greater than zero".to_string(),
            });
        }
        if self.pr_a == self.pr_b {
            return Err(MergeTrainError::InvalidInput {
                field: "commutativity_proof.pr_pair".to_string(),
                reason: "pr_a and pr_b must be distinct pull requests".to_string(),
            });
        }
        validate_ident("commutativity_proof.base_sha", &self.base_sha)?;
        validate_blake3_digest(
            "commutativity_proof.base_tree_blake3",
            &self.base_tree_blake3,
        )?;
        validate_blake3_digest("commutativity_proof.ab_tree_blake3", &self.ab_tree_blake3)?;
        validate_blake3_digest("commutativity_proof.ba_tree_blake3", &self.ba_tree_blake3)?;
        validate_blake3_digest("commutativity_proof.proof_blake3", &self.proof_blake3)?;
        Ok(())
    }
}

/// Pure verdict produced by [`evaluate_batch_commutativity`] for a candidate batch.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BatchCommutativityVerdict {
    /// Every unordered pair in the batch is either proven commutative on `expected_base_sha`
    /// or has non-empty disjoint non-mechanical `touched_paths`.
    CommutativeParallelBatch {
        verified_pairs: usize,
        disjoint_pairs: usize,
        early_cutoff_count: usize,
    },
    /// At least one pair lacks a valid commutativity proof and is not provably path-disjoint.
    SerializedFallback { missing_pairs: Vec<(u64, u64)> },
    /// At least one pair has a recorded proof whose `ab_tree_blake3 != ba_tree_blake3`.
    ConflictDetected { diverging_pairs: Vec<(u64, u64)> },
}

/// Evaluates pairwise commutativity for all unordered pairs in `entries` against
/// `proofs` bound to `expected_base_sha` and non-mechanical path disjointness under `allowlist`.
#[must_use]
pub fn evaluate_batch_commutativity(
    entries: &[MergeTrainEntry],
    proofs: &[CommutativityProof],
    expected_base_sha: &str,
    allowlist: &MechanicalAllowlist,
) -> BatchCommutativityVerdict {
    if expected_base_sha.trim().is_empty() && entries.len() > 1 {
        let mut missing_pairs: Vec<(u64, u64)> = Vec::new();
        for (idx, entry_a) in entries.iter().enumerate() {
            for entry_b in entries.iter().skip(idx.saturating_add(1)) {
                missing_pairs.push(canonical_pr_pair(entry_a.pr_number, entry_b.pr_number));
            }
        }
        return BatchCommutativityVerdict::SerializedFallback { missing_pairs };
    }

    let mut verified_pairs: usize = 0;
    let mut disjoint_pairs: usize = 0;
    let mut diverging_pairs: Vec<(u64, u64)> = Vec::new();
    let mut missing_pairs: Vec<(u64, u64)> = Vec::new();

    for (idx, entry_a) in entries.iter().enumerate() {
        for entry_b in entries.iter().skip(idx.saturating_add(1)) {
            let pair = canonical_pr_pair(entry_a.pr_number, entry_b.pr_number);
            if let Some(proof) = find_matching_proof(
                proofs,
                entry_a.pr_number,
                entry_b.pr_number,
                expected_base_sha,
            ) {
                if proof.is_commutative() {
                    verified_pairs = verified_pairs.saturating_add(1);
                } else {
                    diverging_pairs.push(pair);
                }
            } else if non_mechanical_paths_disjoint(entry_a, entry_b, allowlist) {
                disjoint_pairs = disjoint_pairs.saturating_add(1);
            } else {
                missing_pairs.push(pair);
            }
        }
    }

    if !diverging_pairs.is_empty() {
        return BatchCommutativityVerdict::ConflictDetected { diverging_pairs };
    }
    if !missing_pairs.is_empty() {
        return BatchCommutativityVerdict::SerializedFallback { missing_pairs };
    }

    let early_cutoff_count = entries
        .iter()
        .filter(|entry| {
            entry
                .derivation
                .as_ref()
                .is_some_and(|d| d.early_cutoff_hit)
        })
        .count();

    BatchCommutativityVerdict::CommutativeParallelBatch {
        verified_pairs,
        disjoint_pairs,
        early_cutoff_count,
    }
}

#[must_use]
pub(super) const fn canonical_pr_pair(x: u64, y: u64) -> (u64, u64) {
    if x <= y { (x, y) } else { (y, x) }
}

/// Finds a proof for `{pr_x, pr_y}` bound to `expected_base_sha`.
///
/// Fail-closed: if duplicate proofs somehow exist in a caller-provided slice for the
/// same pair and base SHA, any diverging proof takes precedence over a commutative one.
#[must_use]
pub(super) fn find_matching_proof<'a>(
    proofs: &'a [CommutativityProof],
    pr_x: u64,
    pr_y: u64,
    expected_base_sha: &str,
) -> Option<&'a CommutativityProof> {
    if expected_base_sha.trim().is_empty() {
        return None;
    }
    let mut first_commutative: Option<&'a CommutativityProof> = None;
    for proof in proofs {
        if proof.base_sha == expected_base_sha && proof.matches_pair(pr_x, pr_y) {
            if !proof.is_commutative() {
                return Some(proof);
            }
            if first_commutative.is_none() {
                first_commutative = Some(proof);
            }
        }
    }
    first_commutative
}

/// Returns `true` iff both entries have non-empty `touched_paths` and share zero
/// non-mechanical paths under `allowlist`.
#[must_use]
pub(super) fn non_mechanical_paths_disjoint(
    a: &MergeTrainEntry,
    b: &MergeTrainEntry,
    allowlist: &MechanicalAllowlist,
) -> bool {
    if a.touched_paths.is_empty() || b.touched_paths.is_empty() {
        return false;
    }
    let a_non_mech: BTreeSet<&str> = a
        .touched_paths
        .iter()
        .map(String::as_str)
        .filter(|path| allowlist.match_path(path).is_none())
        .collect();
    !b.touched_paths
        .iter()
        .map(String::as_str)
        .filter(|path| allowlist.match_path(path).is_none())
        .any(|path| a_non_mech.contains(path))
}

/// Collects shared non-mechanical paths between `a` and `b` into `out`.
pub(super) fn collect_overlapping_non_mechanical_paths(
    a: &MergeTrainEntry,
    b: &MergeTrainEntry,
    allowlist: &MechanicalAllowlist,
    out: &mut BTreeSet<String>,
) {
    if a.touched_paths.is_empty() || b.touched_paths.is_empty() {
        return;
    }
    let a_non_mech: BTreeSet<&str> = a
        .touched_paths
        .iter()
        .map(String::as_str)
        .filter(|path| allowlist.match_path(path).is_none())
        .collect();
    for path in &b.touched_paths {
        if allowlist.match_path(path).is_none() && a_non_mech.contains(path.as_str()) {
            out.insert(path.clone());
        }
    }
}
