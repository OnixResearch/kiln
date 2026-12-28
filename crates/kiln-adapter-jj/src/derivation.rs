//! Purely-functional commit-derivation recording, receipt verification,
//! intent-preserving Jujutsu rebase replay planning, and BLAKE3 `tree_id`
//! early-cutoff short-circuiting.
//!
//! Shares core derivation recording, receipt verification, and rebase planning
//! with [`kiln_ci_core::commit_derivation`] while adding Jujutsu-specific
//! `commit_id` / `change_id` entry bindings.

use std::collections::BTreeMap;
use std::fmt;

use kiln_ci_core::commit_derivation::{
    self as core_drv, CommitDerivationError, CommitDerivationIndex, RebasePolicy,
    RebaseStepDisposition, is_canonical_blake3_hex,
};
pub use kiln_ci_core::commit_derivation::{
    COMMIT_DERIVATION_DRV_DOMAIN, COMMIT_DERIVATION_RECEIPT_DOMAIN, COMMIT_DERIVATION_SCHEMA,
    CommitDerivationInput, CommitDerivationMode, CommitDerivationReceipt, CommitDerivationRecord,
    FodInferenceProvenance, MAX_DERIVATION_PARENTS, MAX_REBASE_CHAIN_STEPS,
    MAX_SAMPLER_PARAMS_BYTES,
};
use kiln_ci_core::source::valid_jujutsu_change_id;
use kiln_codec::identity_from_bytes;
use kiln_types::push_framed_bytes;
use serde::{Deserialize, Serialize};

/// Canonical schema identifier for `inference-lab` / `lattice` FOD envelopes.
pub const FOD_ENVELOPE_SCHEMA: &str = "mantle.vcs.fod-envelope.v1";

/// Domain tag separating FOD envelope recipe digests.
pub const FOD_ENVELOPE_RECIPE_DOMAIN: &str = "mantle.vcs.fod-envelope.recipe.v1";

/// Domain tag separating `--re-infer` provenance chain receipts.
pub const FOD_RE_INFER_CHAIN_DOMAIN: &str = "mantle.vcs.fod-re-infer.chain.v1";

/// Maximum number of `drv_id -> tree_id` mappings admitted into a local cache.
pub const MAX_KNOWN_TREE_CACHE_ENTRIES: usize = core_drv::MAX_KNOWN_TREE_INDEX_ENTRIES;

/// Bounded `drv_id -> tree_id` cache for Jujutsu rebase early-cutoff short-circuiting.
pub type DerivationTreeCache = CommitDerivationIndex;

/// Controls whether FOD commits reuse pinned outputs or re-infer during rebase.
pub type JjRebasePolicy = RebasePolicy;

/// Planned action for a single revision in a Jujutsu derivation rebase.
pub type JjRebaseAction = RebaseStepDisposition;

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
    UnexpectedFodProvenance,
    InvalidFodProvenance {
        reason: String,
    },
    ReInferRequiresFodMode,
    ReInferEnvelopeUnchanged,
    InvalidReInferFlag {
        flag: String,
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

impl From<CommitDerivationError> for JjDerivationError {
    fn from(error: CommitDerivationError) -> Self {
        match error {
            CommitDerivationError::InvalidSchemaVersion { actual } => {
                Self::InvalidSchemaVersion { actual }
            }
            CommitDerivationError::InvalidDigest { field } => Self::InvalidDigest { field },
            CommitDerivationError::TooManyParents { count, max } => {
                Self::TooManyParents { count, max }
            }
            CommitDerivationError::UnsortedOrDuplicateParents => Self::UnsortedOrDuplicateParents,
            CommitDerivationError::UnpinnedFodOutput => Self::UnpinnedFodOutput,
            CommitDerivationError::UnexpectedFodProvenance => Self::UnexpectedFodProvenance,
            CommitDerivationError::InvalidFodProvenance { reason } => Self::InvalidFodProvenance {
                reason: reason.to_owned(),
            },
            CommitDerivationError::ExpectedTreeIdMismatch { expected, actual } => {
                Self::ExpectedTreeIdMismatch { expected, actual }
            }
            CommitDerivationError::DrvIdMismatch { expected, actual } => {
                Self::DrvIdMismatch { expected, actual }
            }
            CommitDerivationError::TamperedTreeId { expected, actual } => {
                Self::TamperedTreeId { expected, actual }
            }
            CommitDerivationError::TamperedReceipt { field } => Self::TamperedReceipt { field },
            CommitDerivationError::EquivocationDetected {
                drv_id,
                existing_tree_id,
                conflicting_tree_id,
            } => Self::EquivocationDetected {
                drv_id,
                existing_tree_id,
                conflicting_tree_id,
            },
            CommitDerivationError::IndexBoundExceeded { count, max } => {
                Self::CacheBoundExceeded { count, max }
            }
            CommitDerivationError::EmptyRebaseStack => Self::EmptyRebaseStack,
            CommitDerivationError::RebaseStackTooLong { count, max } => {
                Self::RebaseStackTooLong { count, max }
            }
            CommitDerivationError::BrokenRebaseChain {
                step_index,
                expected_parent_tree_id,
            } => Self::BrokenRebaseChain {
                step_index,
                expected_parent_tree_id,
            },
            CommitDerivationError::EncodingFailed => Self::EncodingFailed,
        }
    }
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
            Self::UnexpectedFodProvenance => {
                write!(
                    f,
                    "fod_provenance is only valid for fod_inference derivations"
                )
            }
            Self::InvalidFodProvenance { reason } => {
                write!(f, "invalid FOD inference provenance: {reason}")
            }
            Self::ReInferRequiresFodMode => {
                write!(
                    f,
                    "jj rebase --re-infer is only valid for fod_inference derivations"
                )
            }
            Self::ReInferEnvelopeUnchanged => {
                write!(
                    f,
                    "jj rebase --re-infer requires a new parent_tree_id, model_weights_blake3, prompt_digest, sampler_params, or seed"
                )
            }
            Self::InvalidReInferFlag { flag } => {
                write!(
                    f,
                    "unsupported jj derivation rebase flag '{flag}'; expected '--re-infer'"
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
                write!(
                    f,
                    "commit derivation receipt failed verification on '{field}'"
                )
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
            Self::EmptyRebaseStack => {
                write!(f, "rebase stack must contain at least one derivation")
            }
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
        self.receipt
            .verify(&self.derivation)
            .map_err(JjDerivationError::from)
    }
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
    let plan = core_drv::plan_derivation_rebase(
        stack,
        new_base_tree_id,
        observed_replay_trees,
        cache,
        policy,
    )?;
    Ok(JjDerivationRebasePlan {
        new_base_tree_id: plan.new_base_tree_id,
        steps: plan
            .steps
            .into_iter()
            .map(|step| JjRebaseStep {
                step_index: step.step_index,
                original_drv_id: step.original_drv_id,
                original_tree_id: step.original_tree_id,
                mode: step.mode,
                action: step.disposition,
            })
            .collect(),
        replayed_count: plan.replayed_count,
        short_circuited_count: plan.short_circuited_count,
        cutoff_step_index: plan.cutoff_step_index,
        final_tree_id: plan.final_tree_id,
    })
}

/// Pinned Fixed-Output Inference Derivation envelope exchanged between
/// `jj rebase --re-infer` and the `inference-lab` / `lattice` inference adapter.
// r[impl derive.frontier.re_infer_fod]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FodInferenceEnvelope {
    pub schema_version: String,
    pub parent_tree_id: String,
    pub prompt_digest: String,
    pub model_weights_blake3: String,
    pub sampler_params: String,
    pub seed: u64,
    pub expected_tree_id: String,
}

impl FodInferenceEnvelope {
    /// Fail-closed validation of schema, canonical BLAKE3 digests, and sampler bounds.
    // r[impl derive.frontier.re_infer_fod]
    pub fn validate(&self) -> Result<(), JjDerivationError> {
        if self.schema_version != FOD_ENVELOPE_SCHEMA {
            return Err(JjDerivationError::InvalidSchemaVersion {
                actual: self.schema_version.clone(),
            });
        }
        validate_blake3_digest(&self.parent_tree_id, "fod_envelope.parent_tree_id")?;
        validate_blake3_digest(&self.prompt_digest, "fod_envelope.prompt_digest")?;
        validate_blake3_digest(
            &self.model_weights_blake3,
            "fod_envelope.model_weights_blake3",
        )?;
        validate_blake3_digest(&self.expected_tree_id, "fod_envelope.expected_tree_id")?;
        validate_sampler_params(&self.sampler_params)?;
        Ok(())
    }

    /// Compute the deterministic BLAKE3 recipe digest binding this FOD envelope's
    /// `(prompt_digest, model_weights_blake3, sampler_params, seed)`.
    // r[impl derive.frontier.re_infer_fod]
    pub fn compute_recipe_digest(&self) -> Result<String, JjDerivationError> {
        self.validate()?;
        compute_fod_recipe_digest(
            &self.prompt_digest,
            &self.model_weights_blake3,
            &self.sampler_params,
            self.seed,
        )
    }

    /// Materialize a validated [`CommitDerivationRecord`] bound to this FOD envelope.
    // r[impl derive.frontier.re_infer_fod]
    pub fn to_commit_derivation(
        &self,
        tool_closure_digest: String,
    ) -> Result<CommitDerivationRecord, JjDerivationError> {
        let recipe_digest = self.compute_recipe_digest()?;
        let provenance = FodInferenceProvenance {
            prompt_digest: self.prompt_digest.clone(),
            model_weights_blake3: self.model_weights_blake3.clone(),
            sampler_params: self.sampler_params.clone(),
            seed: self.seed,
        };
        CommitDerivationRecord::record(
            CommitDerivationInput {
                parent_tree_ids: vec![self.parent_tree_id.clone()],
                mode: CommitDerivationMode::FodInference,
                recipe_digest,
                tool_closure_digest,
                expected_tree_id: Some(self.expected_tree_id.clone()),
                fod_provenance: Some(provenance),
            },
            self.expected_tree_id.clone(),
        )
        .map_err(JjDerivationError::from)
    }
}

/// Explicit `jj rebase --re-infer` dispatch request targeting a new parent tree
/// and/or upgraded pinned model weights without mutating historical FOD commits.
// r[impl derive.frontier.re_infer_fod]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FodReInferRequest {
    pub new_parent_tree_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_model_weights_blake3: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_prompt_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_sampler_params: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_seed: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_tool_closure_digest: Option<String>,
}

/// Unpinned inference dispatch prompt passed to `inference-lab` / `lattice`
/// during an explicit `jj rebase --re-infer`.
// r[impl derive.frontier.re_infer_fod]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FodReInferDispatchSpec {
    pub original_drv_id: String,
    pub original_expected_tree_id: String,
    pub parent_tree_id: String,
    pub prompt_digest: String,
    pub model_weights_blake3: String,
    pub sampler_params: String,
    pub seed: u64,
    pub tool_closure_digest: String,
    pub recipe_digest: String,
}

/// Sealed result of executing `jj rebase --re-infer`: emits a brand-new `drv_id`
/// and `expected_tree_id` with full chain provenance while leaving the
/// historical FOD commit immutable.
// r[impl derive.frontier.re_infer_fod]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FodReInferResult {
    pub original_drv_id: String,
    pub original_tree_id: String,
    pub original_model_weights_blake3: String,
    pub new_envelope: FodInferenceEnvelope,
    pub new_record: CommitDerivationRecord,
    pub new_receipt: CommitDerivationReceipt,
    pub chain_provenance_digest: String,
}

/// Parse Jujutsu derivation rebase flags fail-closed, recognizing `--re-infer`.
// r[impl derive.frontier.re_infer_fod]
pub fn parse_rebase_fod_flags(flags: &[&str]) -> Result<JjRebasePolicy, JjDerivationError> {
    let mut re_infer_fod = false;
    for &flag in flags {
        match flag {
            "--re-infer" => re_infer_fod = true,
            other => {
                return Err(JjDerivationError::InvalidReInferFlag {
                    flag: other.to_owned(),
                });
            }
        }
    }
    Ok(JjRebasePolicy { re_infer_fod })
}

/// Plan a fail-closed `inference-lab` / `lattice` dispatch envelope for
/// `jj rebase --re-infer` without mutating `historical`.
// r[impl derive.frontier.re_infer_fod]
pub fn plan_fod_re_infer(
    historical: &CommitDerivationRecord,
    request: &FodReInferRequest,
) -> Result<FodReInferDispatchSpec, JjDerivationError> {
    historical.validate()?;
    if historical.mode != CommitDerivationMode::FodInference {
        return Err(JjDerivationError::ReInferRequiresFodMode);
    }
    let Some(original_expected_tree_id) = historical.expected_tree_id.as_ref() else {
        return Err(JjDerivationError::UnpinnedFodOutput);
    };
    let Some(orig_prov) = historical.fod_provenance.as_ref() else {
        return Err(JjDerivationError::InvalidFodProvenance {
            reason: "historical fod_inference record is missing fod_provenance".to_owned(),
        });
    };
    orig_prov.validate()?;

    validate_blake3_digest(&request.new_parent_tree_id, "re_infer.new_parent_tree_id")?;
    let model_weights_blake3 = match &request.new_model_weights_blake3 {
        Some(weights) => {
            validate_blake3_digest(weights, "re_infer.new_model_weights_blake3")?;
            weights.clone()
        }
        None => orig_prov.model_weights_blake3.clone(),
    };
    let prompt_digest = match &request.new_prompt_digest {
        Some(prompt) => {
            validate_blake3_digest(prompt, "re_infer.new_prompt_digest")?;
            prompt.clone()
        }
        None => orig_prov.prompt_digest.clone(),
    };
    let sampler_params = match &request.new_sampler_params {
        Some(params) => {
            validate_sampler_params(params)?;
            params.clone()
        }
        None => orig_prov.sampler_params.clone(),
    };
    let seed = request.new_seed.unwrap_or(orig_prov.seed);
    let tool_closure_digest = match &request.new_tool_closure_digest {
        Some(tool) => {
            validate_blake3_digest(tool, "re_infer.new_tool_closure_digest")?;
            tool.clone()
        }
        None => historical.tool_closure_digest.clone(),
    };

    let same_parent = historical.parent_tree_ids.len() == 1
        && historical
            .parent_tree_ids
            .first()
            .is_some_and(|p| p == &request.new_parent_tree_id);
    if same_parent
        && model_weights_blake3 == orig_prov.model_weights_blake3
        && prompt_digest == orig_prov.prompt_digest
        && sampler_params == orig_prov.sampler_params
        && seed == orig_prov.seed
        && tool_closure_digest == historical.tool_closure_digest
    {
        return Err(JjDerivationError::ReInferEnvelopeUnchanged);
    }

    let recipe_digest =
        compute_fod_recipe_digest(&prompt_digest, &model_weights_blake3, &sampler_params, seed)?;

    Ok(FodReInferDispatchSpec {
        original_drv_id: historical.drv_id.clone(),
        original_expected_tree_id: original_expected_tree_id.clone(),
        parent_tree_id: request.new_parent_tree_id.clone(),
        prompt_digest,
        model_weights_blake3,
        sampler_params,
        seed,
        tool_closure_digest,
        recipe_digest,
    })
}

/// Execute `jj rebase --re-infer` against an injected `inference-lab` / `lattice`
/// inference adapter callback, emitting a brand-new `drv_id`, pinned
/// `expected_tree_id`, receipt, and chain provenance digest while keeping
/// `historical` strictly immutable.
// r[impl derive.frontier.re_infer_fod]
pub fn execute_fod_re_infer<F>(
    historical: &CommitDerivationRecord,
    request: &FodReInferRequest,
    policy: JjRebasePolicy,
    infer_fn: F,
) -> Result<FodReInferResult, JjDerivationError>
where
    F: FnOnce(&FodReInferDispatchSpec) -> Result<String, JjDerivationError>,
{
    if !policy.re_infer_fod {
        return Err(JjDerivationError::InvalidReInferFlag {
            flag: "re_infer_fod=false".to_owned(),
        });
    }
    let dispatch = plan_fod_re_infer(historical, request)?;
    let materialized_tree_id = infer_fn(&dispatch)?;
    validate_blake3_digest(&materialized_tree_id, "re_infer.materialized_tree_id")?;

    let new_envelope = FodInferenceEnvelope {
        schema_version: FOD_ENVELOPE_SCHEMA.to_owned(),
        parent_tree_id: dispatch.parent_tree_id,
        prompt_digest: dispatch.prompt_digest,
        model_weights_blake3: dispatch.model_weights_blake3,
        sampler_params: dispatch.sampler_params,
        seed: dispatch.seed,
        expected_tree_id: materialized_tree_id,
    };
    let new_record = new_envelope.to_commit_derivation(dispatch.tool_closure_digest)?;
    let new_receipt = CommitDerivationReceipt::emit(&new_record)?;
    new_receipt.verify(&new_record)?;

    let orig_weights = historical
        .fod_provenance
        .as_ref()
        .map(|p| p.model_weights_blake3.clone())
        .ok_or_else(|| JjDerivationError::InvalidFodProvenance {
            reason: "missing historical fod_provenance".to_owned(),
        })?;
    let chain_provenance_digest = compute_fod_re_infer_chain_digest(
        &historical.drv_id,
        &historical.tree_id,
        &orig_weights,
        &new_record.drv_id,
        &new_record.tree_id,
        &new_envelope.model_weights_blake3,
    )?;

    Ok(FodReInferResult {
        original_drv_id: historical.drv_id.clone(),
        original_tree_id: historical.tree_id.clone(),
        original_model_weights_blake3: orig_weights,
        new_envelope,
        new_record,
        new_receipt,
        chain_provenance_digest,
    })
}

fn compute_fod_recipe_digest(
    prompt_digest: &str,
    model_weights_blake3: &str,
    sampler_params: &str,
    seed: u64,
) -> Result<String, JjDerivationError> {
    let mut framed = Vec::new();
    push_framed_bytes(&mut framed, FOD_ENVELOPE_RECIPE_DOMAIN.as_bytes(), "domain")
        .map_err(|_| JjDerivationError::EncodingFailed)?;
    push_framed_bytes(&mut framed, prompt_digest.as_bytes(), "prompt_digest")
        .map_err(|_| JjDerivationError::EncodingFailed)?;
    push_framed_bytes(
        &mut framed,
        model_weights_blake3.as_bytes(),
        "model_weights_blake3",
    )
    .map_err(|_| JjDerivationError::EncodingFailed)?;
    push_framed_bytes(&mut framed, sampler_params.as_bytes(), "sampler_params")
        .map_err(|_| JjDerivationError::EncodingFailed)?;
    push_framed_bytes(&mut framed, &seed.to_le_bytes(), "seed")
        .map_err(|_| JjDerivationError::EncodingFailed)?;
    let content_id = identity_from_bytes(&framed).map_err(|_| JjDerivationError::EncodingFailed)?;
    Ok(content_id.as_str().to_owned())
}

fn compute_fod_re_infer_chain_digest(
    original_drv_id: &str,
    original_tree_id: &str,
    original_model_weights: &str,
    new_drv_id: &str,
    new_tree_id: &str,
    new_model_weights: &str,
) -> Result<String, JjDerivationError> {
    let mut framed = Vec::new();
    for (label, value) in [
        ("domain", FOD_RE_INFER_CHAIN_DOMAIN),
        ("original_drv_id", original_drv_id),
        ("original_tree_id", original_tree_id),
        ("original_model_weights", original_model_weights),
        ("new_drv_id", new_drv_id),
        ("new_tree_id", new_tree_id),
        ("new_model_weights", new_model_weights),
    ] {
        push_framed_bytes(&mut framed, value.as_bytes(), label)
            .map_err(|_| JjDerivationError::EncodingFailed)?;
    }
    let content_id = identity_from_bytes(&framed).map_err(|_| JjDerivationError::EncodingFailed)?;
    Ok(content_id.as_str().to_owned())
}

fn validate_blake3_digest(value: &str, field: &'static str) -> Result<(), JjDerivationError> {
    if !is_canonical_blake3_hex(value) {
        return Err(JjDerivationError::InvalidDigest {
            field: field.to_owned(),
        });
    }
    Ok(())
}

fn validate_sampler_params(sampler_params: &str) -> Result<(), JjDerivationError> {
    if sampler_params.is_empty()
        || sampler_params.len() > MAX_SAMPLER_PARAMS_BYTES
        || sampler_params.as_bytes().contains(&0)
    {
        return Err(JjDerivationError::InvalidFodProvenance {
            reason: "sampler_params must be non-empty, <= 1024 bytes, and NUL-free".to_owned(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use kiln_ci_core::commit_derivation::compute_receipt_digest;

    use super::*;

    fn hex(ch: char) -> String {
        ch.to_string().repeat(64)
    }

    fn commit_hex(ch: char) -> String {
        ch.to_string().repeat(crate::cli::COMMIT_ID_HEX)
    }

    fn hermetic(parent: &str, recipe: &str, tool: &str, tree: &str) -> CommitDerivationRecord {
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
            CommitDerivationInput {
                parent_tree_ids: vec![hex('1')],
                mode: CommitDerivationMode::FodInference,
                recipe_digest: hex('2'),
                tool_closure_digest: hex('3'),
                expected_tree_id: None,
                fod_provenance: None,
            },
            hex('4'),
        )
        .map_err(JjDerivationError::from);
        assert_eq!(err, Err(JjDerivationError::UnpinnedFodOutput));

        let fod = CommitDerivationRecord::record(
            CommitDerivationInput {
                parent_tree_ids: vec![hex('0')],
                mode: CommitDerivationMode::FodInference,
                recipe_digest: hex('a'),
                tool_closure_digest: hex('9'),
                expected_tree_id: Some(hex('2')),
                fod_provenance: None,
            },
            hex('2'),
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

    // r[verify derive.frontier.re_infer_fod]
    #[test]
    fn jj_rebase_re_infer_emits_new_fod_derivation_without_mutating_history() {
        let envelope_v0 = FodInferenceEnvelope {
            schema_version: FOD_ENVELOPE_SCHEMA.to_owned(),
            parent_tree_id: hex('0'),
            prompt_digest: hex('1'),
            model_weights_blake3: hex('2'),
            sampler_params: "temp=0.0,top_p=1.0".to_owned(),
            seed: 42,
            expected_tree_id: hex('3'),
        };
        let historical = envelope_v0
            .to_commit_derivation(hex('9'))
            .unwrap_or_else(|e| unreachable!("{e}"));
        let historical_snapshot = historical.clone();
        let historical_receipt =
            CommitDerivationReceipt::emit(&historical).unwrap_or_else(|e| unreachable!("{e}"));

        let policy =
            parse_rebase_fod_flags(&["--re-infer"]).unwrap_or_else(|e| unreachable!("{e}"));
        assert!(policy.re_infer_fod);

        // Re-infer onto a new parent_tree_id AND upgraded pinned model weights.
        let req = FodReInferRequest {
            new_parent_tree_id: hex('a'),
            new_model_weights_blake3: Some(hex('b')),
            new_prompt_digest: None,
            new_sampler_params: None,
            new_seed: Some(43),
            new_tool_closure_digest: None,
        };
        let result = execute_fod_re_infer(&historical, &req, policy, |dispatch| {
            assert_eq!(dispatch.original_drv_id, historical.drv_id);
            assert_eq!(dispatch.parent_tree_id, hex('a'));
            assert_eq!(dispatch.model_weights_blake3, hex('b'));
            assert_eq!(dispatch.prompt_digest, hex('1'));
            assert_eq!(dispatch.seed, 43);
            Ok(hex('c'))
        })
        .unwrap_or_else(|e| unreachable!("{e}"));

        // New drv_id & expected_tree_id emitted with full provenance.
        assert_ne!(result.new_record.drv_id, historical.drv_id);
        assert_eq!(result.new_record.tree_id, hex('c'));
        assert_eq!(result.new_envelope.expected_tree_id, hex('c'));
        assert_eq!(result.original_drv_id, historical.drv_id);
        assert_eq!(result.original_tree_id, hex('3'));
        assert_eq!(result.original_model_weights_blake3, hex('2'));
        assert!(is_canonical_blake3_hex(&result.chain_provenance_digest));
        assert!(result.new_receipt.verify(&result.new_record).is_ok());

        // Historical FOD record & receipt remain strictly untouched and valid.
        assert_eq!(historical, historical_snapshot);
        assert!(historical_receipt.verify(&historical).is_ok());
    }

    // r[verify derive.frontier.re_infer_fod]
    #[test]
    fn jj_rebase_re_infer_fails_closed_on_invalid_envelopes_flags_and_non_fod_commits() {
        // Unsupported flag fails closed.
        assert!(matches!(
            parse_rebase_fod_flags(&["--force-rewrite-history"]),
            Err(JjDerivationError::InvalidReInferFlag { .. })
        ));

        // Invalid/uppercase digest or empty sampler_params in FOD envelope fails closed.
        let bad_envelope = FodInferenceEnvelope {
            schema_version: FOD_ENVELOPE_SCHEMA.to_owned(),
            parent_tree_id: hex('A'),
            prompt_digest: hex('1'),
            model_weights_blake3: hex('2'),
            sampler_params: "temp=0.0".to_owned(),
            seed: 1,
            expected_tree_id: hex('3'),
        };
        assert!(matches!(
            bad_envelope.validate(),
            Err(JjDerivationError::InvalidDigest { .. })
        ));

        let empty_sampler = FodInferenceEnvelope {
            schema_version: FOD_ENVELOPE_SCHEMA.to_owned(),
            parent_tree_id: hex('0'),
            prompt_digest: hex('1'),
            model_weights_blake3: hex('2'),
            sampler_params: String::new(),
            seed: 1,
            expected_tree_id: hex('3'),
        };
        assert!(matches!(
            empty_sampler.validate(),
            Err(JjDerivationError::InvalidFodProvenance { .. })
        ));

        // Attempting --re-infer on a non-FOD (HermeticRecipe) commit fails closed.
        let hermetic_rec = hermetic(&hex('0'), &hex('1'), &hex('2'), &hex('3'));
        let req = FodReInferRequest {
            new_parent_tree_id: hex('a'),
            new_model_weights_blake3: None,
            new_prompt_digest: None,
            new_sampler_params: None,
            new_seed: None,
            new_tool_closure_digest: None,
        };
        assert_eq!(
            plan_fod_re_infer(&hermetic_rec, &req),
            Err(JjDerivationError::ReInferRequiresFodMode)
        );

        // No-op re-infer (identical parent, weights, prompt, sampler, seed) fails closed.
        let fod_env = FodInferenceEnvelope {
            schema_version: FOD_ENVELOPE_SCHEMA.to_owned(),
            parent_tree_id: hex('0'),
            prompt_digest: hex('1'),
            model_weights_blake3: hex('2'),
            sampler_params: "temp=0.0".to_owned(),
            seed: 7,
            expected_tree_id: hex('3'),
        };
        let fod_rec = fod_env
            .to_commit_derivation(hex('9'))
            .unwrap_or_else(|e| unreachable!("{e}"));
        let noop_req = FodReInferRequest {
            new_parent_tree_id: hex('0'),
            new_model_weights_blake3: Some(hex('2')),
            new_prompt_digest: None,
            new_sampler_params: None,
            new_seed: Some(7),
            new_tool_closure_digest: None,
        };
        assert_eq!(
            plan_fod_re_infer(&fod_rec, &noop_req),
            Err(JjDerivationError::ReInferEnvelopeUnchanged)
        );

        // Executing without explicit --re-infer policy fails closed.
        assert!(matches!(
            execute_fod_re_infer(
                &fod_rec,
                &req,
                JjRebasePolicy {
                    re_infer_fod: false,
                },
                |_| Ok(hex('d')),
            ),
            Err(JjDerivationError::InvalidReInferFlag { .. })
        ));

        // Invalid output tree digest from inference adapter fails closed.
        assert!(matches!(
            execute_fod_re_infer(
                &fod_rec,
                &req,
                JjRebasePolicy { re_infer_fod: true },
                |_| Ok("not-a-blake3-digest".to_owned()),
            ),
            Err(JjDerivationError::InvalidDigest { .. })
        ));
    }
}
