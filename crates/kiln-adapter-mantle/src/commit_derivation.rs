//! Purely-functional commit-derivation recording, receipt verification,
//! intent-preserving rebase replay planning, and BLAKE3 `tree_id` early-cutoff
//! short-circuiting for Mantle VCS (`mantle.vcs.commit-derivation.v1`).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use kiln_types::push_framed_bytes;
use serde::{Deserialize, Serialize};

/// Canonical schema version for commit-derivation records.
pub const COMMIT_DERIVATION_SCHEMA: &str = "mantle.vcs.commit-derivation.v1";
/// Domain tag separating commit-derivation `drv_id` BLAKE3 digests.
pub const COMMIT_DERIVATION_DRV_DOMAIN: &str = "mantle.vcs.drv.v1";
/// Domain tag separating commit-derivation receipt BLAKE3 digests.
pub const COMMIT_DERIVATION_RECEIPT_DOMAIN: &str = "mantle.vcs.receipt.v1";
/// Canonical lowercase hex length of a BLAKE3 digest.
pub const BLAKE3_HEX_LEN: usize = 64;
/// Maximum number of parent `tree_id`s permitted on a single commit derivation.
pub const MAX_DERIVATION_PARENTS: usize = 16;
/// Maximum number of sequential derivations planned in one rebase stack.
pub const MAX_REBASE_CHAIN_STEPS: usize = 256;
/// Maximum number of `drv_id -> tree_id` mappings admitted into a local index.
pub const MAX_KNOWN_TREE_INDEX_ENTRIES: usize = 4096;
/// Maximum byte length of serialized FOD sampler parameters.
pub const MAX_SAMPLER_PARAMS_BYTES: usize = 1024;

/// Returns `true` iff `value` is a canonical lowercase 64-character hex BLAKE3 digest.
#[must_use]
pub fn is_canonical_blake3_hex(value: &str) -> bool {
    value.len() == BLAKE3_HEX_LEN
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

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

/// Declared stochastic provenance for a [`CommitDerivationMode::FodInference`] step.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FodInferenceProvenance {
    pub prompt_digest: String,
    pub model_weights_blake3: String,
    pub sampler_params: String,
    pub seed: u64,
}

impl FodInferenceProvenance {
    /// Fail-closed validation of canonical FOD provenance digests and bounds.
    pub fn validate(&self) -> Result<(), CommitDerivationError> {
        validate_digest(&self.prompt_digest, "fod_provenance.prompt_digest")?;
        validate_digest(
            &self.model_weights_blake3,
            "fod_provenance.model_weights_blake3",
        )?;
        if self.sampler_params.is_empty()
            || self.sampler_params.len() > MAX_SAMPLER_PARAMS_BYTES
            || self.sampler_params.as_bytes().contains(&0)
        {
            return Err(CommitDerivationError::InvalidFodProvenance {
                reason: "sampler_params must be non-empty, <= 1024 bytes, and NUL-free",
            });
        }
        Ok(())
    }
}

/// Typed fail-closed error for commit-derivation recording, verification, and rebase planning.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommitDerivationError {
    InvalidSchemaVersion {
        actual: String,
    },
    InvalidDigest {
        field: String,
    },
    TooManyParents {
        count: usize,
        max: usize,
    },
    UnsortedOrDuplicateParents,
    UnpinnedFodOutput,
    UnexpectedFodProvenance,
    InvalidFodProvenance {
        reason: &'static str,
    },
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
    IndexBoundExceeded {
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

impl fmt::Display for CommitDerivationError {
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
            Self::UnexpectedFodProvenance => {
                write!(
                    f,
                    "fod_provenance is only valid for fod_inference derivations"
                )
            }
            Self::InvalidFodProvenance { reason } => {
                write!(f, "invalid FOD inference provenance: {reason}")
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
            Self::IndexBoundExceeded { count, max } => {
                write!(f, "commit derivation index size {count} exceeds bound {max}")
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

impl std::error::Error for CommitDerivationError {}

/// Unhashed inputs for recording a [`CommitDerivationRecord`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommitDerivationInput {
    pub parent_tree_ids: Vec<String>,
    pub mode: CommitDerivationMode,
    pub recipe_digest: String,
    pub tool_closure_digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_tree_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fod_provenance: Option<FodInferenceProvenance>,
}

/// Purely-functional commit derivation separating recipe identity (`drv_id`)
/// from materialized canonical source-tree identity (`tree_id`).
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fod_provenance: Option<FodInferenceProvenance>,
}

impl CommitDerivationRecord {
    /// Compute the deterministic domain-separated BLAKE3 `drv_id` for a commit derivation.
    // r[impl derive.vcs.schema]
    pub fn compute_drv_id(
        parent_tree_ids: &[String],
        recipe_digest: &str,
        tool_closure_digest: &str,
        mode: CommitDerivationMode,
    ) -> Result<String, CommitDerivationError> {
        validate_parent_tree_ids(parent_tree_ids)?;
        validate_digest(recipe_digest, "recipe_digest")?;
        validate_digest(tool_closure_digest, "tool_closure_digest")?;

        let parent_count = u32::try_from(parent_tree_ids.len())
            .map_err(|_| CommitDerivationError::EncodingFailed)?;
        let mut framed = Vec::new();
        push_framed_bytes(&mut framed, COMMIT_DERIVATION_DRV_DOMAIN.as_bytes(), "domain")
            .map_err(|_| CommitDerivationError::EncodingFailed)?;
        push_framed_bytes(&mut framed, &parent_count.to_be_bytes(), "parent_count")
            .map_err(|_| CommitDerivationError::EncodingFailed)?;
        for parent in parent_tree_ids {
            push_framed_bytes(&mut framed, parent.as_bytes(), "parent_tree_id")
                .map_err(|_| CommitDerivationError::EncodingFailed)?;
        }
        push_framed_bytes(&mut framed, recipe_digest.as_bytes(), "recipe_digest")
            .map_err(|_| CommitDerivationError::EncodingFailed)?;
        push_framed_bytes(
            &mut framed,
            tool_closure_digest.as_bytes(),
            "tool_closure_digest",
        )
        .map_err(|_| CommitDerivationError::EncodingFailed)?;
        push_framed_bytes(&mut framed, mode.as_str().as_bytes(), "mode")
            .map_err(|_| CommitDerivationError::EncodingFailed)?;

        Ok(blake3::hash(&framed).to_hex().to_string())
    }

    /// Record a validated [`CommitDerivationRecord`] from declared inputs and materialized `tree_id`.
    // r[impl derive.vcs.schema]
    // r[impl derive.vcs.fod]
    pub fn record(
        input: CommitDerivationInput,
        tree_id: String,
    ) -> Result<Self, CommitDerivationError> {
        validate_digest(&tree_id, "tree_id")?;
        let drv_id = Self::compute_drv_id(
            &input.parent_tree_ids,
            &input.recipe_digest,
            &input.tool_closure_digest,
            input.mode,
        )?;
        let record = Self {
            schema_version: COMMIT_DERIVATION_SCHEMA.to_owned(),
            drv_id,
            parent_tree_ids: input.parent_tree_ids,
            tree_id,
            mode: input.mode,
            recipe_digest: input.recipe_digest,
            tool_closure_digest: input.tool_closure_digest,
            expected_tree_id: input.expected_tree_id,
            fod_provenance: input.fod_provenance,
        };
        record.validate()?;
        Ok(record)
    }

    /// Fail-closed validation of schema version, canonical digests, FOD pinning, and `drv_id`.
    // r[impl derive.vcs.schema]
    // r[impl derive.vcs.fod]
    pub fn validate(&self) -> Result<(), CommitDerivationError> {
        if self.schema_version != COMMIT_DERIVATION_SCHEMA {
            return Err(CommitDerivationError::InvalidSchemaVersion {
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
                    return Err(CommitDerivationError::UnpinnedFodOutput);
                };
                validate_digest(expected, "expected_tree_id")?;
                if expected != &self.tree_id {
                    return Err(CommitDerivationError::ExpectedTreeIdMismatch {
                        expected: expected.clone(),
                        actual: self.tree_id.clone(),
                    });
                }
                if let Some(provenance) = &self.fod_provenance {
                    provenance.validate()?;
                }
            }
            CommitDerivationMode::HermeticRecipe | CommitDerivationMode::PijulResidual => {
                if self.fod_provenance.is_some() {
                    return Err(CommitDerivationError::UnexpectedFodProvenance);
                }
                if let Some(expected) = &self.expected_tree_id {
                    validate_digest(expected, "expected_tree_id")?;
                    if expected != &self.tree_id {
                        return Err(CommitDerivationError::ExpectedTreeIdMismatch {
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
            return Err(CommitDerivationError::DrvIdMismatch {
                expected: recomputed,
                actual: self.drv_id.clone(),
            });
        }
        Ok(())
    }
}

/// Attested receipt binding `(drv_id, tree_id, mode, recipe_digest, tool_closure_digest, expected_tree_id)`.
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
    /// Emit a deterministic receipt for a validated [`CommitDerivationRecord`].
    // r[impl derive.vcs.verify]
    pub fn emit(record: &CommitDerivationRecord) -> Result<Self, CommitDerivationError> {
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
    pub fn verify(&self, record: &CommitDerivationRecord) -> Result<(), CommitDerivationError> {
        record.validate()?;
        if self.schema_version != COMMIT_DERIVATION_SCHEMA {
            return Err(CommitDerivationError::InvalidSchemaVersion {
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
            return Err(CommitDerivationError::UnpinnedFodOutput);
        }

        let recomputed_digest = compute_receipt_digest(
            &self.drv_id,
            &self.tree_id,
            self.mode,
            &self.recipe_digest,
            &self.tool_closure_digest,
            self.expected_tree_id.as_deref(),
        )?;
        if recomputed_digest != self.receipt_digest {
            return Err(CommitDerivationError::TamperedReceipt {
                field: "receipt_digest".to_owned(),
            });
        }
        if self.drv_id != record.drv_id {
            return Err(CommitDerivationError::DrvIdMismatch {
                expected: record.drv_id.clone(),
                actual: self.drv_id.clone(),
            });
        }
        if self.tree_id != record.tree_id {
            return Err(CommitDerivationError::TamperedTreeId {
                expected: record.tree_id.clone(),
                actual: self.tree_id.clone(),
            });
        }
        if self.mode != record.mode {
            return Err(CommitDerivationError::TamperedReceipt {
                field: "mode".to_owned(),
            });
        }
        if self.recipe_digest != record.recipe_digest {
            return Err(CommitDerivationError::TamperedReceipt {
                field: "recipe_digest".to_owned(),
            });
        }
        if self.tool_closure_digest != record.tool_closure_digest {
            return Err(CommitDerivationError::TamperedReceipt {
                field: "tool_closure_digest".to_owned(),
            });
        }
        if self.expected_tree_id != record.expected_tree_id {
            return Err(CommitDerivationError::TamperedReceipt {
                field: "expected_tree_id".to_owned(),
            });
        }
        Ok(())
    }
}

/// Verify that a cleanly replayed `tree_id` matches the attested `record.tree_id`.
// r[impl derive.vcs.verify]
pub fn verify_replayed_tree_id(
    record: &CommitDerivationRecord,
    replayed_tree_id: &str,
) -> Result<(), CommitDerivationError> {
    record.validate()?;
    validate_digest(replayed_tree_id, "replayed_tree_id")?;
    if replayed_tree_id != record.tree_id {
        return Err(CommitDerivationError::TamperedTreeId {
            expected: record.tree_id.clone(),
            actual: replayed_tree_id.to_owned(),
        });
    }
    Ok(())
}

/// Bounded in-memory index mapping `drv_id -> tree_id` with reverse lookup and
/// fail-closed equivocation detection.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CommitDerivationIndex {
    drv_to_tree: BTreeMap<String, String>,
    tree_to_drvs: BTreeMap<String, BTreeSet<String>>,
}

impl CommitDerivationIndex {
    /// Construct an empty index.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert a validated `(drv_id, tree_id)` binding, rejecting equivocation fail-closed.
    pub fn insert_mapping(
        &mut self,
        drv_id: &str,
        tree_id: &str,
    ) -> Result<(), CommitDerivationError> {
        validate_digest(drv_id, "drv_id")?;
        validate_digest(tree_id, "tree_id")?;
        if let Some(existing) = self.drv_to_tree.get(drv_id) {
            if existing != tree_id {
                return Err(CommitDerivationError::EquivocationDetected {
                    drv_id: drv_id.to_owned(),
                    existing_tree_id: existing.clone(),
                    conflicting_tree_id: tree_id.to_owned(),
                });
            }
            return Ok(());
        }
        let next_len = self.drv_to_tree.len().saturating_add(1);
        if next_len > MAX_KNOWN_TREE_INDEX_ENTRIES {
            return Err(CommitDerivationError::IndexBoundExceeded {
                count: next_len,
                max: MAX_KNOWN_TREE_INDEX_ENTRIES,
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

    /// Insert a validated [`CommitDerivationRecord`] into the index.
    pub fn insert_record(
        &mut self,
        record: &CommitDerivationRecord,
    ) -> Result<(), CommitDerivationError> {
        record.validate()?;
        self.insert_mapping(&record.drv_id, &record.tree_id)
    }

    /// Look up the cached `tree_id` for `drv_id`.
    #[must_use]
    pub fn tree_for_drv(&self, drv_id: &str) -> Option<&str> {
        self.drv_to_tree.get(drv_id).map(String::as_str)
    }

    /// Reverse lookup of known `drv_id`s that materialize `tree_id`.
    #[must_use]
    pub fn drvs_for_tree(&self, tree_id: &str) -> Vec<String> {
        self.tree_to_drvs
            .get(tree_id)
            .map(|set| set.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Returns `true` if `tree_id` is already materialized in this index.
    #[must_use]
    pub fn contains_tree(&self, tree_id: &str) -> bool {
        self.tree_to_drvs.contains_key(tree_id)
    }

    /// Number of indexed `drv_id` entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.drv_to_tree.len()
    }

    /// Returns `true` if the index has no entries.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.drv_to_tree.is_empty()
    }
}

/// Controls how [`plan_derivation_rebase`] handles [`CommitDerivationMode::FodInference`] steps.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct RebasePolicy {
    /// When `false` (default), FOD commits reuse their pinned `expected_tree_id`.
    /// When `true` (`--re-infer`), FOD commits are scheduled for re-evaluation.
    pub re_infer_fod: bool,
}

/// Planned action for one commit derivation during intent-preserving rebase replay.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RebaseStepDisposition {
    /// Must execute the derivation recipe against `new_parent_tree_ids`.
    Replay {
        new_drv_id: String,
        new_parent_tree_ids: Vec<String>,
        observed_tree_id: Option<String>,
    },
    /// Upstream step has not yet produced a known `tree_id`, so this step awaits upstream replay.
    ReplayPendingUpstream,
    /// FOD commit reuses its pinned `expected_tree_id` without re-invoking inference.
    ReuseFodPinned {
        new_drv_id: String,
        pinned_tree_id: String,
    },
    /// Early cutoff: `new_drv_id` already resolves to a known `tree_id` in the store.
    EarlyCutoffShortCircuit {
        reused_drv_id: String,
        reused_tree_id: String,
    },
}

/// Planned rebase step for a single derivation in a linear stack.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RebaseReplayStep {
    pub step_index: usize,
    pub original_drv_id: String,
    pub original_tree_id: String,
    pub mode: CommitDerivationMode,
    pub disposition: RebaseStepDisposition,
}

/// Deterministic intent-preserving rebase replay plan with early-cutoff accounting.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DerivationRebasePlan {
    pub new_base_tree_id: String,
    pub steps: Vec<RebaseReplayStep>,
    pub replayed_count: usize,
    pub short_circuited_count: usize,
    pub cutoff_step_index: Option<usize>,
    pub final_tree_id: Option<String>,
}

/// Plan an intent-preserving rebase of `stack` (`D_0 -> D_1 -> ... -> D_k`) onto
/// `new_base_tree_id`, applying BLAKE3 `tree_id` early-cutoff short-circuiting whenever
/// a rebased step converges to an already-known `tree_id` in `known_index`.
// r[impl derive.vcs.rebase_replay]
// r[impl derive.vcs.early_cutoff]
// r[impl derive.vcs.fod]
pub fn plan_derivation_rebase(
    stack: &[CommitDerivationRecord],
    new_base_tree_id: &str,
    observed_replay_trees: &BTreeMap<String, String>,
    known_index: &CommitDerivationIndex,
    policy: RebasePolicy,
) -> Result<DerivationRebasePlan, CommitDerivationError> {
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
            steps.push(RebaseReplayStep {
                step_index: idx,
                original_drv_id: record.drv_id.clone(),
                original_tree_id: record.tree_id.clone(),
                mode: record.mode,
                disposition: RebaseStepDisposition::ReplayPendingUpstream,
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

        if let Some(cached_tree) = known_index.tree_for_drv(&new_drv_id) {
            if let Some(observed) = observed_replay_trees.get(&new_drv_id)
                && observed != cached_tree
            {
                return Err(CommitDerivationError::EquivocationDetected {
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
            steps.push(RebaseReplayStep {
                step_index: idx,
                original_drv_id: record.drv_id.clone(),
                original_tree_id: record.tree_id.clone(),
                mode: record.mode,
                disposition: RebaseStepDisposition::EarlyCutoffShortCircuit {
                    reused_drv_id: new_drv_id,
                    reused_tree_id: cached_tree.to_owned(),
                },
            });
            prev_original_tree_id = Some(&record.tree_id);
            continue;
        }

        if record.mode == CommitDerivationMode::FodInference && !policy.re_infer_fod {
            let Some(pinned) = &record.expected_tree_id else {
                return Err(CommitDerivationError::UnpinnedFodOutput);
            };
            short_circuited_count = short_circuited_count.saturating_add(1);
            if cutoff_step_index.is_none() {
                cutoff_step_index = Some(idx);
            }
            current_parent_tree_id = Some(pinned.clone());
            steps.push(RebaseReplayStep {
                step_index: idx,
                original_drv_id: record.drv_id.clone(),
                original_tree_id: record.tree_id.clone(),
                mode: record.mode,
                disposition: RebaseStepDisposition::ReuseFodPinned {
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
        steps.push(RebaseReplayStep {
            step_index: idx,
            original_drv_id: record.drv_id.clone(),
            original_tree_id: record.tree_id.clone(),
            mode: record.mode,
            disposition: RebaseStepDisposition::Replay {
                new_drv_id,
                new_parent_tree_ids: new_parents,
                observed_tree_id: observed,
            },
        });
        prev_original_tree_id = Some(&record.tree_id);
    }

    Ok(DerivationRebasePlan {
        new_base_tree_id: new_base_tree_id.to_owned(),
        steps,
        replayed_count,
        short_circuited_count,
        cutoff_step_index,
        final_tree_id: current_parent_tree_id,
    })
}

/// Execute an intent-preserving rebase stack interactively via `replay_fn`,
/// short-circuiting downstream steps without invoking `replay_fn` as soon as a
/// rebased step converges to an already-known `tree_id`.
// r[impl derive.vcs.rebase_replay]
// r[impl derive.vcs.early_cutoff]
pub fn execute_derivation_rebase<F>(
    stack: &[CommitDerivationRecord],
    new_base_tree_id: &str,
    known_index: &mut CommitDerivationIndex,
    policy: RebasePolicy,
    mut replay_fn: F,
) -> Result<(DerivationRebasePlan, Vec<CommitDerivationRecord>), CommitDerivationError>
where
    F: FnMut(&CommitDerivationRecord, &[String], &str) -> Result<String, CommitDerivationError>,
{
    validate_rebase_stack(stack, new_base_tree_id)?;

    let mut observed = BTreeMap::new();
    let mut materialized = Vec::with_capacity(stack.len());
    let mut current_parent = new_base_tree_id.to_owned();
    let mut prev_original_tree_id: Option<&str> = None;

    for (idx, record) in stack.iter().enumerate() {
        let new_parents = rebased_parents(record, idx, prev_original_tree_id, &current_parent)?;
        let new_drv_id = CommitDerivationRecord::compute_drv_id(
            &new_parents,
            &record.recipe_digest,
            &record.tool_closure_digest,
            record.mode,
        )?;

        let result_tree = if let Some(cached) = known_index.tree_for_drv(&new_drv_id) {
            cached.to_owned()
        } else if record.mode == CommitDerivationMode::FodInference && !policy.re_infer_fod {
            let Some(pinned) = &record.expected_tree_id else {
                return Err(CommitDerivationError::UnpinnedFodOutput);
            };
            pinned.clone()
        } else {
            let replayed_tree = replay_fn(record, &new_parents, &new_drv_id)?;
            validate_digest(&replayed_tree, "replayed_tree_id")?;
            observed.insert(new_drv_id.clone(), replayed_tree.clone());
            replayed_tree
        };

        let expected_tree_id = match record.mode {
            CommitDerivationMode::FodInference => Some(result_tree.clone()),
            CommitDerivationMode::HermeticRecipe | CommitDerivationMode::PijulResidual => None,
        };
        let new_record = CommitDerivationRecord::record(
            CommitDerivationInput {
                parent_tree_ids: new_parents,
                mode: record.mode,
                recipe_digest: record.recipe_digest.clone(),
                tool_closure_digest: record.tool_closure_digest.clone(),
                expected_tree_id,
                fod_provenance: record.fod_provenance.clone(),
            },
            result_tree.clone(),
        )?;
        materialized.push(new_record);
        current_parent = result_tree;
        prev_original_tree_id = Some(&record.tree_id);
    }

    let plan = plan_derivation_rebase(stack, new_base_tree_id, &observed, known_index, policy)?;
    for record in &materialized {
        known_index.insert_record(record)?;
    }
    Ok((plan, materialized))
}

fn validate_digest(value: &str, field: &str) -> Result<(), CommitDerivationError> {
    if !is_canonical_blake3_hex(value) {
        return Err(CommitDerivationError::InvalidDigest {
            field: field.to_owned(),
        });
    }
    Ok(())
}

fn validate_parent_tree_ids(parents: &[String]) -> Result<(), CommitDerivationError> {
    if parents.len() > MAX_DERIVATION_PARENTS {
        return Err(CommitDerivationError::TooManyParents {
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
            return Err(CommitDerivationError::UnsortedOrDuplicateParents);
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
) -> Result<String, CommitDerivationError> {
    let mut framed = Vec::new();
    push_framed_bytes(
        &mut framed,
        COMMIT_DERIVATION_RECEIPT_DOMAIN.as_bytes(),
        "domain",
    )
    .map_err(|_| CommitDerivationError::EncodingFailed)?;
    push_framed_bytes(&mut framed, drv_id.as_bytes(), "drv_id")
        .map_err(|_| CommitDerivationError::EncodingFailed)?;
    push_framed_bytes(&mut framed, tree_id.as_bytes(), "tree_id")
        .map_err(|_| CommitDerivationError::EncodingFailed)?;
    push_framed_bytes(&mut framed, mode.as_str().as_bytes(), "mode")
        .map_err(|_| CommitDerivationError::EncodingFailed)?;
    push_framed_bytes(&mut framed, recipe_digest.as_bytes(), "recipe_digest")
        .map_err(|_| CommitDerivationError::EncodingFailed)?;
    push_framed_bytes(
        &mut framed,
        tool_closure_digest.as_bytes(),
        "tool_closure_digest",
    )
    .map_err(|_| CommitDerivationError::EncodingFailed)?;
    let expected_bytes = expected_tree_id.map_or(&[][..], str::as_bytes);
    push_framed_bytes(&mut framed, expected_bytes, "expected_tree_id")
        .map_err(|_| CommitDerivationError::EncodingFailed)?;
    Ok(blake3::hash(&framed).to_hex().to_string())
}

fn validate_rebase_stack(
    stack: &[CommitDerivationRecord],
    new_base_tree_id: &str,
) -> Result<(), CommitDerivationError> {
    validate_digest(new_base_tree_id, "new_base_tree_id")?;
    if stack.is_empty() {
        return Err(CommitDerivationError::EmptyRebaseStack);
    }
    if stack.len() > MAX_REBASE_CHAIN_STEPS {
        return Err(CommitDerivationError::RebaseStackTooLong {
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
            return Err(CommitDerivationError::BrokenRebaseChain {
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
) -> Result<Vec<String>, CommitDerivationError> {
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
        ch.to_string().repeat(BLAKE3_HEX_LEN)
    }

    fn hermetic_record(parent: &str, recipe: &str, tool: &str, tree: &str) -> CommitDerivationRecord {
        CommitDerivationRecord::record(
            CommitDerivationInput {
                parent_tree_ids: vec![parent.to_owned()],
                mode: CommitDerivationMode::HermeticRecipe,
                recipe_digest: recipe.to_owned(),
                tool_closure_digest: tool.to_owned(),
                expected_tree_id: None,
                fod_provenance: None,
            },
            tree.to_owned(),
        )
        .unwrap_or_else(|_| unreachable!())
    }

    // r[verify derive.vcs.schema]
    // r[verify derive.vcs.verify]
    #[test]
    fn record_and_receipt_round_trip_deterministically() {
        let rec = hermetic_record(&hex('1'), &hex('2'), &hex('3'), &hex('4'));
        assert!(rec.validate().is_ok());

        let receipt = CommitDerivationReceipt::emit(&rec).unwrap_or_else(|_| unreachable!());
        assert!(receipt.verify(&rec).is_ok());
        assert!(verify_replayed_tree_id(&rec, &hex('4')).is_ok());

        let rec2 = hermetic_record(&hex('1'), &hex('2'), &hex('3'), &hex('4'));
        assert_eq!(rec.drv_id, rec2.drv_id);
        assert_eq!(
            CommitDerivationReceipt::emit(&rec2).unwrap_or_else(|_| unreachable!()),
            receipt
        );
    }

    // r[verify derive.vcs.verify]
    #[test]
    fn tampered_tree_id_receipt_and_replayed_tree_fail_closed() {
        let rec = hermetic_record(&hex('1'), &hex('2'), &hex('3'), &hex('4'));
        let mut tampered_receipt =
            CommitDerivationReceipt::emit(&rec).unwrap_or_else(|_| unreachable!());
        tampered_receipt.tree_id = hex('f');
        assert!(matches!(
            tampered_receipt.verify(&rec),
            Err(CommitDerivationError::TamperedReceipt { .. })
        ));

        // Even if an attacker re-signs/recomputes receipt_digest with a forged tree_id,
        // verification against the record fails closed with TamperedTreeId.
        let forged_digest = compute_receipt_digest(
            &rec.drv_id,
            &hex('f'),
            rec.mode,
            &rec.recipe_digest,
            &rec.tool_closure_digest,
            rec.expected_tree_id.as_deref(),
        )
        .unwrap_or_else(|_| unreachable!());
        tampered_receipt.receipt_digest = forged_digest;
        assert!(matches!(
            tampered_receipt.verify(&rec),
            Err(CommitDerivationError::TamperedTreeId { .. })
        ));

        assert!(matches!(
            verify_replayed_tree_id(&rec, &hex('e')),
            Err(CommitDerivationError::TamperedTreeId { .. })
        ));
    }

    // r[verify derive.vcs.fod]
    #[test]
    fn unpinned_or_mismatched_fod_output_fails_closed() {
        let unpinned = CommitDerivationRecord::record(
            CommitDerivationInput {
                parent_tree_ids: vec![hex('1')],
                mode: CommitDerivationMode::FodInference,
                recipe_digest: hex('2'),
                tool_closure_digest: hex('3'),
                expected_tree_id: None,
                fod_provenance: None,
            },
            hex('4'),
        );
        assert_eq!(unpinned, Err(CommitDerivationError::UnpinnedFodOutput));

        let mismatched = CommitDerivationRecord::record(
            CommitDerivationInput {
                parent_tree_ids: vec![hex('1')],
                mode: CommitDerivationMode::FodInference,
                recipe_digest: hex('2'),
                tool_closure_digest: hex('3'),
                expected_tree_id: Some(hex('9')),
                fod_provenance: Some(FodInferenceProvenance {
                    prompt_digest: hex('a'),
                    model_weights_blake3: hex('b'),
                    sampler_params: "temp=0.0,top_p=1.0".to_owned(),
                    seed: 42,
                }),
            },
            hex('4'),
        );
        assert!(matches!(
            mismatched,
            Err(CommitDerivationError::ExpectedTreeIdMismatch { .. })
        ));

        // Uppercase hex is rejected fail-closed.
        let uppercase = CommitDerivationRecord::record(
            CommitDerivationInput {
                parent_tree_ids: vec![hex('A')],
                mode: CommitDerivationMode::HermeticRecipe,
                recipe_digest: hex('2'),
                tool_closure_digest: hex('3'),
                expected_tree_id: None,
                fod_provenance: None,
            },
            hex('4'),
        );
        assert!(matches!(
            uppercase,
            Err(CommitDerivationError::InvalidDigest { .. })
        ));
    }

    // r[verify derive.vcs.rebase_replay]
    // r[verify derive.vcs.early_cutoff]
    #[test]
    fn rebase_replay_short_circuits_downstream_when_step_converges_to_known_tree_id() {
        let old_base = hex('0');
        let new_base = hex('a');
        let d0 = hermetic_record(&old_base, &hex('1'), &hex('9'), &hex('2'));
        let d1 = hermetic_record(&d0.tree_id, &hex('3'), &hex('9'), &hex('4'));
        let d2 = hermetic_record(&d1.tree_id, &hex('5'), &hex('9'), &hex('6'));

        let mut index = CommitDerivationIndex::new();
        assert!(index.insert_record(&d0).is_ok());
        assert!(index.insert_record(&d1).is_ok());
        assert!(index.insert_record(&d2).is_ok());

        let stack = vec![d0.clone(), d1.clone(), d2.clone()];
        let mut invoked_steps = Vec::new();
        let (plan, materialized) = execute_derivation_rebase(
            &stack,
            &new_base,
            &mut index,
            RebasePolicy::default(),
            |rec, _parents, _new_drv| {
                invoked_steps.push(rec.drv_id.clone());
                // Replaying D0 on new_base converges to D0's original tree_id!
                Ok(d0.tree_id.clone())
            },
        )
        .unwrap_or_else(|_| unreachable!());

        // Only D0 was replayed; D1 and D2 were short-circuited without invoking replay_fn.
        assert_eq!(invoked_steps, vec![d0.drv_id.clone()]);
        assert_eq!(plan.replayed_count, 1);
        assert_eq!(plan.short_circuited_count, 2);
        assert_eq!(plan.cutoff_step_index, Some(1));
        assert_eq!(plan.final_tree_id.as_deref(), Some(d2.tree_id.as_str()));
        assert_eq!(materialized.len(), 3);
        assert_eq!(
            materialized.get(2).map(|r| r.tree_id.as_str()),
            Some(d2.tree_id.as_str())
        );
    }

    // r[verify derive.vcs.rebase_replay]
    #[test]
    fn rebase_replays_all_steps_when_tree_id_diverges_and_rejects_equivocation() {
        let old_base = hex('0');
        let new_base = hex('b');
        let d0 = hermetic_record(&old_base, &hex('1'), &hex('9'), &hex('2'));
        let d1 = hermetic_record(&d0.tree_id, &hex('3'), &hex('9'), &hex('4'));

        let mut index = CommitDerivationIndex::new();
        assert!(index.insert_record(&d0).is_ok());
        assert!(index.insert_record(&d1).is_ok());

        let mut calls: usize = 0;
        let (plan, _) = execute_derivation_rebase(
            &[d0.clone(), d1],
            &new_base,
            &mut index,
            RebasePolicy::default(),
            |_rec, _parents, _new_drv| {
                calls = calls.saturating_add(1);
                if calls == 1 {
                    Ok(hex('c'))
                } else {
                    Ok(hex('d'))
                }
            },
        )
        .unwrap_or_else(|_| unreachable!());

        assert_eq!(calls, 2);
        assert_eq!(plan.replayed_count, 2);
        assert_eq!(plan.short_circuited_count, 0);
        assert_eq!(plan.cutoff_step_index, None);
        assert_eq!(plan.final_tree_id, Some(hex('d')));

        // Inserting a conflicting tree_id for an existing drv_id fails closed.
        assert!(matches!(
            index.insert_mapping(&d0.drv_id, &hex('f')),
            Err(CommitDerivationError::EquivocationDetected { .. })
        ));
    }
}
