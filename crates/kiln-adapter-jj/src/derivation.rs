//! Purely-functional commit-derivation recording, receipt verification,
//! intent-preserving Jujutsu rebase replay planning, and BLAKE3 `tree_id`
//! early-cutoff short-circuiting.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use kiln_ci_core::source::valid_jujutsu_change_id;
use kiln_codec::identity_from_bytes;
use kiln_types::{is_valid_lowercase_blake3_hex, push_framed_bytes};
use serde::{Deserialize, Serialize};

/// Canonical schema version for commit-derivation records.
pub const COMMIT_DERIVATION_SCHEMA: &str = "mantle.vcs.commit-derivation.v1";
/// Domain tag separating commit-derivation `drv_id` BLAKE3 digests.
pub const COMMIT_DERIVATION_DRV_DOMAIN: &str = "mantle.vcs.drv.v1";
/// Domain tag separating commit-derivation receipt BLAKE3 digests.
pub const COMMIT_DERIVATION_RECEIPT_DOMAIN: &str = "mantle.vcs.receipt.v1";
/// Maximum number of parent `tree_id`s permitted on a single commit derivation.
pub const MAX_DERIVATION_PARENTS: usize = 16;
/// Maximum number of sequential derivations planned in one rebase stack.
pub const MAX_REBASE_CHAIN_STEPS: usize = 256;
/// Maximum number of `drv_id -> tree_id` mappings admitted into a local cache.
pub const MAX_KNOWN_TREE_CACHE_ENTRIES: usize = 4096;

/// First-class execution/determinism boundary of a commit derivation.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommitDerivationMode {
    /// Pure command/AST transform executed in a network-isolated Mantle sandbox.
    HermeticRecipe,
    /// Algebraic hand-authored residual encoded via `kiln-adapter-pijul`.
    PijulResidual,
    /// Fixed-Output Inference Derivation with an explicit pinned `expected_tree_id`.
    FodInference,
}

impl CommitDerivationMode {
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

/// Typed fail-closed error for Jujutsu commit-derivation recording and rebase replay.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JjDerivationError {
    InvalidSchemaVersion {
        actual: String,
    },
    InvalidDigest {
        field: String,
    },
    InvalidCommitId {
        value: String,
    },
    InvalidChangeId {
        value: String,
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
    TamperedTreeId {
        expected: String,
        actual: String,
    },
    TamperedReceipt {
        field: String,
    },
    EquivocationDetected {
        drv_id: String,
        existing_tree_id: String,
        conflicting_tree_id: String,
    },
    CacheBoundExceeded {
        count: usize,
        max: usize,
    },
    EmptyRebaseStack,
    RebaseStackTooLong {
        count: usize,
        max: usize,
    },
    BrokenRebaseChain {
        step_index: usize,
        expected_parent_tree_id: String,
    },
    EncodingFailed,
}

impl fmt::Display for JjDerivationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSchemaVersion { actual } => {
                write!(
                    f,
                    "invalid commit derivation schema_version '{actual}'; expected '{COMMIT_DERIVATION_SCHEMA}'"
                )
            }
            Self::InvalidDigest { field } => {
                write!(
                    f,
                    "field '{field}' must be a canonical lowercase 64-hex BLAKE3 digest"
                )
            }
            Self::InvalidCommitId { value } => {
                write!(f, "invalid jj commit_id '{value}'")
            }
            Self::InvalidChangeId { value } => {
                write!(f, "invalid jj change_id '{value}'")
            }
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
            Self::TamperedTreeId { expected, actual } => {
                write!(
                    f,
                    "tampered tree_id: expected '{expected}', observed '{actual}'"
                )
            }
            Self::TamperedReceipt { field } => {
                write!(f, "commit derivation receipt failed verification on '{field}'")
            }
            Self::EquivocationDetected {
                drv_id,
                existing_tree_id,
                conflicting_tree_id,
            } => {
                write!(
                    f,
                    "equivocation for drv_id '{drv_id}': existing tree_id '{existing_tree_id}' conflicts with '{conflicting_tree_id}'"
                )
            }
            Self::CacheBoundExceeded { count, max } => {
                write!(f, "derivation tree cache size {count} exceeds bound {max}")
            }
            Self::EmptyRebaseStack => write!(f, "rebase stack must contain at least one derivation"),
            Self::RebaseStackTooLong { count, max } => {
                write!(f, "rebase stack length {count} exceeds bound {max}")
            }
            Self::BrokenRebaseChain {
                step_index,
                expected_parent_tree_id,
            } => {
                write!(
                    f,
                    "rebase chain step {step_index} does not reference prior tree_id '{expected_parent_tree_id}'"
                )
            }
            Self::EncodingFailed => write!(f, "failed to encode canonical derivation framing"),
        }
    }
}

impl std::error::Error for JjDerivationError {}

/// Purely-functional commit derivation record stored alongside Jujutsu revisions.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommitDerivationRecord {
    pub schema_version: String,
    pub drv_id: String,
    pub parent_tree_ids: Vec<String>,
    pub tree_id: String,
    pub mode: CommitDerivationMode,
    pub recipe_digest: String,
    pub tool_closure_digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_tree_id: Option<String>,
}

impl CommitDerivationRecord {
    /// Compute the deterministic domain-separated BLAKE3 `drv_id` matching
    /// `kiln-adapter-mantle` (`mantle.vcs.drv.v1`).
    // r[impl derive.vcs.schema]
    pub fn compute_drv_id(
        parent_tree_ids: &[String],
        recipe_digest: &str,
        tool_closure_digest: &str,
        mode: CommitDerivationMode,
    ) -> Result<String, JjDerivationError> {
        validate_parent_tree_ids(parent_tree_ids)?;
        validate_digest(recipe_digest, "recipe_digest")?;
        validate_digest(tool_closure_digest, "tool_closure_digest")?;

        let parent_count = u32::try_from(parent_tree_ids.len())
            .map_err(|_| JjDerivationError::EncodingFailed)?;
        let mut framed = Vec::new();
        push_framed_bytes(&mut framed, COMMIT_DERIVATION_DRV_DOMAIN.as_bytes(), "domain")
            .map_err(|_| JjDerivationError::EncodingFailed)?;
        push_framed_bytes(&mut framed, &parent_count.to_be_bytes(), "parent_count")
            .map_err(|_| JjDerivationError::EncodingFailed)?;
        for parent in parent_tree_ids {
            push_framed_bytes(&mut framed, parent.as_bytes(), "parent_tree_id")
                .map_err(|_| JjDerivationError::EncodingFailed)?;
        }
        push_framed_bytes(&mut framed, recipe_digest.as_bytes(), "recipe_digest")
            .map_err(|_| JjDerivationError::EncodingFailed)?;
        push_framed_bytes(
            &mut framed,
            tool_closure_digest.as_bytes(),
            "tool_closure_digest",
        )
        .map_err(|_| JjDerivationError::EncodingFailed)?;
        push_framed_bytes(&mut framed, mode.as_str().as_bytes(), "mode")
            .map_err(|_| JjDerivationError::EncodingFailed)?;

        let content_id =
            identity_from_bytes(&framed).map_err(|_| JjDerivationError::EncodingFailed)?;
        Ok(content_id.as_str().to_owned())
    }

    /// Construct and validate a [`CommitDerivationRecord`].
    // r[impl derive.vcs.schema]
    // r[impl derive.vcs.fod]
    pub fn record(
        parent_tree_ids: Vec<String>,
        tree_id: String,
        mode: CommitDerivationMode,
        recipe_digest: String,
        tool_closure_digest: String,
        expected_tree_id: Option<String>,
    ) -> Result<Self, JjDerivationError> {
        validate_digest(&tree_id, "tree_id")?;
        let drv_id = Self::compute_drv_id(
            &parent_tree_ids,
            &recipe_digest,
            &tool_closure_digest,
            mode,
        )?;
        let record = Self {
            schema_version: COMMIT_DERIVATION_SCHEMA.to_owned(),
            drv_id,
            parent_tree_ids,
            tree_id,
            mode,
            recipe_digest,
            tool_closure_digest,
            expected_tree_id,
        };
        record.validate()?;
        Ok(record)
    }

    /// Fail-closed validation of schema, digests, FOD pinning, and `drv_id`.
    // r[impl derive.vcs.schema]
    // r[impl derive.vcs.fod]
    pub fn validate(&self) -> Result<(), JjDerivationError> {
        if self.schema_version != COMMIT_DERIVATION_SCHEMA {
            return Err(JjDerivationError::InvalidSchemaVersion {
                actual: self.schema_version.clone(),
            });
        }
        validate_digest(&self.drv_id, "drv_id")?;
        validate_digest(&self.tree_id, "tree_id")?;
        validate_parent_tree_ids(&self.parent_tree_ids)?;
        validate_digest(&self.recipe_digest, "recipe_digest")?;
        validate_digest(&self.tool_closure_digest, "tool_closure_digest")?;

        match self.mode {
            CommitDerivationMode::FodInference => {
                let Some(expected) = &self.expected_tree_id else {
                    return Err(JjDerivationError::UnpinnedFodOutput);
                };
                validate_digest(expected, "expected_tree_id")?;
                if expected != &self.tree_id {
                    return Err(JjDerivationError::ExpectedTreeIdMismatch {
                        expected: expected.clone(),
                        actual: self.tree_id.clone(),
                    });
                }
            }
            CommitDerivationMode::HermeticRecipe | CommitDerivationMode::PijulResidual => {
                if let Some(expected) = &self.expected_tree_id {
                    validate_digest(expected, "expected_tree_id")?;
                    if expected != &self.tree_id {
                        return Err(JjDerivationError::ExpectedTreeIdMismatch {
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
            return Err(JjDerivationError::DrvIdMismatch {
                expected: recomputed,
                actual: self.drv_id.clone(),
            });
        }
        Ok(())
    }
}

/// Verified receipt binding a commit derivation's `drv_id` and `tree_id`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommitDerivationReceipt {
    pub schema_version: String,
    pub drv_id: String,
    pub tree_id: String,
    pub mode: CommitDerivationMode,
    pub recipe_digest: String,
    pub tool_closure_digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_tree_id: Option<String>,
    pub receipt_digest: String,
}

impl CommitDerivationReceipt {
    /// Emit a canonical receipt for `record`.
    // r[impl derive.vcs.verify]
    pub fn emit(record: &CommitDerivationRecord) -> Result<Self, JjDerivationError> {
        record.validate()?;
        let receipt_digest = compute_receipt_digest(
            &record.drv_id,
            &record.tree_id,
            record.mode,
            &record.recipe_digest,
            &record.tool_closure_digest,
            record.expected_tree_id.as_deref(),
        )?;
        Ok(Self {
            schema_version: COMMIT_DERIVATION_SCHEMA.to_owned(),
            drv_id: record.drv_id.clone(),
            tree_id: record.tree_id.clone(),
            mode: record.mode,
            recipe_digest: record.recipe_digest.clone(),
            tool_closure_digest: record.tool_closure_digest.clone(),
            expected_tree_id: record.expected_tree_id.clone(),
            receipt_digest,
        })
    }

    /// Fail-closed verification of this receipt against `record`.
    // r[impl derive.vcs.verify]
    // r[impl derive.vcs.fod]
    pub fn verify(&self, record: &CommitDerivationRecord) -> Result<(), JjDerivationError> {
        record.validate()?;
        if self.schema_version != COMMIT_DERIVATION_SCHEMA {
            return Err(JjDerivationError::InvalidSchemaVersion {
                actual: self.schema_version.clone(),
            });
        }
        validate_digest(&self.drv_id, "receipt.drv_id")?;
        validate_digest(&self.tree_id, "receipt.tree_id")?;
        validate_digest(&self.recipe_digest, "receipt.recipe_digest")?;
        validate_digest(&self.tool_closure_digest, "receipt.tool_closure_digest")?;
        validate_digest(&self.receipt_digest, "receipt.receipt_digest")?;
        if let Some(expected) = &self.expected_tree_id {
            validate_digest(expected, "receipt.expected_tree_id")?;
        }
        if self.mode == CommitDerivationMode::FodInference && self.expected_tree_id.is_none() {
            return Err(JjDerivationError::UnpinnedFodOutput);
        }

        let recomputed = compute_receipt_digest(
            &self.drv_id,
            &self.tree_id,
            self.mode,
            &self.recipe_digest,
            &self.tool_closure_digest,
            self.expected_tree_id.as_deref(),
        )?;
        if recomputed != self.receipt_digest {
            return Err(JjDerivationError::TamperedReceipt {
                field: "receipt_digest".to_owned(),
            });
        }
        if self.drv_id != record.drv_id {
            return Err(JjDerivationError::DrvIdMismatch {
                expected: record.drv_id.clone(),
                actual: self.drv_id.clone(),
            });
        }
        if self.tree_id != record.tree_id {
            return Err(JjDerivationError::TamperedTreeId {
                expected: record.tree_id.clone(),
                actual: self.tree_id.clone(),
            });
        }
        if self.mode != record.mode {
            return Err(JjDerivationError::TamperedReceipt {
                field: "mode".to_owned(),
            });
        }
        if self.recipe_digest != record.recipe_digest {
            return Err(JjDerivationError::TamperedReceipt {
                field: "recipe_digest".to_owned(),
            });
        }
        if self.tool_closure_digest != record.tool_closure_digest {
            return Err(JjDerivationError::TamperedReceipt {
                field: "tool_closure_digest".to_owned(),
            });
        }
        if self.expected_tree_id != record.expected_tree_id {
            return Err(JjDerivationError::TamperedReceipt {
                field: "expected_tree_id".to_owned(),
            });
        }
        Ok(())
    }
}

/// Binding between a Jujutsu revision (`commit_id`, `change_id`) and its
/// attested [`CommitDerivationRecord`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JjCommitDerivationEntry {
    pub commit_id: String,
    pub change_id: String,
    pub derivation: CommitDerivationRecord,
    pub receipt: CommitDerivationReceipt,
}

impl JjCommitDerivationEntry {
    /// Construct and verify a Jujutsu commit-derivation binding.
    pub fn record(
        commit_id: String,
        change_id: String,
        derivation: CommitDerivationRecord,
    ) -> Result<Self, JjDerivationError> {
        let receipt = CommitDerivationReceipt::emit(&derivation)?;
        let entry = Self {
            commit_id,
            change_id,
            derivation,
            receipt,
        };
        entry.validate()?;
        Ok(entry)
    }

    /// Fail-closed validation of `commit_id`, `change_id`, derivation record, and receipt.
    pub fn validate(&self) -> Result<(), JjDerivationError> {
        if self.commit_id.len() != crate::cli::COMMIT_ID_HEX
            || !self
                .commit_id
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err(JjDerivationError::InvalidCommitId {
                value: self.commit_id.clone(),
            });
        }
        if !valid_jujutsu_change_id(&self.change_id) {
            return Err(JjDerivationError::InvalidChangeId {
                value: self.change_id.clone(),
            });
        }
        self.receipt.verify(&self.derivation)
    }
}

/// Bounded `drv_id -> tree_id` cache for Jujutsu rebase early-cutoff short-circuiting.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct DerivationTreeCache {
    drv_to_tree: BTreeMap<String, String>,
    tree_to_drvs: BTreeMap<String, BTreeSet<String>>,
}

impl DerivationTreeCache {
    /// Create an empty cache.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert `(drv_id, tree_id)` failing closed on equivocation or bound exhaustion.
    pub fn insert_mapping(&mut self, drv_id: &str, tree_id: &str) -> Result<(), JjDerivationError> {
        validate_digest(drv_id, "drv_id")?;
        validate_digest(tree_id, "tree_id")?;
        if let Some(existing) = self.drv_to_tree.get(drv_id) {
            if existing != tree_id {
                return Err(JjDerivationError::EquivocationDetected {
                    drv_id: drv_id.to_owned(),
                    existing_tree_id: existing.clone(),
                    conflicting_tree_id: tree_id.to_owned(),
                });
            }
            return Ok(());
        }
        let next_len = self.drv_to_tree.len().saturating_add(1);
        if next_len > MAX_KNOWN_TREE_CACHE_ENTRIES {
            return Err(JjDerivationError::CacheBoundExceeded {
                count: next_len,
                max: MAX_KNOWN_TREE_CACHE_ENTRIES,
            });
        }
        self.drv_to_tree
            .insert(drv_id.to_owned(), tree_id.to_owned());
        self.tree_to_drvs
            .entry(tree_id.to_owned())
            .or_default()
            .insert(drv_id.to_owned());
        Ok(())
    }

    /// Insert a validated [`CommitDerivationRecord`] into the cache.
    pub fn insert_record(&mut self, record: &CommitDerivationRecord) -> Result<(), JjDerivationError> {
        record.validate()?;
        self.insert_mapping(&record.drv_id, &record.tree_id)
    }

    /// Look up the known `tree_id` for `drv_id`.
    #[must_use]
    pub fn tree_for_drv(&self, drv_id: &str) -> Option<&str> {
        self.drv_to_tree.get(drv_id).map(String::as_str)
    }

    /// Reverse lookup of known `drv_id`s that produce `tree_id`.
    #[must_use]
    pub fn drvs_for_tree(&self, tree_id: &str) -> Vec<String> {
        self.tree_to_drvs
            .get(tree_id)
            .map(|set| set.iter().cloned().collect())
            .unwrap_or_default()
    }
}

/// Controls whether FOD commits reuse pinned outputs or re-infer during rebase.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct JjRebasePolicy {
    pub re_infer_fod: bool,
}

/// Planned action for a single revision in a Jujutsu derivation rebase.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum JjRebaseAction {
    Replay {
        new_drv_id: String,
        new_parent_tree_ids: Vec<String>,
        observed_tree_id: Option<String>,
    },
    ReplayPendingUpstream,
    ReuseFodPinned {
        new_drv_id: String,
        pinned_tree_id: String,
    },
    EarlyCutoffShortCircuit {
        reused_drv_id: String,
        reused_tree_id: String,
    },
}

/// Planned rebase step for a single derivation in a Jujutsu stack.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JjRebaseStep {
    pub step_index: usize,
    pub original_drv_id: String,
    pub original_tree_id: String,
    pub mode: CommitDerivationMode,
    pub action: JjRebaseAction,
}

/// Intent-preserving Jujutsu derivation rebase plan with early-cutoff accounting.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JjDerivationRebasePlan {
    pub new_base_tree_id: String,
    pub steps: Vec<JjRebaseStep>,
    pub replayed_count: usize,
    pub short_circuited_count: usize,
    pub cutoff_step_index: Option<usize>,
    pub final_tree_id: Option<String>,
}

/// Plan an intent-preserving Jujutsu rebase of `stack` onto `new_base_tree_id`,
/// short-circuiting downstream steps via `tree_id` early cutoff when a rebased
/// step converges to an already-known `tree_id`.
// r[impl derive.vcs.rebase_replay]
// r[impl derive.vcs.early_cutoff]
// r[impl derive.vcs.fod]
pub fn plan_derivation_rebase(
    stack: &[CommitDerivationRecord],
    new_base_tree_id: &str,
    observed_replay_trees: &BTreeMap<String, String>,
    cache: &DerivationTreeCache,
    policy: JjRebasePolicy,
) -> Result<JjDerivationRebasePlan, JjDerivationError> {
    validate_rebase_stack(stack, new_base_tree_id)?;
    for (drv_id, tree_id) in observed_replay_trees {
        validate_digest(drv_id, "observed_replay_trees.key")?;
        validate_digest(tree_id, "observed_replay_trees.value")?;
    }

    let mut steps = Vec::with_capacity(stack.len());
    let mut replayed_count: usize = 0;
    let mut short_circuited_count: usize = 0;
    let mut cutoff_step_index: Option<usize> = None;
    let mut current_parent_tree_id: Option<String> = Some(new_base_tree_id.to_owned());
    let mut prev_original_tree_id: Option<&str> = None;

    for (idx, record) in stack.iter().enumerate() {
        let Some(active_parent) = current_parent_tree_id.clone() else {
            replayed_count = replayed_count.saturating_add(1);
            steps.push(JjRebaseStep {
                step_index: idx,
                original_drv_id: record.drv_id.clone(),
                original_tree_id: record.tree_id.clone(),
                mode: record.mode,
                action: JjRebaseAction::ReplayPendingUpstream,
            });
            prev_original_tree_id = Some(&record.tree_id);
            continue;
        };

        let new_parents = rebased_parents(record, idx, prev_original_tree_id, &active_parent)?;
        let new_drv_id = CommitDerivationRecord::compute_drv_id(
            &new_parents,
            &record.recipe_digest,
            &record.tool_closure_digest,
            record.mode,
        )?;

        if let Some(cached_tree) = cache.tree_for_drv(&new_drv_id) {
            if let Some(observed) = observed_replay_trees.get(&new_drv_id)
                && observed != cached_tree
            {
                return Err(JjDerivationError::EquivocationDetected {
                    drv_id: new_drv_id,
                    existing_tree_id: cached_tree.to_owned(),
                    conflicting_tree_id: observed.clone(),
                });
            }
            short_circuited_count = short_circuited_count.saturating_add(1);
            if cutoff_step_index.is_none() {
                cutoff_step_index = Some(idx);
            }
            current_parent_tree_id = Some(cached_tree.to_owned());
            steps.push(JjRebaseStep {
                step_index: idx,
                original_drv_id: record.drv_id.clone(),
                original_tree_id: record.tree_id.clone(),
                mode: record.mode,
                action: JjRebaseAction::EarlyCutoffShortCircuit {
                    reused_drv_id: new_drv_id,
                    reused_tree_id: cached_tree.to_owned(),
                },
            });
            prev_original_tree_id = Some(&record.tree_id);
            continue;
        }

        if record.mode == CommitDerivationMode::FodInference && !policy.re_infer_fod {
            let Some(pinned) = &record.expected_tree_id else {
                return Err(JjDerivationError::UnpinnedFodOutput);
            };
            short_circuited_count = short_circuited_count.saturating_add(1);
            if cutoff_step_index.is_none() {
                cutoff_step_index = Some(idx);
            }
            current_parent_tree_id = Some(pinned.clone());
            steps.push(JjRebaseStep {
                step_index: idx,
                original_drv_id: record.drv_id.clone(),
                original_tree_id: record.tree_id.clone(),
                mode: record.mode,
                action: JjRebaseAction::ReuseFodPinned {
                    new_drv_id,
                    pinned_tree_id: pinned.clone(),
                },
            });
            prev_original_tree_id = Some(&record.tree_id);
            continue;
        }

        let observed = observed_replay_trees.get(&new_drv_id).cloned();
        replayed_count = replayed_count.saturating_add(1);
        current_parent_tree_id = observed.clone();
        steps.push(JjRebaseStep {
            step_index: idx,
            original_drv_id: record.drv_id.clone(),
            original_tree_id: record.tree_id.clone(),
            mode: record.mode,
            action: JjRebaseAction::Replay {
                new_drv_id,
                new_parent_tree_ids: new_parents,
                observed_tree_id: observed,
            },
        });
        prev_original_tree_id = Some(&record.tree_id);
    }

    Ok(JjDerivationRebasePlan {
        new_base_tree_id: new_base_tree_id.to_owned(),
        steps,
        replayed_count,
        short_circuited_count,
        cutoff_step_index,
        final_tree_id: current_parent_tree_id,
    })
}

fn validate_digest(value: &str, field: &str) -> Result<(), JjDerivationError> {
    if !is_valid_lowercase_blake3_hex(value) {
        return Err(JjDerivationError::InvalidDigest {
            field: field.to_owned(),
        });
    }
    Ok(())
}

fn validate_parent_tree_ids(parents: &[String]) -> Result<(), JjDerivationError> {
    if parents.len() > MAX_DERIVATION_PARENTS {
        return Err(JjDerivationError::TooManyParents {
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
            return Err(JjDerivationError::UnsortedOrDuplicateParents);
        }
        prev = Some(parent.as_str());
    }
    Ok(())
}

fn compute_receipt_digest(
    drv_id: &str,
    tree_id: &str,
    mode: CommitDerivationMode,
    recipe_digest: &str,
    tool_closure_digest: &str,
    expected_tree_id: Option<&str>,
) -> Result<String, JjDerivationError> {
    let mut framed = Vec::new();
    push_framed_bytes(
        &mut framed,
        COMMIT_DERIVATION_RECEIPT_DOMAIN.as_bytes(),
        "domain",
    )
    .map_err(|_| JjDerivationError::EncodingFailed)?;
    push_framed_bytes(&mut framed, drv_id.as_bytes(), "drv_id")
        .map_err(|_| JjDerivationError::EncodingFailed)?;
    push_framed_bytes(&mut framed, tree_id.as_bytes(), "tree_id")
        .map_err(|_| JjDerivationError::EncodingFailed)?;
    push_framed_bytes(&mut framed, mode.as_str().as_bytes(), "mode")
        .map_err(|_| JjDerivationError::EncodingFailed)?;
    push_framed_bytes(&mut framed, recipe_digest.as_bytes(), "recipe_digest")
        .map_err(|_| JjDerivationError::EncodingFailed)?;
    push_framed_bytes(
        &mut framed,
        tool_closure_digest.as_bytes(),
        "tool_closure_digest",
    )
    .map_err(|_| JjDerivationError::EncodingFailed)?;
    let expected_bytes = expected_tree_id.map_or(&[][..], str::as_bytes);
    push_framed_bytes(&mut framed, expected_bytes, "expected_tree_id")
        .map_err(|_| JjDerivationError::EncodingFailed)?;
    let content_id =
        identity_from_bytes(&framed).map_err(|_| JjDerivationError::EncodingFailed)?;
    Ok(content_id.as_str().to_owned())
}

fn validate_rebase_stack(
    stack: &[CommitDerivationRecord],
    new_base_tree_id: &str,
) -> Result<(), JjDerivationError> {
    validate_digest(new_base_tree_id, "new_base_tree_id")?;
    if stack.is_empty() {
        return Err(JjDerivationError::EmptyRebaseStack);
    }
    if stack.len() > MAX_REBASE_CHAIN_STEPS {
        return Err(JjDerivationError::RebaseStackTooLong {
            count: stack.len(),
            max: MAX_REBASE_CHAIN_STEPS,
        });
    }
    let mut prev_tree_id: Option<&str> = None;
    for (idx, record) in stack.iter().enumerate() {
        record.validate()?;
        if let Some(expected_parent) = prev_tree_id
            && !record.parent_tree_ids.iter().any(|p| p == expected_parent)
        {
            return Err(JjDerivationError::BrokenRebaseChain {
                step_index: idx,
                expected_parent_tree_id: expected_parent.to_owned(),
            });
        }
        prev_tree_id = Some(&record.tree_id);
    }
    Ok(())
}

fn rebased_parents(
    record: &CommitDerivationRecord,
    step_index: usize,
    prev_original_tree_id: Option<&str>,
    current_parent_tree_id: &str,
) -> Result<Vec<String>, JjDerivationError> {
    let mut set = BTreeSet::new();
    if step_index == 0 {
        if record.parent_tree_ids.len() <= 1 {
            set.insert(current_parent_tree_id.to_owned());
        } else {
            let mut replaced = false;
            for parent in &record.parent_tree_ids {
                if !replaced {
                    set.insert(current_parent_tree_id.to_owned());
                    replaced = true;
                } else {
                    set.insert(parent.clone());
                }
            }
        }
    } else if let Some(prev_old) = prev_original_tree_id {
        for parent in &record.parent_tree_ids {
            if parent == prev_old {
                set.insert(current_parent_tree_id.to_owned());
            } else {
                set.insert(parent.clone());
            }
        }
    }
    let parents: Vec<String> = set.into_iter().collect();
    validate_parent_tree_ids(&parents)?;
    Ok(parents)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(ch: char) -> String {
        ch.to_string().repeat(64)
    }

    fn commit_hex(ch: char) -> String {
        ch.to_string().repeat(crate::cli::COMMIT_ID_HEX)
    }

    fn hermetic(parent: &str, recipe: &str, tool: &str, tree: &str) -> CommitDerivationRecord {
        CommitDerivationRecord::record(
            vec![parent.to_owned()],
            tree.to_owned(),
            CommitDerivationMode::HermeticRecipe,
            recipe.to_owned(),
            tool.to_owned(),
            None,
        )
        .unwrap_or_else(|_| unreachable!())
    }

    // r[verify derive.vcs.schema]
    // r[verify derive.vcs.verify]
    #[test]
    fn jj_commit_derivation_entry_validates_and_rejects_tampered_tree_id_receipt() {
        let rec = hermetic(&hex('1'), &hex('2'), &hex('3'), &hex('4'));
        let entry = JjCommitDerivationEntry::record(
            commit_hex('a'),
            "kzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz".to_owned(),
            rec.clone(),
        )
        .unwrap_or_else(|_| unreachable!());
        assert!(entry.validate().is_ok());

        let mut tampered = entry;
        tampered.receipt.tree_id = hex('f');
        tampered.receipt.receipt_digest = compute_receipt_digest(
            &rec.drv_id,
            &hex('f'),
            rec.mode,
            &rec.recipe_digest,
            &rec.tool_closure_digest,
            rec.expected_tree_id.as_deref(),
        )
        .unwrap_or_else(|_| unreachable!());
        assert!(matches!(
            tampered.validate(),
            Err(JjDerivationError::TamperedTreeId { .. })
        ));
    }

    // r[verify derive.vcs.fod]
    #[test]
    fn jj_rejects_unpinned_fod_output_and_reuses_pinned_fod_on_rebase() {
        let err = CommitDerivationRecord::record(
            vec![hex('1')],
            hex('4'),
            CommitDerivationMode::FodInference,
            hex('2'),
            hex('3'),
            None,
        );
        assert_eq!(err, Err(JjDerivationError::UnpinnedFodOutput));

        let fod = CommitDerivationRecord::record(
            vec![hex('0')],
            hex('2'),
            CommitDerivationMode::FodInference,
            hex('a'),
            hex('9'),
            Some(hex('2')),
        )
        .unwrap_or_else(|_| unreachable!());
        let downstream = hermetic(&fod.tree_id, &hex('b'), &hex('9'), &hex('3'));
        let mut cache = DerivationTreeCache::new();
        assert!(cache.insert_record(&fod).is_ok());
        assert!(cache.insert_record(&downstream).is_ok());

        // Default rebase (re_infer_fod = false) reuses FOD pinned tree_id and
        // immediately early-cutoffs downstream.
        let plan = plan_derivation_rebase(
            &[fod.clone(), downstream.clone()],
            &hex('e'),
            &BTreeMap::new(),
            &cache,
            JjRebasePolicy {
                re_infer_fod: false,
            },
        )
        .unwrap_or_else(|_| unreachable!());
        assert_eq!(plan.replayed_count, 0);
        assert_eq!(plan.short_circuited_count, 2);
        assert_eq!(plan.final_tree_id, Some(downstream.tree_id.clone()));

        // Explicit --re-infer schedules FOD replay.
        let re_infer_plan = plan_derivation_rebase(
            &[fod, downstream],
            &hex('e'),
            &BTreeMap::new(),
            &cache,
            JjRebasePolicy { re_infer_fod: true },
        )
        .unwrap_or_else(|_| unreachable!());
        assert_eq!(re_infer_plan.replayed_count, 2);
        assert_eq!(re_infer_plan.short_circuited_count, 0);
    }

    // r[verify derive.vcs.rebase_replay]
    // r[verify derive.vcs.early_cutoff]
    #[test]
    fn jj_plan_derivation_rebase_short_circuits_on_tree_id_convergence() {
        let d0 = hermetic(&hex('0'), &hex('1'), &hex('9'), &hex('2'));
        let d1 = hermetic(&d0.tree_id, &hex('3'), &hex('9'), &hex('4'));
        let d2 = hermetic(&d1.tree_id, &hex('5'), &hex('9'), &hex('6'));

        let mut cache = DerivationTreeCache::new();
        assert!(cache.insert_record(&d0).is_ok());
        assert!(cache.insert_record(&d1).is_ok());
        assert!(cache.insert_record(&d2).is_ok());

        let new_base = hex('c');
        let d0_rebased_drv = CommitDerivationRecord::compute_drv_id(
            std::slice::from_ref(&new_base),
            &d0.recipe_digest,
            &d0.tool_closure_digest,
            d0.mode,
        )
        .unwrap_or_else(|_| unreachable!());

        let mut observed = BTreeMap::new();
        // Rebased D0 converges to its original tree_id.
        observed.insert(d0_rebased_drv, d0.tree_id.clone());

        let plan = plan_derivation_rebase(
            &[d0, d1, d2.clone()],
            &new_base,
            &observed,
            &cache,
            JjRebasePolicy::default(),
        )
        .unwrap_or_else(|_| unreachable!());

        assert_eq!(plan.replayed_count, 1);
        assert_eq!(plan.short_circuited_count, 2);
        assert_eq!(plan.cutoff_step_index, Some(1));
        assert_eq!(plan.final_tree_id, Some(d2.tree_id));
        assert!(matches!(
            plan.steps.get(1).map(|s| &s.action),
            Some(JjRebaseAction::EarlyCutoffShortCircuit { .. })
        ));
        assert!(matches!(
            plan.steps.get(2).map(|s| &s.action),
            Some(JjRebaseAction::EarlyCutoffShortCircuit { .. })
        ));
    }
}
