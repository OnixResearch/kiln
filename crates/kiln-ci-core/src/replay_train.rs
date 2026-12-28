//! Pure `no_std + alloc` derivation replay train, floating guardrail tip
//! evaluation, BLAKE3 early-cutoff CI reuse, and fail-closed concurrent-rename
//! conflict detection.
//!
//! Aligns with `mantle.vcs.commit-derivation.v1` (`drv_id` and canonical
//! lowercase 64-hex BLAKE3 digests) and `cairn.floating-tip.v1`.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

use kiln_types::{CandidateId, push_framed_bytes};
use serde::{Deserialize, Serialize};

/// Canonical schema version for floating guardrail tip specifications.
pub const FLOATING_TIP_SCHEMA: &str = "cairn.floating-tip.v1";
/// Canonical schema version for commit-derivation steps (mirrors `mantle-vcs`).
pub const COMMIT_DERIVATION_SCHEMA: &str = "mantle.vcs.commit-derivation.v1";
/// Domain tag separating commit-derivation `drv_id` BLAKE3 digests.
pub const COMMIT_DERIVATION_DRV_DOMAIN: &str = "mantle.vcs.drv.v1";
/// Domain tag separating verified tree CI receipt BLAKE3 digests.
pub const VERIFIED_CI_RECEIPT_DOMAIN: &str = "kiln.ci.verified-tree-receipt.v1";
/// Canonical lowercase hex length of a BLAKE3 digest.
pub const BLAKE3_HEX_LEN: usize = 64;

/// Maximum number of parent `tree_id`s permitted on a single derivation step.
pub const MAX_DERIVATION_PARENTS: usize = 16;
/// Maximum number of sequential derivations permitted in one candidate chain.
pub const MAX_CANDIDATE_CHAIN_STEPS: usize = 256;
/// Maximum number of queued candidates in a single replay train.
pub const MAX_TRAIN_CANDIDATES: usize = 64;
/// Maximum number of floating guardrail tips registered on one train.
pub const MAX_FLOATING_TIPS: usize = 32;
/// Maximum number of `tree_id -> VerifiedCiReceipt` entries in the CI cache.
pub const MAX_CI_CACHE_ENTRIES: usize = 4096;
/// Maximum UTF-8 byte length of a Git/VCS branch ref.
pub const MAX_BRANCH_REF_BYTES: usize = 256;
/// Maximum UTF-8 byte length of a floating tip label.
pub const MAX_TIP_NAME_BYTES: usize = 128;
/// Maximum number of path renames tracked on a trunk or candidate.
pub const MAX_RENAME_ENTRIES: usize = 1024;
/// Maximum number of residual touched paths tracked on a candidate.
pub const MAX_RESIDUAL_PATHS: usize = 4096;
/// Maximum UTF-8 byte length of a repository-relative path.
pub const MAX_PATH_BYTES: usize = 512;
/// Maximum UTF-8 byte length of a failure diagnostic string.
pub const MAX_DIAGNOSTIC_BYTES: usize = 512;

/// Returns `true` iff `value` is a canonical lowercase 64-character hex BLAKE3 digest.
#[must_use]
pub fn is_canonical_blake3_hex(value: &str) -> bool {
    kiln_types::is_canonical_blake3_hex(value)
}

/// First-class execution/determinism boundary of a commit derivation.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DerivationStepMode {
    /// Pure command/AST transform executed in a network-isolated Mantle sandbox.
    HermeticRecipe,
    /// Algebraic hand-authored residual encoded via `kiln-adapter-pijul`.
    PijulResidual,
    /// Fixed-Output Inference Derivation with an explicit pinned `expected_tree_id`.
    FodInference,
}

impl DerivationStepMode {
    /// Canonical snake_case mode tag hashed into `drv_id`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::HermeticRecipe => "hermetic_recipe",
            Self::PijulResidual => "pijul_residual",
            Self::FodInference => "fod_inference",
        }
    }
}

/// Typed fail-closed error for replay train admission, moving-trunk replay,
/// floating-tip evaluation, and verified CI cache operations.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplayTrainError {
    InvalidSchemaVersion {
        expected: &'static str,
        actual: String,
    },
    InvalidDigest {
        field: String,
    },
    InvalidBranchRef {
        reason: &'static str,
    },
    InvalidTipName {
        reason: &'static str,
    },
    InvalidPath {
        field: &'static str,
        reason: &'static str,
    },
    InvalidDiagnostic {
        reason: &'static str,
    },
    TooManyParents {
        count: usize,
        max: usize,
    },
    UnsortedOrDuplicateParents,
    UnpinnedFodOutput,
    ExpectedTreeIdMismatch {
        expected: String,
        actual: String,
    },
    DrvIdMismatch {
        expected: String,
        actual: String,
    },
    TamperedCiReceipt {
        tree_id: String,
    },
    CiCacheEquivocation {
        tree_id: String,
        existing_receipt_digest: String,
        conflicting_receipt_digest: String,
    },
    ReplayEquivocation {
        drv_id: String,
        expected_tree_id: String,
        observed_tree_id: String,
    },
    BoundExceeded {
        collection: &'static str,
        count: usize,
        max: usize,
    },
    EmptyDerivationChain,
    BrokenDerivationChain {
        step_index: usize,
        expected_parent_tree_id: String,
    },
    BranchMismatch {
        train_branch: String,
        candidate_branch: String,
    },
    DuplicateCandidate {
        candidate_id: CandidateId,
    },
    UnknownCandidate {
        candidate_id: CandidateId,
    },
    MissingFloatingTipExecution {
        drv_id: String,
    },
    ConcurrentRenameConflict {
        candidate_id: CandidateId,
        path: String,
        trunk_target: String,
        candidate_target: String,
        reason: &'static str,
    },
    EncodingFailed,
}

impl fmt::Display for ReplayTrainError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSchemaVersion { expected, actual } => {
                write!(
                    f,
                    "invalid schema_version '{actual}'; expected '{expected}'"
                )
            }
            Self::InvalidDigest { field } => {
                write!(
                    f,
                    "field '{field}' must be a canonical lowercase 64-hex BLAKE3 digest"
                )
            }
            Self::InvalidBranchRef { reason } => write!(f, "invalid branch_ref: {reason}"),
            Self::InvalidTipName { reason } => write!(f, "invalid tip_name: {reason}"),
            Self::InvalidPath { field, reason } => write!(f, "invalid path '{field}': {reason}"),
            Self::InvalidDiagnostic { reason } => write!(f, "invalid diagnostic: {reason}"),
            Self::TooManyParents { count, max } => {
                write!(f, "parent_tree_ids count {count} exceeds bound {max}")
            }
            Self::UnsortedOrDuplicateParents => {
                write!(f, "parent_tree_ids must be strictly ascending and unique")
            }
            Self::UnpinnedFodOutput => {
                write!(
                    f,
                    "fod_inference derivation must declare a canonical pinned expected_tree_id"
                )
            }
            Self::ExpectedTreeIdMismatch { expected, actual } => {
                write!(
                    f,
                    "expected_tree_id '{expected}' does not match materialized tree_id '{actual}'"
                )
            }
            Self::DrvIdMismatch { expected, actual } => {
                write!(
                    f,
                    "drv_id '{actual}' does not match canonical derivation digest '{expected}'"
                )
            }
            Self::TamperedCiReceipt { tree_id } => {
                write!(
                    f,
                    "verified CI receipt for tree_id '{tree_id}' failed digest verification"
                )
            }
            Self::CiCacheEquivocation {
                tree_id,
                existing_receipt_digest,
                conflicting_receipt_digest,
            } => write!(
                f,
                "CI cache equivocation for tree_id '{tree_id}': '{existing_receipt_digest}' vs '{conflicting_receipt_digest}'"
            ),
            Self::ReplayEquivocation {
                drv_id,
                expected_tree_id,
                observed_tree_id,
            } => write!(
                f,
                "replay equivocation for drv_id '{drv_id}': expected '{expected_tree_id}', observed '{observed_tree_id}'"
            ),
            Self::BoundExceeded {
                collection,
                count,
                max,
            } => write!(f, "{collection} length {count} exceeds bound {max}"),
            Self::EmptyDerivationChain => {
                write!(
                    f,
                    "candidate derivation chain must contain at least one step"
                )
            }
            Self::BrokenDerivationChain {
                step_index,
                expected_parent_tree_id,
            } => write!(
                f,
                "derivation chain step {step_index} does not reference expected parent tree_id '{expected_parent_tree_id}'"
            ),
            Self::BranchMismatch {
                train_branch,
                candidate_branch,
            } => write!(
                f,
                "candidate branch_ref '{candidate_branch}' does not match train branch_ref '{train_branch}'"
            ),
            Self::DuplicateCandidate { candidate_id } => {
                write!(f, "duplicate candidate '{}'", candidate_id.as_str())
            }
            Self::UnknownCandidate { candidate_id } => {
                write!(f, "unknown candidate '{}'", candidate_id.as_str())
            }
            Self::MissingFloatingTipExecution { drv_id } => {
                write!(
                    f,
                    "missing sandbox execution result for floating tip drv_id '{drv_id}'"
                )
            }
            Self::ConcurrentRenameConflict {
                candidate_id,
                path,
                trunk_target,
                candidate_target,
                reason,
            } => write!(
                f,
                "concurrent rename conflict for candidate '{}' on path '{path}' (trunk='{trunk_target}', candidate='{candidate_target}'): {reason}",
                candidate_id.as_str()
            ),
            Self::EncodingFailed => write!(f, "failed to encode canonical derivation framing"),
        }
    }
}

/// Wire-compatible `mantle.vcs.commit-derivation.v1` step inside a replay-train
/// candidate chain.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DerivationStep {
    pub schema_version: String,
    pub drv_id: String,
    pub parent_tree_ids: Vec<String>,
    pub tree_id: String,
    pub mode: DerivationStepMode,
    pub recipe_digest: String,
    pub tool_closure_digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_tree_id: Option<String>,
}

impl DerivationStep {
    /// Compute the deterministic domain-separated BLAKE3 `drv_id` matching
    /// `mantle.vcs.commit-derivation.v1`.
    // r[impl derive.train.replay_merge]
    pub fn compute_drv_id(
        parent_tree_ids: &[String],
        recipe_digest: &str,
        tool_closure_digest: &str,
        mode: DerivationStepMode,
    ) -> Result<String, ReplayTrainError> {
        validate_parent_tree_ids(parent_tree_ids)?;
        validate_digest(recipe_digest, "recipe_digest")?;
        validate_digest(tool_closure_digest, "tool_closure_digest")?;

        let parent_count =
            u32::try_from(parent_tree_ids.len()).map_err(|_| ReplayTrainError::EncodingFailed)?;
        let mut framed = Vec::new();
        push_framed_bytes(
            &mut framed,
            COMMIT_DERIVATION_DRV_DOMAIN.as_bytes(),
            "domain",
        )
        .map_err(|_| ReplayTrainError::EncodingFailed)?;
        push_framed_bytes(&mut framed, &parent_count.to_be_bytes(), "parent_count")
            .map_err(|_| ReplayTrainError::EncodingFailed)?;
        for parent in parent_tree_ids {
            push_framed_bytes(&mut framed, parent.as_bytes(), "parent_tree_id")
                .map_err(|_| ReplayTrainError::EncodingFailed)?;
        }
        push_framed_bytes(&mut framed, recipe_digest.as_bytes(), "recipe_digest")
            .map_err(|_| ReplayTrainError::EncodingFailed)?;
        push_framed_bytes(
            &mut framed,
            tool_closure_digest.as_bytes(),
            "tool_closure_digest",
        )
        .map_err(|_| ReplayTrainError::EncodingFailed)?;
        push_framed_bytes(&mut framed, mode.as_str().as_bytes(), "mode")
            .map_err(|_| ReplayTrainError::EncodingFailed)?;

        Ok(blake3::hash(&framed).to_hex().to_string())
    }

    /// Construct and validate a canonical `DerivationStep`.
    pub fn new(
        parent_tree_ids: Vec<String>,
        tree_id: String,
        mode: DerivationStepMode,
        recipe_digest: String,
        tool_closure_digest: String,
        expected_tree_id: Option<String>,
    ) -> Result<Self, ReplayTrainError> {
        let drv_id =
            Self::compute_drv_id(&parent_tree_ids, &recipe_digest, &tool_closure_digest, mode)?;
        let step = Self {
            schema_version: COMMIT_DERIVATION_SCHEMA.to_string(),
            drv_id,
            parent_tree_ids,
            tree_id,
            mode,
            recipe_digest,
            tool_closure_digest,
            expected_tree_id,
        };
        step.validate()?;
        Ok(step)
    }

    /// Fail-closed validation of schema version, canonical digests, FOD pin, and `drv_id`.
    pub fn validate(&self) -> Result<(), ReplayTrainError> {
        if self.schema_version != COMMIT_DERIVATION_SCHEMA {
            return Err(ReplayTrainError::InvalidSchemaVersion {
                expected: COMMIT_DERIVATION_SCHEMA,
                actual: self.schema_version.clone(),
            });
        }
        validate_digest(&self.drv_id, "drv_id")?;
        validate_digest(&self.tree_id, "tree_id")?;
        validate_parent_tree_ids(&self.parent_tree_ids)?;
        validate_digest(&self.recipe_digest, "recipe_digest")?;
        validate_digest(&self.tool_closure_digest, "tool_closure_digest")?;

        match self.mode {
            DerivationStepMode::FodInference => {
                let Some(expected) = &self.expected_tree_id else {
                    return Err(ReplayTrainError::UnpinnedFodOutput);
                };
                validate_digest(expected, "expected_tree_id")?;
                if expected != &self.tree_id {
                    return Err(ReplayTrainError::ExpectedTreeIdMismatch {
                        expected: expected.clone(),
                        actual: self.tree_id.clone(),
                    });
                }
            }
            DerivationStepMode::HermeticRecipe | DerivationStepMode::PijulResidual => {
                if let Some(expected) = &self.expected_tree_id {
                    validate_digest(expected, "expected_tree_id")?;
                    if expected != &self.tree_id {
                        return Err(ReplayTrainError::ExpectedTreeIdMismatch {
                            expected: expected.clone(),
                            actual: self.tree_id.clone(),
                        });
                    }
                }
            }
        }

        let recomputed = Self::compute_drv_id(
            &self.parent_tree_ids,
            &self.recipe_digest,
            &self.tool_closure_digest,
            self.mode,
        )?;
        if recomputed != self.drv_id {
            return Err(ReplayTrainError::DrvIdMismatch {
                expected: recomputed,
                actual: self.drv_id.clone(),
            });
        }
        Ok(())
    }
}

/// Repository-relative path rename recorded on trunk movement or candidate chain.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PathRename {
    pub from_path: String,
    pub to_path: String,
}

impl PathRename {
    /// Construct a validated path rename where `from_path != to_path`.
    pub fn new(
        from_path: impl Into<String>,
        to_path: impl Into<String>,
    ) -> Result<Self, ReplayTrainError> {
        let rename = Self {
            from_path: from_path.into(),
            to_path: to_path.into(),
        };
        rename.validate()?;
        Ok(rename)
    }

    /// Validate both paths and reject no-op renames fail-closed.
    pub fn validate(&self) -> Result<(), ReplayTrainError> {
        validate_relative_path(&self.from_path, "rename.from_path")?;
        validate_relative_path(&self.to_path, "rename.to_path")?;
        if self.from_path == self.to_path {
            return Err(ReplayTrainError::InvalidPath {
                field: "rename.to_path",
                reason: "rename source and destination must differ",
            });
        }
        Ok(())
    }
}

/// Declared floating guardrail tip derivation (`cairn.floating-tip.v1`).
///
/// Automatically replays pinned formatter, policy-export (`basalt`), and
/// `octet` / `cairn` check derivations on top of candidate changes on
/// `branch_ref`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FloatingTipSpec {
    pub schema_version: String,
    pub recipe_digest: String,
    pub tool_closure_digest: String,
    pub branch_ref: String,
    pub dequeue_on_failure: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tip_name: Option<String>,
}

impl FloatingTipSpec {
    /// Construct and validate a canonical `cairn.floating-tip.v1` specification.
    // r[impl derive.train.floating_tips]
    pub fn new(
        branch_ref: impl Into<String>,
        recipe_digest: impl Into<String>,
        tool_closure_digest: impl Into<String>,
        dequeue_on_failure: bool,
    ) -> Result<Self, ReplayTrainError> {
        let spec = Self {
            schema_version: FLOATING_TIP_SCHEMA.to_string(),
            recipe_digest: recipe_digest.into(),
            tool_closure_digest: tool_closure_digest.into(),
            branch_ref: branch_ref.into(),
            dequeue_on_failure,
            tip_name: None,
        };
        spec.validate()?;
        Ok(spec)
    }

    /// Attach an optional bounded guardrail tip label (e.g., `"rustfmt"`, `"basalt-policy"`).
    pub fn with_tip_name(mut self, tip_name: impl Into<String>) -> Result<Self, ReplayTrainError> {
        let name = tip_name.into();
        validate_tip_name(&name)?;
        self.tip_name = Some(name);
        Ok(self)
    }

    /// Fail-closed validation of schema version, digests, branch ref, and optional tip name.
    // r[impl derive.train.floating_tips]
    pub fn validate(&self) -> Result<(), ReplayTrainError> {
        if self.schema_version != FLOATING_TIP_SCHEMA {
            return Err(ReplayTrainError::InvalidSchemaVersion {
                expected: FLOATING_TIP_SCHEMA,
                actual: self.schema_version.clone(),
            });
        }
        validate_digest(&self.recipe_digest, "floating_tip.recipe_digest")?;
        validate_digest(
            &self.tool_closure_digest,
            "floating_tip.tool_closure_digest",
        )?;
        validate_branch_ref(&self.branch_ref)?;
        if let Some(name) = &self.tip_name {
            validate_tip_name(name)?;
        }
        Ok(())
    }

    /// Compute the deterministic `mantle.vcs.drv.v1` `drv_id` for applying this
    /// floating tip as a `HermeticRecipe` on top of `parent_tree_id`.
    // r[impl derive.train.floating_tips]
    pub fn compute_drv_id(&self, parent_tree_id: &str) -> Result<String, ReplayTrainError> {
        self.validate()?;
        validate_digest(parent_tree_id, "parent_tree_id")?;
        DerivationStep::compute_drv_id(
            &[parent_tree_id.to_string()],
            &self.recipe_digest,
            &self.tool_closure_digest,
            DerivationStepMode::HermeticRecipe,
        )
    }
}

/// Verified CI attestation receipt bound to an exact canonical `tree_id`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifiedCiReceipt {
    pub tree_id: String,
    pub gate_suite_digest: String,
    pub passed: bool,
    pub receipt_digest: String,
}

impl VerifiedCiReceipt {
    /// Compute and issue a canonical verified CI receipt for `(tree_id, gate_suite_digest, passed)`.
    // r[impl derive.train.early_cutoff_ci]
    pub fn issue(
        tree_id: impl Into<String>,
        gate_suite_digest: impl Into<String>,
        passed: bool,
    ) -> Result<Self, ReplayTrainError> {
        let tree_id = tree_id.into();
        let gate_suite_digest = gate_suite_digest.into();
        validate_digest(&tree_id, "ci_receipt.tree_id")?;
        validate_digest(&gate_suite_digest, "ci_receipt.gate_suite_digest")?;
        let receipt_digest = compute_ci_receipt_digest(&tree_id, &gate_suite_digest, passed)?;
        Ok(Self {
            tree_id,
            gate_suite_digest,
            passed,
            receipt_digest,
        })
    }

    /// Fail-closed validation of digests and binding `receipt_digest`.
    // r[impl derive.train.early_cutoff_ci]
    pub fn validate(&self) -> Result<(), ReplayTrainError> {
        validate_digest(&self.tree_id, "ci_receipt.tree_id")?;
        validate_digest(&self.gate_suite_digest, "ci_receipt.gate_suite_digest")?;
        validate_digest(&self.receipt_digest, "ci_receipt.receipt_digest")?;
        let recomputed =
            compute_ci_receipt_digest(&self.tree_id, &self.gate_suite_digest, self.passed)?;
        if recomputed != self.receipt_digest {
            return Err(ReplayTrainError::TamperedCiReceipt {
                tree_id: self.tree_id.clone(),
            });
        }
        Ok(())
    }
}

/// Bounded in-memory cache mapping verified `tree_id -> VerifiedCiReceipt`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct VerifiedTreeCiCache {
    receipts: BTreeMap<String, VerifiedCiReceipt>,
}

impl VerifiedTreeCiCache {
    /// Construct an empty verified CI receipt cache.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert a verified CI receipt, rejecting tampered receipts, bound overflow,
    /// and conflicting receipts for the same `tree_id` fail-closed.
    // r[impl derive.train.early_cutoff_ci]
    pub fn insert(&mut self, receipt: VerifiedCiReceipt) -> Result<(), ReplayTrainError> {
        receipt.validate()?;
        if let Some(existing) = self.receipts.get(&receipt.tree_id) {
            if existing.receipt_digest != receipt.receipt_digest {
                return Err(ReplayTrainError::CiCacheEquivocation {
                    tree_id: receipt.tree_id,
                    existing_receipt_digest: existing.receipt_digest.clone(),
                    conflicting_receipt_digest: receipt.receipt_digest,
                });
            }
            return Ok(());
        }
        let next_len = self.receipts.len().saturating_add(1);
        if next_len > MAX_CI_CACHE_ENTRIES {
            return Err(ReplayTrainError::BoundExceeded {
                collection: "verified_tree_ci_cache",
                count: next_len,
                max: MAX_CI_CACHE_ENTRIES,
            });
        }
        self.receipts.insert(receipt.tree_id.clone(), receipt);
        Ok(())
    }

    /// Look up any cached receipt for `tree_id`.
    #[must_use]
    pub fn get(&self, tree_id: &str) -> Option<&VerifiedCiReceipt> {
        self.receipts.get(tree_id)
    }

    /// Look up a validated passing CI receipt for `tree_id` eligible for early-cutoff reuse.
    // r[impl derive.train.early_cutoff_ci]
    #[must_use]
    pub fn lookup_verified_pass(&self, tree_id: &str) -> Option<&VerifiedCiReceipt> {
        let receipt = self.receipts.get(tree_id)?;
        if receipt.passed && receipt.validate().is_ok() {
            Some(receipt)
        } else {
            None
        }
    }

    /// Number of cached `tree_id` entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.receipts.len()
    }

    /// Returns `true` when the cache has no entries.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.receipts.is_empty()
    }
}

/// Early-cutoff CI reuse decision for a realized `tree_id`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ReplayCiDecision {
    /// Exact `tree_id` converged to an already-verified tree in `VerifiedTreeCiCache`;
    /// downstream CI execution is skipped.
    ReuseEarlyCutoff {
        tree_id: String,
        receipt_digest: String,
    },
    /// Realized `tree_id` is novel (or lacks a passing verified receipt); CI must run.
    RunCi { tree_id: String },
}

/// One candidate queued in the derivation replay train.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplayTrainCandidate {
    pub candidate_id: CandidateId,
    pub branch_ref: String,
    pub base_tree_id: String,
    pub derivations: Vec<DerivationStep>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pre_verified_tree_id: Option<String>,
    #[serde(default)]
    pub renames: Vec<PathRename>,
    #[serde(default)]
    pub residual_paths: BTreeSet<String>,
}

impl ReplayTrainCandidate {
    /// Fail-closed validation of candidate metadata, contiguous derivation chain,
    /// renames, and residual paths.
    pub fn validate(&self) -> Result<(), ReplayTrainError> {
        validate_branch_ref(&self.branch_ref)?;
        validate_digest(&self.base_tree_id, "candidate.base_tree_id")?;
        if self.derivations.is_empty() {
            return Err(ReplayTrainError::EmptyDerivationChain);
        }
        if self.derivations.len() > MAX_CANDIDATE_CHAIN_STEPS {
            return Err(ReplayTrainError::BoundExceeded {
                collection: "candidate.derivations",
                count: self.derivations.len(),
                max: MAX_CANDIDATE_CHAIN_STEPS,
            });
        }
        if let Some(pre_verified) = &self.pre_verified_tree_id {
            validate_digest(pre_verified, "candidate.pre_verified_tree_id")?;
        }
        if self.renames.len() > MAX_RENAME_ENTRIES {
            return Err(ReplayTrainError::BoundExceeded {
                collection: "candidate.renames",
                count: self.renames.len(),
                max: MAX_RENAME_ENTRIES,
            });
        }
        for rename in &self.renames {
            rename.validate()?;
        }
        if self.residual_paths.len() > MAX_RESIDUAL_PATHS {
            return Err(ReplayTrainError::BoundExceeded {
                collection: "candidate.residual_paths",
                count: self.residual_paths.len(),
                max: MAX_RESIDUAL_PATHS,
            });
        }
        for path in &self.residual_paths {
            validate_relative_path(path, "candidate.residual_paths")?;
        }

        let mut expected_parent = self.base_tree_id.as_str();
        for (idx, step) in self.derivations.iter().enumerate() {
            step.validate()?;
            if !step.parent_tree_ids.iter().any(|p| p == expected_parent) {
                return Err(ReplayTrainError::BrokenDerivationChain {
                    step_index: idx,
                    expected_parent_tree_id: expected_parent.to_string(),
                });
            }
            expected_parent = step.tree_id.as_str();
        }
        Ok(())
    }

    /// Original materialized tip `tree_id` of this candidate's derivation chain.
    #[must_use]
    pub fn original_tip_tree_id(&self) -> Option<&str> {
        self.derivations.last().map(|step| step.tree_id.as_str())
    }
}

/// Pure state of a branch's moving-trunk derivation replay train.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplayTrainState {
    pub branch_ref: String,
    pub trunk_tree_id: String,
    pub trunk_renames: Vec<PathRename>,
    pub queue: Vec<ReplayTrainCandidate>,
    pub floating_tips: Vec<FloatingTipSpec>,
    pub ci_cache: VerifiedTreeCiCache,
    pub generation: u64,
}

impl ReplayTrainState {
    /// Construct a validated replay train state anchored at `trunk_tree_id`.
    pub fn new(
        branch_ref: impl Into<String>,
        trunk_tree_id: impl Into<String>,
        floating_tips: Vec<FloatingTipSpec>,
    ) -> Result<Self, ReplayTrainError> {
        let branch_ref = branch_ref.into();
        let trunk_tree_id = trunk_tree_id.into();
        validate_branch_ref(&branch_ref)?;
        validate_digest(&trunk_tree_id, "trunk_tree_id")?;
        if floating_tips.len() > MAX_FLOATING_TIPS {
            return Err(ReplayTrainError::BoundExceeded {
                collection: "floating_tips",
                count: floating_tips.len(),
                max: MAX_FLOATING_TIPS,
            });
        }
        for tip in &floating_tips {
            tip.validate()?;
        }
        Ok(Self {
            branch_ref,
            trunk_tree_id,
            trunk_renames: Vec::new(),
            queue: Vec::new(),
            floating_tips,
            ci_cache: VerifiedTreeCiCache::new(),
            generation: 0,
        })
    }

    /// Admit a validated candidate onto the replay train queue.
    pub fn enqueue(&mut self, candidate: ReplayTrainCandidate) -> Result<(), ReplayTrainError> {
        candidate.validate()?;
        if candidate.branch_ref != self.branch_ref {
            return Err(ReplayTrainError::BranchMismatch {
                train_branch: self.branch_ref.clone(),
                candidate_branch: candidate.branch_ref,
            });
        }
        if self
            .queue
            .iter()
            .any(|existing| existing.candidate_id == candidate.candidate_id)
        {
            return Err(ReplayTrainError::DuplicateCandidate {
                candidate_id: candidate.candidate_id,
            });
        }
        let next_len = self.queue.len().saturating_add(1);
        if next_len > MAX_TRAIN_CANDIDATES {
            return Err(ReplayTrainError::BoundExceeded {
                collection: "replay_train.queue",
                count: next_len,
                max: MAX_TRAIN_CANDIDATES,
            });
        }
        self.queue.push(candidate);
        Ok(())
    }

    /// Advance the live moving trunk to `new_trunk_tree_id`, recording any
    /// path renames introduced by the landed trunk commit.
    // r[impl derive.train.replay_merge]
    pub fn advance_trunk(
        &mut self,
        new_trunk_tree_id: impl Into<String>,
        renames: Vec<PathRename>,
    ) -> Result<(), ReplayTrainError> {
        let new_trunk_tree_id = new_trunk_tree_id.into();
        validate_digest(&new_trunk_tree_id, "new_trunk_tree_id")?;
        for rename in &renames {
            rename.validate()?;
        }
        let next_len = self.trunk_renames.len().saturating_add(renames.len());
        if next_len > MAX_RENAME_ENTRIES {
            return Err(ReplayTrainError::BoundExceeded {
                collection: "trunk_renames",
                count: next_len,
                max: MAX_RENAME_ENTRIES,
            });
        }
        self.trunk_tree_id = new_trunk_tree_id;
        self.trunk_renames.extend(renames);
        self.generation = self.generation.saturating_add(1);
        Ok(())
    }

    /// Record a verified CI receipt into `self.ci_cache`.
    pub fn record_verified_ci(
        &mut self,
        receipt: VerifiedCiReceipt,
    ) -> Result<(), ReplayTrainError> {
        self.ci_cache.insert(receipt)
    }

    /// Remove and return a candidate from the queue if present.
    pub fn dequeue_candidate(
        &mut self,
        candidate_id: &CandidateId,
    ) -> Option<ReplayTrainCandidate> {
        let position = self
            .queue
            .iter()
            .position(|candidate| &candidate.candidate_id == candidate_id)?;
        let removed = self.queue.remove(position);
        self.generation = self.generation.saturating_add(1);
        Some(removed)
    }
}

/// Planned action for one derivation step when replaying a candidate onto moving trunk.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ReplayStepAction {
    /// Derivation inputs converged to the exact prior `drv_id`; reuse existing `tree_id`.
    ReuseUnchangedStep {
        drv_id: String,
        reused_tree_id: String,
    },
    /// FOD derivation reuses its pinned `expected_tree_id`.
    ReuseFodPinned {
        new_drv_id: String,
        pinned_tree_id: String,
    },
    /// Step must replay (or was observed replayed) in a Mantle/Pijul sandbox.
    ReplayStep {
        new_drv_id: String,
        new_parent_tree_ids: Vec<String>,
        observed_tree_id: Option<String>,
    },
    /// Earlier step in the candidate chain has not yet produced an observed `tree_id`.
    PendingUpstream,
}

/// One step in a [`MovingTrunkReplayPlan`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannedReplayStep {
    pub step_index: usize,
    pub original_drv_id: String,
    pub mode: DerivationStepMode,
    pub action: ReplayStepAction,
}

/// Deterministic floating-tip derivation scheduled on top of a candidate's realized tree.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannedFloatingTip {
    pub drv_id: String,
    pub parent_tree_id: String,
    pub recipe_digest: String,
    pub tool_closure_digest: String,
    pub dequeue_on_failure: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tip_name: Option<String>,
}

/// Result of planning a candidate's derivation replay onto the current moving trunk.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MovingTrunkReplayPlan {
    pub candidate_id: CandidateId,
    pub trunk_tree_id: String,
    pub steps: Vec<PlannedReplayStep>,
    pub replayed_count: usize,
    pub reused_count: usize,
    pub realized_tree_id: Option<String>,
    pub ci_decision: Option<ReplayCiDecision>,
    pub first_floating_tip: Option<PlannedFloatingTip>,
}

/// Plan the deterministic replay of a queued candidate's derivation chain onto
/// `state.trunk_tree_id`, checking concurrent-rename conflicts fail-closed and
/// computing early-cutoff CI reuse against `state.ci_cache`.
// r[impl derive.train.replay_merge]
// r[impl derive.train.early_cutoff_ci]
pub fn plan_moving_trunk_replay(
    state: &ReplayTrainState,
    candidate_id: &CandidateId,
    observed_step_trees: &BTreeMap<String, String>,
) -> Result<MovingTrunkReplayPlan, ReplayTrainError> {
    validate_digest(&state.trunk_tree_id, "state.trunk_tree_id")?;
    for (drv_id, tree_id) in observed_step_trees {
        validate_digest(drv_id, "observed_step_trees.key")?;
        validate_digest(tree_id, "observed_step_trees.value")?;
    }
    let Some(candidate) = state
        .queue
        .iter()
        .find(|item| &item.candidate_id == candidate_id)
    else {
        return Err(ReplayTrainError::UnknownCandidate {
            candidate_id: candidate_id.clone(),
        });
    };
    candidate.validate()?;
    check_concurrent_rename_conflicts(&state.trunk_renames, candidate)?;

    let mut planned_steps = Vec::with_capacity(candidate.derivations.len());
    let mut replayed_count: usize = 0;
    let mut reused_count: usize = 0;
    let mut current_parent: Option<String> = Some(state.trunk_tree_id.clone());
    let mut prev_original_tree: &str = candidate.base_tree_id.as_str();

    for (idx, step) in candidate.derivations.iter().enumerate() {
        let Some(active_parent) = current_parent.clone() else {
            replayed_count = replayed_count.saturating_add(1);
            planned_steps.push(PlannedReplayStep {
                step_index: idx,
                original_drv_id: step.drv_id.clone(),
                mode: step.mode,
                action: ReplayStepAction::PendingUpstream,
            });
            prev_original_tree = step.tree_id.as_str();
            continue;
        };

        let new_parents = rebased_parents(step, prev_original_tree, &active_parent)?;
        let new_drv_id = DerivationStep::compute_drv_id(
            &new_parents,
            &step.recipe_digest,
            &step.tool_closure_digest,
            step.mode,
        )?;

        if new_drv_id == step.drv_id {
            if let Some(observed) = observed_step_trees.get(&new_drv_id)
                && observed != &step.tree_id
            {
                return Err(ReplayTrainError::ReplayEquivocation {
                    drv_id: new_drv_id,
                    expected_tree_id: step.tree_id.clone(),
                    observed_tree_id: observed.clone(),
                });
            }
            reused_count = reused_count.saturating_add(1);
            current_parent = Some(step.tree_id.clone());
            planned_steps.push(PlannedReplayStep {
                step_index: idx,
                original_drv_id: step.drv_id.clone(),
                mode: step.mode,
                action: ReplayStepAction::ReuseUnchangedStep {
                    drv_id: new_drv_id,
                    reused_tree_id: step.tree_id.clone(),
                },
            });
            prev_original_tree = step.tree_id.as_str();
            continue;
        }

        if step.mode == DerivationStepMode::FodInference {
            let Some(pinned) = &step.expected_tree_id else {
                return Err(ReplayTrainError::UnpinnedFodOutput);
            };
            reused_count = reused_count.saturating_add(1);
            current_parent = Some(pinned.clone());
            planned_steps.push(PlannedReplayStep {
                step_index: idx,
                original_drv_id: step.drv_id.clone(),
                mode: step.mode,
                action: ReplayStepAction::ReuseFodPinned {
                    new_drv_id,
                    pinned_tree_id: pinned.clone(),
                },
            });
            prev_original_tree = step.tree_id.as_str();
            continue;
        }

        let observed = observed_step_trees.get(&new_drv_id).cloned();
        replayed_count = replayed_count.saturating_add(1);
        current_parent = observed.clone();
        planned_steps.push(PlannedReplayStep {
            step_index: idx,
            original_drv_id: step.drv_id.clone(),
            mode: step.mode,
            action: ReplayStepAction::ReplayStep {
                new_drv_id,
                new_parent_tree_ids: new_parents,
                observed_tree_id: observed,
            },
        });
        prev_original_tree = step.tree_id.as_str();
    }

    let ci_decision = current_parent
        .as_deref()
        .map(|tree_id| decide_ci_early_cutoff(&state.ci_cache, tree_id));

    let first_floating_tip = match current_parent.as_deref() {
        Some(realized_tree) => state
            .floating_tips
            .iter()
            .find(|tip| tip.branch_ref == candidate.branch_ref)
            .map(|tip| {
                let drv_id = tip.compute_drv_id(realized_tree)?;
                Ok(PlannedFloatingTip {
                    drv_id,
                    parent_tree_id: realized_tree.to_string(),
                    recipe_digest: tip.recipe_digest.clone(),
                    tool_closure_digest: tip.tool_closure_digest.clone(),
                    dequeue_on_failure: tip.dequeue_on_failure,
                    tip_name: tip.tip_name.clone(),
                })
            })
            .transpose()?,
        None => None,
    };

    Ok(MovingTrunkReplayPlan {
        candidate_id: candidate_id.clone(),
        trunk_tree_id: state.trunk_tree_id.clone(),
        steps: planned_steps,
        replayed_count,
        reused_count,
        realized_tree_id: current_parent,
        ci_decision,
        first_floating_tip,
    })
}

/// Observed sandbox outcome for one floating guardrail tip execution.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum FloatingTipExecution {
    Succeeded {
        drv_id: String,
        output_tree_id: String,
    },
    Failed {
        drv_id: String,
        exit_code: i32,
        diagnostic: String,
    },
}

/// Result of evaluating all applicable floating guardrail tips for a queued candidate.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FloatingTipOutcome {
    /// Every applicable floating tip passed; includes post-tip early-cutoff CI decision.
    Passed {
        candidate_id: CandidateId,
        final_tree_id: String,
        applied_tip_drvs: Vec<String>,
        ci_decision: ReplayCiDecision,
    },
    /// A floating tip with `dequeue_on_failure = true` failed and the candidate
    /// was automatically removed from the train queue.
    DequeuedOnFailure {
        candidate_id: CandidateId,
        failed_drv_id: String,
        tip_recipe_digest: String,
        exit_code: i32,
        diagnostic: String,
    },
    /// A floating tip with `dequeue_on_failure = false` failed; candidate remains
    /// blocked fail-closed in the queue.
    BlockedOnFailure {
        candidate_id: CandidateId,
        failed_drv_id: String,
        tip_recipe_digest: String,
        exit_code: i32,
        diagnostic: String,
    },
}

/// Evaluate all branch-matching floating guardrail tips in order on top of
/// `realized_candidate_tree_id`.
///
/// - Enforces concurrent-rename conflict checks fail-closed.
/// - Requires a valid sandbox execution observation for every applicable tip.
/// - Automatically dequeues the candidate and emits
///   [`FloatingTipOutcome::DequeuedOnFailure`] when a failing tip sets
///   `dequeue_on_failure == true`.
/// - On full pass, checks `state.ci_cache` against the final post-tip `tree_id`
///   for BLAKE3 early-cutoff CI reuse.
// r[impl derive.train.floating_tips]
// r[impl derive.train.early_cutoff_ci]
pub fn evaluate_floating_tip_replay(
    state: &mut ReplayTrainState,
    candidate_id: &CandidateId,
    realized_candidate_tree_id: &str,
    tip_executions: &BTreeMap<String, FloatingTipExecution>,
) -> Result<FloatingTipOutcome, ReplayTrainError> {
    validate_digest(realized_candidate_tree_id, "realized_candidate_tree_id")?;

    let candidate_branch = {
        let Some(candidate) = state
            .queue
            .iter()
            .find(|item| &item.candidate_id == candidate_id)
        else {
            return Err(ReplayTrainError::UnknownCandidate {
                candidate_id: candidate_id.clone(),
            });
        };
        candidate.validate()?;
        check_concurrent_rename_conflicts(&state.trunk_renames, candidate)?;
        candidate.branch_ref.clone()
    };

    let matching_tips: Vec<FloatingTipSpec> = state
        .floating_tips
        .iter()
        .filter(|tip| tip.branch_ref == candidate_branch)
        .cloned()
        .collect();

    let mut current_tree_id = realized_candidate_tree_id.to_string();
    let mut applied_tip_drvs = Vec::with_capacity(matching_tips.len());

    for tip in &matching_tips {
        let expected_drv_id = tip.compute_drv_id(&current_tree_id)?;
        let Some(execution) = tip_executions.get(&expected_drv_id) else {
            return Err(ReplayTrainError::MissingFloatingTipExecution {
                drv_id: expected_drv_id,
            });
        };

        match execution {
            FloatingTipExecution::Succeeded {
                drv_id,
                output_tree_id,
            } => {
                if drv_id != &expected_drv_id {
                    return Err(ReplayTrainError::DrvIdMismatch {
                        expected: expected_drv_id,
                        actual: drv_id.clone(),
                    });
                }
                validate_digest(output_tree_id, "floating_tip.output_tree_id")?;
                applied_tip_drvs.push(expected_drv_id);
                current_tree_id = output_tree_id.clone();
            }
            FloatingTipExecution::Failed {
                drv_id,
                exit_code,
                diagnostic,
            } => {
                if drv_id != &expected_drv_id {
                    return Err(ReplayTrainError::DrvIdMismatch {
                        expected: expected_drv_id,
                        actual: drv_id.clone(),
                    });
                }
                validate_diagnostic(diagnostic)?;
                if tip.dequeue_on_failure {
                    let _ = state.dequeue_candidate(candidate_id);
                    return Ok(FloatingTipOutcome::DequeuedOnFailure {
                        candidate_id: candidate_id.clone(),
                        failed_drv_id: expected_drv_id,
                        tip_recipe_digest: tip.recipe_digest.clone(),
                        exit_code: *exit_code,
                        diagnostic: diagnostic.clone(),
                    });
                }
                return Ok(FloatingTipOutcome::BlockedOnFailure {
                    candidate_id: candidate_id.clone(),
                    failed_drv_id: expected_drv_id,
                    tip_recipe_digest: tip.recipe_digest.clone(),
                    exit_code: *exit_code,
                    diagnostic: diagnostic.clone(),
                });
            }
        }
    }

    let ci_decision = decide_ci_early_cutoff(&state.ci_cache, &current_tree_id);
    Ok(FloatingTipOutcome::Passed {
        candidate_id: candidate_id.clone(),
        final_tree_id: current_tree_id,
        applied_tip_drvs,
        ci_decision,
    })
}

/// Evaluate early-cutoff CI reuse for a canonical `tree_id` against `ci_cache`.
// r[impl derive.train.early_cutoff_ci]
#[must_use]
pub fn decide_ci_early_cutoff(ci_cache: &VerifiedTreeCiCache, tree_id: &str) -> ReplayCiDecision {
    match ci_cache.lookup_verified_pass(tree_id) {
        Some(receipt) => ReplayCiDecision::ReuseEarlyCutoff {
            tree_id: tree_id.to_string(),
            receipt_digest: receipt.receipt_digest.clone(),
        },
        None => ReplayCiDecision::RunCi {
            tree_id: tree_id.to_string(),
        },
    }
}

/// Fail-closed detection of concurrent rename conflicts between landed trunk
/// renames and a queued candidate's declared renames or residual path edits.
// r[impl derive.train.replay_merge]
pub fn check_concurrent_rename_conflicts(
    trunk_renames: &[PathRename],
    candidate: &ReplayTrainCandidate,
) -> Result<(), ReplayTrainError> {
    for trunk in trunk_renames {
        trunk.validate()?;
        for cand in &candidate.renames {
            cand.validate()?;
            if trunk.from_path == cand.from_path && trunk.to_path != cand.to_path {
                return Err(ReplayTrainError::ConcurrentRenameConflict {
                    candidate_id: candidate.candidate_id.clone(),
                    path: trunk.from_path.clone(),
                    trunk_target: trunk.to_path.clone(),
                    candidate_target: cand.to_path.clone(),
                    reason: "divergent rename of the same source path",
                });
            }
            if trunk.to_path == cand.to_path && trunk.from_path != cand.from_path {
                return Err(ReplayTrainError::ConcurrentRenameConflict {
                    candidate_id: candidate.candidate_id.clone(),
                    path: trunk.to_path.clone(),
                    trunk_target: trunk.from_path.clone(),
                    candidate_target: cand.from_path.clone(),
                    reason: "two distinct source paths renamed to the same destination",
                });
            }
            if trunk.from_path == cand.to_path && trunk.to_path == cand.from_path {
                return Err(ReplayTrainError::ConcurrentRenameConflict {
                    candidate_id: candidate.candidate_id.clone(),
                    path: trunk.from_path.clone(),
                    trunk_target: trunk.to_path.clone(),
                    candidate_target: cand.to_path.clone(),
                    reason: "cyclic swap rename conflict between trunk and candidate",
                });
            }
        }

        let has_residual_step = candidate
            .derivations
            .iter()
            .any(|step| step.mode == DerivationStepMode::PijulResidual);
        if has_residual_step && candidate.residual_paths.contains(&trunk.from_path) {
            return Err(ReplayTrainError::ConcurrentRenameConflict {
                candidate_id: candidate.candidate_id.clone(),
                path: trunk.from_path.clone(),
                trunk_target: trunk.to_path.clone(),
                candidate_target: trunk.from_path.clone(),
                reason: "pijul_residual edit targets a path concurrently renamed on trunk",
            });
        }
    }
    Ok(())
}

fn validate_digest(value: &str, field: &str) -> Result<(), ReplayTrainError> {
    if !is_canonical_blake3_hex(value) {
        return Err(ReplayTrainError::InvalidDigest {
            field: field.to_string(),
        });
    }
    Ok(())
}

fn validate_parent_tree_ids(parents: &[String]) -> Result<(), ReplayTrainError> {
    if parents.len() > MAX_DERIVATION_PARENTS {
        return Err(ReplayTrainError::TooManyParents {
            count: parents.len(),
            max: MAX_DERIVATION_PARENTS,
        });
    }
    let mut prev: Option<&str> = None;
    for parent in parents {
        validate_digest(parent, "parent_tree_ids")?;
        if let Some(last) = prev
            && parent.as_str() <= last
        {
            return Err(ReplayTrainError::UnsortedOrDuplicateParents);
        }
        prev = Some(parent.as_str());
    }
    Ok(())
}

fn validate_branch_ref(branch_ref: &str) -> Result<(), ReplayTrainError> {
    if branch_ref.is_empty() {
        return Err(ReplayTrainError::InvalidBranchRef {
            reason: "branch_ref must not be empty",
        });
    }
    if branch_ref.len() > MAX_BRANCH_REF_BYTES {
        return Err(ReplayTrainError::InvalidBranchRef {
            reason: "branch_ref exceeds 256-byte bound",
        });
    }
    if branch_ref.contains("..")
        || branch_ref.starts_with('/')
        || branch_ref.ends_with('/')
        || branch_ref
            .bytes()
            .any(|byte| byte <= b' ' || byte == 0x7f || byte == b'\\')
    {
        return Err(ReplayTrainError::InvalidBranchRef {
            reason: "branch_ref contains forbidden characters or traversal sequence",
        });
    }
    Ok(())
}

fn validate_tip_name(name: &str) -> Result<(), ReplayTrainError> {
    if name.is_empty() || name.len() > MAX_TIP_NAME_BYTES {
        return Err(ReplayTrainError::InvalidTipName {
            reason: "tip_name must be 1..=128 bytes",
        });
    }
    if name.bytes().any(|byte| byte < b' ' || byte == 0x7f) {
        return Err(ReplayTrainError::InvalidTipName {
            reason: "tip_name must not contain control characters",
        });
    }
    Ok(())
}

fn validate_relative_path(path: &str, field: &'static str) -> Result<(), ReplayTrainError> {
    if path.is_empty() || path.len() > MAX_PATH_BYTES {
        return Err(ReplayTrainError::InvalidPath {
            field,
            reason: "path must be 1..=512 bytes",
        });
    }
    if path.starts_with('/')
        || path.ends_with('/')
        || path.contains('\\')
        || path
            .split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
        || path.bytes().any(|byte| byte < b' ' || byte == 0x7f)
    {
        return Err(ReplayTrainError::InvalidPath {
            field,
            reason: "path must be a normalized relative path without control characters",
        });
    }
    Ok(())
}

fn validate_diagnostic(diagnostic: &str) -> Result<(), ReplayTrainError> {
    if diagnostic.is_empty() || diagnostic.len() > MAX_DIAGNOSTIC_BYTES {
        return Err(ReplayTrainError::InvalidDiagnostic {
            reason: "diagnostic must be 1..=512 bytes",
        });
    }
    if diagnostic.as_bytes().contains(&0) {
        return Err(ReplayTrainError::InvalidDiagnostic {
            reason: "diagnostic must not contain NUL bytes",
        });
    }
    Ok(())
}

fn compute_ci_receipt_digest(
    tree_id: &str,
    gate_suite_digest: &str,
    passed: bool,
) -> Result<String, ReplayTrainError> {
    let mut framed = Vec::new();
    push_framed_bytes(&mut framed, VERIFIED_CI_RECEIPT_DOMAIN.as_bytes(), "domain")
        .map_err(|_| ReplayTrainError::EncodingFailed)?;
    push_framed_bytes(&mut framed, tree_id.as_bytes(), "tree_id")
        .map_err(|_| ReplayTrainError::EncodingFailed)?;
    push_framed_bytes(
        &mut framed,
        gate_suite_digest.as_bytes(),
        "gate_suite_digest",
    )
    .map_err(|_| ReplayTrainError::EncodingFailed)?;
    let pass_flag: &[u8] = if passed { b"1" } else { b"0" };
    push_framed_bytes(&mut framed, pass_flag, "passed")
        .map_err(|_| ReplayTrainError::EncodingFailed)?;
    Ok(blake3::hash(&framed).to_hex().to_string())
}

fn rebased_parents(
    step: &DerivationStep,
    previous_original_tree: &str,
    current_parent_tree: &str,
) -> Result<Vec<String>, ReplayTrainError> {
    let mut set = BTreeSet::new();
    for parent in &step.parent_tree_ids {
        if parent == previous_original_tree {
            set.insert(current_parent_tree.to_string());
        } else {
            set.insert(parent.clone());
        }
    }
    if set.is_empty() {
        set.insert(current_parent_tree.to_string());
    }
    let parents: Vec<String> = set.into_iter().collect();
    validate_parent_tree_ids(&parents)?;
    Ok(parents)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn hex(ch: char) -> String {
        ch.to_string().repeat(BLAKE3_HEX_LEN)
    }

    fn cid(label: &str) -> CandidateId {
        CandidateId::new(label).unwrap_or_else(|_| unreachable!())
    }

    fn hermetic_step(
        parent: &str,
        recipe: &str,
        tool: &str,
        tree: &str,
    ) -> Result<DerivationStep, ReplayTrainError> {
        DerivationStep::new(
            vec![parent.to_string()],
            tree.to_string(),
            DerivationStepMode::HermeticRecipe,
            recipe.to_string(),
            tool.to_string(),
            None,
        )
    }

    fn residual_step(
        parent: &str,
        recipe: &str,
        tool: &str,
        tree: &str,
    ) -> Result<DerivationStep, ReplayTrainError> {
        DerivationStep::new(
            vec![parent.to_string()],
            tree.to_string(),
            DerivationStepMode::PijulResidual,
            recipe.to_string(),
            tool.to_string(),
            None,
        )
    }

    // r[verify derive.train.early_cutoff_ci]
    // r[verify derive.train.replay_merge]
    #[test]
    fn moving_trunk_early_cutoff_ci_reuse_hit_vs_miss() -> Result<(), ReplayTrainError> {
        let base_t0 = hex('0');
        let moved_trunk_t1 = hex('1');
        let recipe_fmt = hex('2');
        let tool_fmt = hex('3');
        let gate_suite = hex('9');
        let converged_tree = hex('a');
        let novel_tree = hex('b');

        let mut train = ReplayTrainState::new("refs/heads/main", &base_t0, Vec::new())?;
        let receipt = VerifiedCiReceipt::issue(&converged_tree, &gate_suite, true)?;
        let expected_receipt_digest = receipt.receipt_digest.clone();
        train.record_verified_ci(receipt)?;

        let step_a = hermetic_step(&base_t0, &recipe_fmt, &tool_fmt, &converged_tree)?;
        let cand_hit = ReplayTrainCandidate {
            candidate_id: cid("cand-hit"),
            branch_ref: "refs/heads/main".to_string(),
            base_tree_id: base_t0.clone(),
            derivations: vec![step_a.clone()],
            pre_verified_tree_id: Some(converged_tree.clone()),
            renames: Vec::new(),
            residual_paths: BTreeSet::new(),
        };
        let cand_miss = ReplayTrainCandidate {
            candidate_id: cid("cand-miss"),
            branch_ref: "refs/heads/main".to_string(),
            base_tree_id: base_t0,
            derivations: vec![step_a],
            pre_verified_tree_id: None,
            renames: Vec::new(),
            residual_paths: BTreeSet::new(),
        };
        train.enqueue(cand_hit)?;
        train.enqueue(cand_miss)?;

        // Trunk advances before either candidate lands.
        train.advance_trunk(&moved_trunk_t1, Vec::new())?;
        let rebased_drv = DerivationStep::compute_drv_id(
            &[moved_trunk_t1],
            &recipe_fmt,
            &tool_fmt,
            DerivationStepMode::HermeticRecipe,
        )?;

        // Case 1 (Hit): replaying onto moved trunk converges to already-verified tree_id.
        let mut observed_hit = BTreeMap::new();
        observed_hit.insert(rebased_drv.clone(), converged_tree.clone());
        let plan_hit = plan_moving_trunk_replay(&train, &cid("cand-hit"), &observed_hit)?;
        assert_eq!(plan_hit.replayed_count, 1);
        assert_eq!(
            plan_hit.realized_tree_id.as_deref(),
            Some(converged_tree.as_str())
        );
        assert_eq!(
            plan_hit.ci_decision,
            Some(ReplayCiDecision::ReuseEarlyCutoff {
                tree_id: converged_tree,
                receipt_digest: expected_receipt_digest,
            })
        );

        // Case 2 (Miss): replaying onto moved trunk yields a novel tree_id -> RunCi.
        let mut observed_miss = BTreeMap::new();
        observed_miss.insert(rebased_drv, novel_tree.clone());
        let plan_miss = plan_moving_trunk_replay(&train, &cid("cand-miss"), &observed_miss)?;
        assert_eq!(
            plan_miss.realized_tree_id.as_deref(),
            Some(novel_tree.as_str())
        );
        assert_eq!(
            plan_miss.ci_decision,
            Some(ReplayCiDecision::RunCi {
                tree_id: novel_tree,
            })
        );
        Ok(())
    }

    // r[verify derive.train.replay_merge]
    #[test]
    fn multi_agent_concurrent_rename_replay_and_fail_closed_conflicts()
    -> Result<(), ReplayTrainError> {
        let base_t0 = hex('0');
        let agent_a_trunk_t1 = hex('1');
        let recipe_codemod = hex('4');
        let tool_codemod = hex('5');
        let replayed_tree_t2 = hex('6');
        let residual_recipe = hex('7');
        let pijul_tool = hex('8');

        let mut train = ReplayTrainState::new("refs/heads/main", &base_t0, Vec::new())?;

        // Agent A lands on trunk, renaming `crates/core/old_name.rs` -> `crates/core/new_name.rs`.
        train.advance_trunk(
            &agent_a_trunk_t1,
            vec![PathRename::new(
                "crates/core/old_name.rs",
                "crates/core/new_name.rs",
            )?],
        )?;

        // Agent B submits a hermetic semantic codemod renaming an unrelated file cleanly.
        let agent_b_step = hermetic_step(&base_t0, &recipe_codemod, &tool_codemod, &hex('c'))?;
        let agent_b = ReplayTrainCandidate {
            candidate_id: cid("agent-b-hermetic"),
            branch_ref: "refs/heads/main".to_string(),
            base_tree_id: base_t0.clone(),
            derivations: vec![agent_b_step],
            pre_verified_tree_id: None,
            renames: vec![PathRename::new(
                "crates/ui/widget_old.rs",
                "crates/ui/widget_new.rs",
            )?],
            residual_paths: BTreeSet::new(),
        };
        train.enqueue(agent_b)?;

        let b_rebased_drv = DerivationStep::compute_drv_id(
            &[agent_a_trunk_t1],
            &recipe_codemod,
            &tool_codemod,
            DerivationStepMode::HermeticRecipe,
        )?;
        let mut observed_b = BTreeMap::new();
        observed_b.insert(b_rebased_drv, replayed_tree_t2.clone());
        let plan_b = plan_moving_trunk_replay(&train, &cid("agent-b-hermetic"), &observed_b)?;
        assert_eq!(
            plan_b.realized_tree_id.as_deref(),
            Some(replayed_tree_t2.as_str())
        );

        // Agent C attempts a divergent rename of the same source path -> fail closed!
        let agent_c_step = hermetic_step(&base_t0, &recipe_codemod, &tool_codemod, &hex('d'))?;
        let agent_c = ReplayTrainCandidate {
            candidate_id: cid("agent-c-divergent-rename"),
            branch_ref: "refs/heads/main".to_string(),
            base_tree_id: base_t0.clone(),
            derivations: vec![agent_c_step],
            pre_verified_tree_id: None,
            renames: vec![PathRename::new(
                "crates/core/old_name.rs",
                "crates/core/conflicting_name.rs",
            )?],
            residual_paths: BTreeSet::new(),
        };
        train.enqueue(agent_c)?;
        let err_c =
            plan_moving_trunk_replay(&train, &cid("agent-c-divergent-rename"), &BTreeMap::new());
        assert!(matches!(
            err_c,
            Err(ReplayTrainError::ConcurrentRenameConflict {
                path,
                ..
            }) if path == "crates/core/old_name.rs"
        ));

        // Agent D submits a PijulResidual directly editing the stale pre-rename path -> fail closed!
        let agent_d_step = residual_step(&base_t0, &residual_recipe, &pijul_tool, &hex('e'))?;
        let mut residual_paths = BTreeSet::new();
        residual_paths.insert("crates/core/old_name.rs".to_string());
        let agent_d = ReplayTrainCandidate {
            candidate_id: cid("agent-d-stale-residual"),
            branch_ref: "refs/heads/main".to_string(),
            base_tree_id: base_t0,
            derivations: vec![agent_d_step],
            pre_verified_tree_id: None,
            renames: Vec::new(),
            residual_paths,
        };
        train.enqueue(agent_d)?;
        let err_d =
            plan_moving_trunk_replay(&train, &cid("agent-d-stale-residual"), &BTreeMap::new());
        assert!(matches!(
            err_d,
            Err(ReplayTrainError::ConcurrentRenameConflict {
                path,
                ..
            }) if path == "crates/core/old_name.rs"
        ));
        Ok(())
    }

    // r[verify derive.train.floating_tips]
    // r[verify derive.train.early_cutoff_ci]
    #[test]
    fn failing_floating_tip_dequeues_candidate_and_passing_tip_reuses_ci()
    -> Result<(), ReplayTrainError> {
        let base_t0 = hex('0');
        let cand_tree = hex('1');
        let fmt_tree = hex('2');
        let fmt_recipe = hex('3');
        let fmt_tool = hex('4');
        let octet_recipe = hex('5');
        let octet_tool = hex('6');
        let gate_suite = hex('9');

        let tip_fmt = FloatingTipSpec::new("refs/heads/main", &fmt_recipe, &fmt_tool, true)?
            .with_tip_name("rustfmt")?;
        let tip_octet = FloatingTipSpec::new("refs/heads/main", &octet_recipe, &octet_tool, true)?
            .with_tip_name("octet-check")?;

        let mut train = ReplayTrainState::new(
            "refs/heads/main",
            &base_t0,
            vec![tip_fmt.clone(), tip_octet.clone()],
        )?;

        // Pre-populate CI cache for the formatted + checked final tree.
        let receipt = VerifiedCiReceipt::issue(&fmt_tree, &gate_suite, true)?;
        let expected_receipt_digest = receipt.receipt_digest.clone();
        train.record_verified_ci(receipt)?;

        let step = hermetic_step(&base_t0, &hex('a'), &hex('b'), &cand_tree)?;
        let cand_fail = ReplayTrainCandidate {
            candidate_id: cid("cand-octet-fail"),
            branch_ref: "refs/heads/main".to_string(),
            base_tree_id: base_t0.clone(),
            derivations: vec![step.clone()],
            pre_verified_tree_id: None,
            renames: Vec::new(),
            residual_paths: BTreeSet::new(),
        };
        let cand_pass = ReplayTrainCandidate {
            candidate_id: cid("cand-tips-pass"),
            branch_ref: "refs/heads/main".to_string(),
            base_tree_id: base_t0,
            derivations: vec![step],
            pre_verified_tree_id: None,
            renames: Vec::new(),
            residual_paths: BTreeSet::new(),
        };
        train.enqueue(cand_fail)?;
        train.enqueue(cand_pass)?;

        let fmt_drv = tip_fmt.compute_drv_id(&cand_tree)?;
        let octet_drv = tip_octet.compute_drv_id(&fmt_tree)?;

        // Failing octet floating tip automatically dequeues `cand-octet-fail`.
        let mut fail_execs = BTreeMap::new();
        fail_execs.insert(
            fmt_drv.clone(),
            FloatingTipExecution::Succeeded {
                drv_id: fmt_drv.clone(),
                output_tree_id: fmt_tree.clone(),
            },
        );
        fail_execs.insert(
            octet_drv.clone(),
            FloatingTipExecution::Failed {
                drv_id: octet_drv.clone(),
                exit_code: 1,
                diagnostic: "octet rule violation: forbidden unwrap_used".to_string(),
            },
        );
        let outcome_fail = evaluate_floating_tip_replay(
            &mut train,
            &cid("cand-octet-fail"),
            &cand_tree,
            &fail_execs,
        )?;
        assert_eq!(
            outcome_fail,
            FloatingTipOutcome::DequeuedOnFailure {
                candidate_id: cid("cand-octet-fail"),
                failed_drv_id: octet_drv.clone(),
                tip_recipe_digest: octet_recipe,
                exit_code: 1,
                diagnostic: "octet rule violation: forbidden unwrap_used".to_string(),
            }
        );
        // Verify candidate was automatically removed from queue.
        assert_eq!(train.queue.len(), 1);
        assert_eq!(
            train.queue.first().map(|c| c.candidate_id.as_str()),
            Some("cand-tips-pass")
        );

        // Passing floating tips converge to cached `fmt_tree` and hit CI early cutoff!
        let mut pass_execs = BTreeMap::new();
        pass_execs.insert(
            fmt_drv.clone(),
            FloatingTipExecution::Succeeded {
                drv_id: fmt_drv.clone(),
                output_tree_id: fmt_tree.clone(),
            },
        );
        pass_execs.insert(
            octet_drv.clone(),
            FloatingTipExecution::Succeeded {
                drv_id: octet_drv.clone(),
                output_tree_id: fmt_tree.clone(),
            },
        );
        let outcome_pass = evaluate_floating_tip_replay(
            &mut train,
            &cid("cand-tips-pass"),
            &cand_tree,
            &pass_execs,
        )?;
        assert_eq!(
            outcome_pass,
            FloatingTipOutcome::Passed {
                candidate_id: cid("cand-tips-pass"),
                final_tree_id: fmt_tree.clone(),
                applied_tip_drvs: vec![fmt_drv, octet_drv],
                ci_decision: ReplayCiDecision::ReuseEarlyCutoff {
                    tree_id: fmt_tree,
                    receipt_digest: expected_receipt_digest,
                },
            }
        );
        Ok(())
    }

    // r[verify derive.train.floating_tips]
    // r[verify derive.train.early_cutoff_ci]
    #[test]
    fn rejects_invalid_floating_tip_schema_uppercase_digests_and_tampered_ci_receipts() {
        // Wrong schema version fails closed.
        let bad_schema = FloatingTipSpec {
            schema_version: "cairn.floating-tip.v0".to_string(),
            recipe_digest: hex('1'),
            tool_closure_digest: hex('2'),
            branch_ref: "refs/heads/main".to_string(),
            dequeue_on_failure: true,
            tip_name: None,
        };
        assert!(matches!(
            bad_schema.validate(),
            Err(ReplayTrainError::InvalidSchemaVersion { .. })
        ));

        // Uppercase hex digest fails closed.
        let upper = FloatingTipSpec::new("refs/heads/main", hex('A'), hex('2'), true);
        assert!(matches!(upper, Err(ReplayTrainError::InvalidDigest { .. })));

        // Tampered CI receipt fails closed and is never reused.
        let mut receipt =
            VerifiedCiReceipt::issue(hex('1'), hex('2'), true).unwrap_or_else(|_| unreachable!());
        receipt.passed = false;
        assert!(matches!(
            receipt.validate(),
            Err(ReplayTrainError::TamperedCiReceipt { .. })
        ));

        let mut cache = VerifiedTreeCiCache::new();
        assert!(matches!(
            cache.insert(receipt),
            Err(ReplayTrainError::TamperedCiReceipt { .. })
        ));

        // A valid failing CI receipt must never trigger ReuseEarlyCutoff.
        let failed_receipt =
            VerifiedCiReceipt::issue(hex('3'), hex('4'), false).unwrap_or_else(|_| unreachable!());
        assert!(cache.insert(failed_receipt).is_ok());
        assert_eq!(
            decide_ci_early_cutoff(&cache, &hex('3')),
            ReplayCiDecision::RunCi { tree_id: hex('3') }
        );
    }

    // r[verify derive.train.floating_tips]
    // r[verify derive.train.replay_merge]
    #[test]
    fn floating_tip_blocked_on_failure_missing_exec_and_destination_swap_conflicts()
    -> Result<(), ReplayTrainError> {
        let base_t0 = hex('0');
        let cand_tree = hex('1');
        let tip_recipe = hex('2');
        let tip_tool = hex('3');

        let tip_no_dequeue =
            FloatingTipSpec::new("refs/heads/main", &tip_recipe, &tip_tool, false)?;
        let mut train =
            ReplayTrainState::new("refs/heads/main", &base_t0, vec![tip_no_dequeue.clone()])?;
        let step = hermetic_step(&base_t0, &hex('4'), &hex('5'), &cand_tree)?;
        train.enqueue(ReplayTrainCandidate {
            candidate_id: cid("cand-block"),
            branch_ref: "refs/heads/main".to_string(),
            base_tree_id: base_t0.clone(),
            derivations: vec![step.clone()],
            pre_verified_tree_id: None,
            renames: Vec::new(),
            residual_paths: BTreeSet::new(),
        })?;

        let tip_drv = tip_no_dequeue.compute_drv_id(&cand_tree)?;

        // Missing execution result fails closed.
        let missing_err = evaluate_floating_tip_replay(
            &mut train,
            &cid("cand-block"),
            &cand_tree,
            &BTreeMap::new(),
        );
        assert_eq!(
            missing_err,
            Err(ReplayTrainError::MissingFloatingTipExecution {
                drv_id: tip_drv.clone(),
            })
        );

        // Failing tip with dequeue_on_failure = false blocks without removing from queue.
        let mut execs = BTreeMap::new();
        execs.insert(
            tip_drv.clone(),
            FloatingTipExecution::Failed {
                drv_id: tip_drv.clone(),
                exit_code: 2,
                diagnostic: "basalt policy drift detected".to_string(),
            },
        );
        let outcome =
            evaluate_floating_tip_replay(&mut train, &cid("cand-block"), &cand_tree, &execs)?;
        assert_eq!(
            outcome,
            FloatingTipOutcome::BlockedOnFailure {
                candidate_id: cid("cand-block"),
                failed_drv_id: tip_drv,
                tip_recipe_digest: tip_recipe,
                exit_code: 2,
                diagnostic: "basalt policy drift detected".to_string(),
            }
        );
        assert_eq!(train.queue.len(), 1);

        // Convergent destination collision (`trunk: a -> x`, `candidate: b -> x`) fails closed.
        train.advance_trunk(hex('8'), vec![PathRename::new("src/a.rs", "src/x.rs")?])?;
        train.enqueue(ReplayTrainCandidate {
            candidate_id: cid("cand-dest-collision"),
            branch_ref: "refs/heads/main".to_string(),
            base_tree_id: base_t0.clone(),
            derivations: vec![step.clone()],
            pre_verified_tree_id: None,
            renames: vec![PathRename::new("src/b.rs", "src/x.rs")?],
            residual_paths: BTreeSet::new(),
        })?;
        assert!(matches!(
            plan_moving_trunk_replay(&train, &cid("cand-dest-collision"), &BTreeMap::new()),
            Err(ReplayTrainError::ConcurrentRenameConflict { path, .. }) if path == "src/x.rs"
        ));

        // Cyclic swap collision (`trunk: a -> x`, `candidate: x -> a`) fails closed.
        train.enqueue(ReplayTrainCandidate {
            candidate_id: cid("cand-swap"),
            branch_ref: "refs/heads/main".to_string(),
            base_tree_id: base_t0,
            derivations: vec![step],
            pre_verified_tree_id: None,
            renames: vec![PathRename::new("src/x.rs", "src/a.rs")?],
            residual_paths: BTreeSet::new(),
        })?;
        assert!(matches!(
            plan_moving_trunk_replay(&train, &cid("cand-swap"), &BTreeMap::new()),
            Err(ReplayTrainError::ConcurrentRenameConflict { path, .. }) if path == "src/a.rs"
        ));
        Ok(())
    }
}
