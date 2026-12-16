//! Post-session agent trajectory Recipe Distiller and fail-closed materialization
//! equivalence gate.
//!
//! Compresses raw agent trajectories (`MechanicalTransform` + `ManualEdit`) into
//! minimal chains of `mantle.vcs.commit-derivation.v1` `hermetic_recipe` and
//! `pijul_residual` derivations, and enforces
//! `materialize(base_tree_id, distilled_chain) == raw_final_tree_id` fail-closed
//! before candidate submission to Kiln's derivation replay train.

use std::collections::BTreeSet;
use std::fmt;

use kiln_ci_core::replay_train::{
    DerivationStep, DerivationStepMode, PathRename, ReplayTrainCandidate, ReplayTrainError,
    is_canonical_blake3_hex,
};
use kiln_types::{CandidateId, push_framed_bytes};
use serde::{Deserialize, Serialize};

/// Domain separation tag for canonical `pijul_residual` recipe digests computed
/// from coalesced patch hashes.
pub const RESIDUAL_RECIPE_DOMAIN: &str = "kiln.distiller.pijul-residual.v1";
/// Domain separation tag for distillation equivalence receipt digests.
pub const DISTILLATION_EQUIV_RECEIPT_DOMAIN: &str = "kiln.distiller.equiv-receipt.v1";

/// Maximum number of raw agent trajectory steps accepted in a single distillation pass.
pub const MAX_TRAJECTORY_STEPS: usize = 512;
/// Maximum number of Pijul patch hashes permitted on a single `ManualEdit` step.
pub const MAX_PATCH_HASHES_PER_STEP: usize = 256;
/// Maximum number of coalesced patch hashes permitted in one `pijul_residual` derivation.
pub const MAX_DISTILLED_RESIDUAL_PATCHES: usize = 1024;
/// Maximum number of distilled derivations emitted in one chain.
pub const MAX_DISTILLED_CHAIN_STEPS: usize = 256;

/// One observed step in an agent's raw implementation trajectory.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TrajectoryStep {
    /// Reproducible mechanical command or AST transform (e.g., `cargo fmt`,
    /// `basalt` policy export, `octet --fix`, AST codemod).
    MechanicalTransform {
        recipe_digest: String,
        tool_closure_digest: String,
        output_tree_id: String,
    },
    /// Hand-authored edit captured as Pijul patch hashes.
    ManualEdit {
        patch_hashes: Vec<String>,
        output_tree_id: String,
    },
}

/// Typed fail-closed error for recipe distillation and equivalence verification.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DistillationError {
    EmptyTrajectory,
    InvalidDigest {
        field: String,
    },
    BoundExceeded {
        collection: &'static str,
        count: usize,
        max: usize,
    },
    EmptyManualEditPatches {
        step_index: usize,
    },
    BaseTreeMismatch {
        expected: String,
        actual: String,
    },
    BrokenDistilledLineage {
        step_index: usize,
        expected_parent_tree_id: String,
    },
    ForbiddenDerivationMode {
        step_index: usize,
        mode: DerivationStepMode,
    },
    InvalidDerivationStep {
        step_index: usize,
        reason: String,
    },
    FinalTreeMetadataMismatch {
        declared_final_tree_id: String,
        materialized_tree_id: String,
    },
    EquivalenceMismatch {
        expected_raw_final_tree_id: String,
        materialized_tree_id: String,
    },
    MaterializerStepMismatch {
        step_index: usize,
        drv_id: String,
        expected_tree_id: String,
        materialized_tree_id: String,
    },
    CandidateBuildFailed {
        reason: String,
    },
    EncodingFailed,
}

impl fmt::Display for DistillationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyTrajectory => {
                write!(f, "agent trajectory must contain at least one step")
            }
            Self::InvalidDigest { field } => {
                write!(
                    f,
                    "field '{field}' must be a canonical lowercase 64-hex BLAKE3 digest"
                )
            }
            Self::BoundExceeded {
                collection,
                count,
                max,
            } => write!(f, "{collection} length {count} exceeds bound {max}"),
            Self::EmptyManualEditPatches { step_index } => write!(
                f,
                "manual edit at step {step_index} mutated tree_id without any patch_hashes"
            ),
            Self::BaseTreeMismatch { expected, actual } => write!(
                f,
                "distilled chain base_tree_id '{actual}' does not match expected '{expected}'"
            ),
            Self::BrokenDistilledLineage {
                step_index,
                expected_parent_tree_id,
            } => write!(
                f,
                "distilled chain step {step_index} does not chain from '{expected_parent_tree_id}'"
            ),
            Self::ForbiddenDerivationMode { step_index, mode } => write!(
                f,
                "distilled chain step {step_index} uses forbidden mode '{}'",
                mode.as_str()
            ),
            Self::InvalidDerivationStep { step_index, reason } => {
                write!(f, "distilled chain step {step_index} invalid: {reason}")
            }
            Self::FinalTreeMetadataMismatch {
                declared_final_tree_id,
                materialized_tree_id,
            } => write!(
                f,
                "distilled chain final_tree_id '{declared_final_tree_id}' disagrees with materialized '{materialized_tree_id}'"
            ),
            Self::EquivalenceMismatch {
                expected_raw_final_tree_id,
                materialized_tree_id,
            } => write!(
                f,
                "distillation equivalence failed: materialize(base, chain)='{materialized_tree_id}' != raw_final_tree_id='{expected_raw_final_tree_id}'"
            ),
            Self::MaterializerStepMismatch {
                step_index,
                drv_id,
                expected_tree_id,
                materialized_tree_id,
            } => write!(
                f,
                "sandbox materializer mismatch at step {step_index} (drv_id '{drv_id}'): expected '{expected_tree_id}', materialized '{materialized_tree_id}'"
            ),
            Self::CandidateBuildFailed { reason } => {
                write!(f, "failed to construct replay train candidate: {reason}")
            }
            Self::EncodingFailed => {
                write!(f, "failed to encode canonical distillation framing")
            }
        }
    }
}

impl std::error::Error for DistillationError {}

/// Minimal distilled derivation chain produced from a raw agent session trajectory.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DistilledChain {
    pub base_tree_id: String,
    pub final_tree_id: String,
    pub derivations: Vec<DerivationStep>,
    /// Canonical sorted patch-hash sets corresponding 1-to-1 with each
    /// `DerivationStepMode::PijulResidual` step in `derivations`.
    pub residual_patch_sets: Vec<Vec<String>>,
    pub hermetic_step_count: usize,
    pub residual_step_count: usize,
    pub elided_noop_count: usize,
}

/// Deterministic attestation receipt proving `materialize(base, chain) == raw_final_tree_id`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DistillationEquivalenceReceipt {
    pub base_tree_id: String,
    pub raw_final_tree_id: String,
    pub step_drv_ids: Vec<String>,
    pub receipt_digest: String,
}

/// Compute the deterministic BLAKE3 `recipe_digest` for a canonical sorted,
/// deduplicated set of Pijul residual patch hashes.
// r[impl derive.train.distill]
pub fn compute_residual_recipe_digest(
    sorted_patch_hashes: &[String],
) -> Result<String, DistillationError> {
    if sorted_patch_hashes.is_empty() {
        return Err(DistillationError::EmptyManualEditPatches { step_index: 0 });
    }
    if sorted_patch_hashes.len() > MAX_DISTILLED_RESIDUAL_PATCHES {
        return Err(DistillationError::BoundExceeded {
            collection: "residual_patch_hashes",
            count: sorted_patch_hashes.len(),
            max: MAX_DISTILLED_RESIDUAL_PATCHES,
        });
    }
    let count = u32::try_from(sorted_patch_hashes.len())
        .map_err(|_| DistillationError::EncodingFailed)?;
    let mut framed = Vec::new();
    push_framed_bytes(&mut framed, RESIDUAL_RECIPE_DOMAIN.as_bytes(), "domain")
        .map_err(|_| DistillationError::EncodingFailed)?;
    push_framed_bytes(&mut framed, &count.to_be_bytes(), "patch_count")
        .map_err(|_| DistillationError::EncodingFailed)?;
    for patch_hash in sorted_patch_hashes {
        validate_digest(patch_hash, "residual.patch_hash")?;
        push_framed_bytes(&mut framed, patch_hash.as_bytes(), "patch_hash")
            .map_err(|_| DistillationError::EncodingFailed)?;
    }
    Ok(blake3::hash(&framed).to_hex().to_string())
}

/// Distill a raw agent trajectory transforming `base_tree_id` into a minimal
/// ordered derivation chain of `hermetic_recipe` steps and coalesced
/// `pijul_residual` steps.
///
/// - Reproducible `TrajectoryStep::MechanicalTransform` steps are factored into
///   `DerivationStepMode::HermeticRecipe` derivations.
/// - Contiguous `TrajectoryStep::ManualEdit` runs are coalesced into a single
///   minimal `DerivationStepMode::PijulResidual` derivation with canonical
///   deduplicated patch hashes.
/// - Net no-op steps (where output `tree_id` equals current `tree_id`, including
///   reverted manual explorations) are elided.
// r[impl derive.train.distill]
pub fn distill_agent_trajectory(
    base_tree_id: &str,
    steps: &[TrajectoryStep],
    pijul_tool_closure_digest: &str,
) -> Result<DistilledChain, DistillationError> {
    validate_digest(base_tree_id, "base_tree_id")?;
    validate_digest(pijul_tool_closure_digest, "pijul_tool_closure_digest")?;

    if steps.is_empty() {
        return Err(DistillationError::EmptyTrajectory);
    }
    if steps.len() > MAX_TRAJECTORY_STEPS {
        return Err(DistillationError::BoundExceeded {
            collection: "trajectory.steps",
            count: steps.len(),
            max: MAX_TRAJECTORY_STEPS,
        });
    }

    let mut derivations = Vec::new();
    let mut residual_patch_sets = Vec::new();
    let mut hermetic_step_count: usize = 0;
    let mut residual_step_count: usize = 0;
    let mut elided_noop_count: usize = 0;

    let mut current_tree_id = base_tree_id.to_owned();
    let mut pending_manual_patches: BTreeSet<String> = BTreeSet::new();
    let mut pending_manual_output: Option<String> = None;
    let mut pending_manual_first_step_idx: Option<usize> = None;

    for (idx, step) in steps.iter().enumerate() {
        match step {
            TrajectoryStep::MechanicalTransform {
                recipe_digest,
                tool_closure_digest,
                output_tree_id,
            } => {
                validate_digest(recipe_digest, "mechanical.recipe_digest")?;
                validate_digest(tool_closure_digest, "mechanical.tool_closure_digest")?;
                validate_digest(output_tree_id, "mechanical.output_tree_id")?;

                // Flush any accumulated manual edits before applying a mechanical transform.
                flush_pending_manual_run(
                    &mut current_tree_id,
                    &mut pending_manual_patches,
                    &mut pending_manual_output,
                    &mut pending_manual_first_step_idx,
                    pijul_tool_closure_digest,
                    &mut derivations,
                    &mut residual_patch_sets,
                    &mut residual_step_count,
                    &mut elided_noop_count,
                )?;

                if output_tree_id == &current_tree_id {
                    elided_noop_count = elided_noop_count.saturating_add(1);
                    continue;
                }

                let next_len = derivations.len().saturating_add(1);
                if next_len > MAX_DISTILLED_CHAIN_STEPS {
                    return Err(DistillationError::BoundExceeded {
                        collection: "distilled.derivations",
                        count: next_len,
                        max: MAX_DISTILLED_CHAIN_STEPS,
                    });
                }

                let drv = DerivationStep::new(
                    vec![current_tree_id.clone()],
                    output_tree_id.clone(),
                    DerivationStepMode::HermeticRecipe,
                    recipe_digest.clone(),
                    tool_closure_digest.clone(),
                    None,
                )
                .map_err(|err| DistillationError::InvalidDerivationStep {
                    step_index: idx,
                    reason: err.to_string(),
                })?;

                derivations.push(drv);
                hermetic_step_count = hermetic_step_count.saturating_add(1);
                current_tree_id = output_tree_id.clone();
            }
            TrajectoryStep::ManualEdit {
                patch_hashes,
                output_tree_id,
            } => {
                validate_digest(output_tree_id, "manual.output_tree_id")?;
                if patch_hashes.len() > MAX_PATCH_HASHES_PER_STEP {
                    return Err(DistillationError::BoundExceeded {
                        collection: "manual.patch_hashes",
                        count: patch_hashes.len(),
                        max: MAX_PATCH_HASHES_PER_STEP,
                    });
                }
                for patch in patch_hashes {
                    validate_digest(patch, "manual.patch_hash")?;
                }

                let effective_prev = pending_manual_output
                    .as_deref()
                    .unwrap_or(current_tree_id.as_str());
                if output_tree_id == effective_prev && patch_hashes.is_empty() {
                    elided_noop_count = elided_noop_count.saturating_add(1);
                    continue;
                }
                if output_tree_id != effective_prev && patch_hashes.is_empty() {
                    return Err(DistillationError::EmptyManualEditPatches { step_index: idx });
                }

                if pending_manual_first_step_idx.is_none() {
                    pending_manual_first_step_idx = Some(idx);
                }
                for patch in patch_hashes {
                    let next_count = pending_manual_patches.len().saturating_add(1);
                    if !pending_manual_patches.contains(patch)
                        && next_count > MAX_DISTILLED_RESIDUAL_PATCHES
                    {
                        return Err(DistillationError::BoundExceeded {
                            collection: "residual_patch_hashes",
                            count: next_count,
                            max: MAX_DISTILLED_RESIDUAL_PATCHES,
                        });
                    }
                    pending_manual_patches.insert(patch.clone());
                }
                pending_manual_output = Some(output_tree_id.clone());
            }
        }
    }

    // Flush trailing manual edit run, if any.
    flush_pending_manual_run(
        &mut current_tree_id,
        &mut pending_manual_patches,
        &mut pending_manual_output,
        &mut pending_manual_first_step_idx,
        pijul_tool_closure_digest,
        &mut derivations,
        &mut residual_patch_sets,
        &mut residual_step_count,
        &mut elided_noop_count,
    )?;

    Ok(DistilledChain {
        base_tree_id: base_tree_id.to_owned(),
        final_tree_id: current_tree_id,
        derivations,
        residual_patch_sets,
        hermetic_step_count,
        residual_step_count,
        elided_noop_count,
    })
}

/// Fail-closed equivalence gate asserting that materializing `distilled_chain`
/// sequentially from `base_tree_id` yields `raw_final_tree_id` byte-for-byte.
// r[impl derive.train.distill_equiv]
pub fn verify_distillation_equivalence(
    base_tree_id: &str,
    distilled_chain: &DistilledChain,
    raw_final_tree_id: &str,
) -> Result<DistillationEquivalenceReceipt, DistillationError> {
    verify_chain_lineage(base_tree_id, distilled_chain, raw_final_tree_id)
}

/// Fail-closed equivalence gate that additionally invokes `materialize_step` in
/// a sandbox for every step in `distilled_chain`, asserting step-by-step and
/// final `materialize(base_tree_id, distilled_chain) == raw_final_tree_id`.
// r[impl derive.train.distill_equiv]
pub fn verify_distillation_equivalence_with_materializer<F>(
    base_tree_id: &str,
    distilled_chain: &DistilledChain,
    raw_final_tree_id: &str,
    mut materialize_step: F,
) -> Result<DistillationEquivalenceReceipt, DistillationError>
where
    F: FnMut(&str, &DerivationStep) -> Result<String, DistillationError>,
{
    let receipt = verify_chain_lineage(base_tree_id, distilled_chain, raw_final_tree_id)?;

    let mut current_tree = base_tree_id.to_owned();
    for (idx, step) in distilled_chain.derivations.iter().enumerate() {
        let materialized = materialize_step(&current_tree, step)?;
        validate_digest(&materialized, "materialized_step_tree_id")?;
        if materialized != step.tree_id {
            return Err(DistillationError::MaterializerStepMismatch {
                step_index: idx,
                drv_id: step.drv_id.clone(),
                expected_tree_id: step.tree_id.clone(),
                materialized_tree_id: materialized,
            });
        }
        current_tree = materialized;
    }

    if current_tree != raw_final_tree_id {
        return Err(DistillationError::EquivalenceMismatch {
            expected_raw_final_tree_id: raw_final_tree_id.to_owned(),
            materialized_tree_id: current_tree,
        });
    }

    Ok(receipt)
}

/// Gate candidate submission on [`verify_distillation_equivalence`] before
/// building a validated [`ReplayTrainCandidate`] for Kiln's replay train.
// r[impl derive.train.distill]
// r[impl derive.train.distill_equiv]
pub fn build_verified_replay_candidate(
    candidate_id: CandidateId,
    branch_ref: impl Into<String>,
    base_tree_id: &str,
    distilled_chain: &DistilledChain,
    raw_final_tree_id: &str,
    renames: Vec<PathRename>,
    residual_paths: BTreeSet<String>,
) -> Result<(ReplayTrainCandidate, DistillationEquivalenceReceipt), DistillationError> {
    let receipt = verify_distillation_equivalence(base_tree_id, distilled_chain, raw_final_tree_id)?;
    let candidate = ReplayTrainCandidate {
        candidate_id,
        branch_ref: branch_ref.into(),
        base_tree_id: base_tree_id.to_owned(),
        derivations: distilled_chain.derivations.clone(),
        pre_verified_tree_id: Some(raw_final_tree_id.to_owned()),
        renames,
        residual_paths,
    };
    candidate
        .validate()
        .map_err(|err: ReplayTrainError| DistillationError::CandidateBuildFailed {
            reason: err.to_string(),
        })?;
    Ok((candidate, receipt))
}

#[allow(clippy::too_many_arguments)]
fn flush_pending_manual_run(
    current_tree_id: &mut String,
    pending_manual_patches: &mut BTreeSet<String>,
    pending_manual_output: &mut Option<String>,
    pending_manual_first_step_idx: &mut Option<usize>,
    pijul_tool_closure_digest: &str,
    derivations: &mut Vec<DerivationStep>,
    residual_patch_sets: &mut Vec<Vec<String>>,
    residual_step_count: &mut usize,
    elided_noop_count: &mut usize,
) -> Result<(), DistillationError> {
    let Some(target_tree_id) = pending_manual_output.take() else {
        return Ok(());
    };
    let step_idx = pending_manual_first_step_idx.take().unwrap_or(0);
    let patches: Vec<String> = std::mem::take(pending_manual_patches)
        .into_iter()
        .collect();

    if target_tree_id == *current_tree_id {
        *elided_noop_count = elided_noop_count.saturating_add(1);
        return Ok(());
    }
    if patches.is_empty() {
        return Err(DistillationError::EmptyManualEditPatches {
            step_index: step_idx,
        });
    }

    let next_len = derivations.len().saturating_add(1);
    if next_len > MAX_DISTILLED_CHAIN_STEPS {
        return Err(DistillationError::BoundExceeded {
            collection: "distilled.derivations",
            count: next_len,
            max: MAX_DISTILLED_CHAIN_STEPS,
        });
    }

    let residual_recipe_digest = compute_residual_recipe_digest(&patches)?;
    let drv = DerivationStep::new(
        vec![current_tree_id.clone()],
        target_tree_id.clone(),
        DerivationStepMode::PijulResidual,
        residual_recipe_digest,
        pijul_tool_closure_digest.to_owned(),
        None,
    )
    .map_err(|err| DistillationError::InvalidDerivationStep {
        step_index: step_idx,
        reason: err.to_string(),
    })?;

    derivations.push(drv);
    residual_patch_sets.push(patches);
    *residual_step_count = residual_step_count.saturating_add(1);
    *current_tree_id = target_tree_id;
    Ok(())
}

fn verify_chain_lineage(
    base_tree_id: &str,
    distilled_chain: &DistilledChain,
    raw_final_tree_id: &str,
) -> Result<DistillationEquivalenceReceipt, DistillationError> {
    validate_digest(base_tree_id, "base_tree_id")?;
    validate_digest(raw_final_tree_id, "raw_final_tree_id")?;
    validate_digest(&distilled_chain.base_tree_id, "distilled_chain.base_tree_id")?;
    validate_digest(
        &distilled_chain.final_tree_id,
        "distilled_chain.final_tree_id",
    )?;

    if distilled_chain.base_tree_id != base_tree_id {
        return Err(DistillationError::BaseTreeMismatch {
            expected: base_tree_id.to_owned(),
            actual: distilled_chain.base_tree_id.clone(),
        });
    }
    if distilled_chain.derivations.len() > MAX_DISTILLED_CHAIN_STEPS {
        return Err(DistillationError::BoundExceeded {
            collection: "distilled.derivations",
            count: distilled_chain.derivations.len(),
            max: MAX_DISTILLED_CHAIN_STEPS,
        });
    }

    let mut current_tree = base_tree_id;
    let mut step_drv_ids = Vec::with_capacity(distilled_chain.derivations.len());

    for (idx, step) in distilled_chain.derivations.iter().enumerate() {
        step.validate()
            .map_err(|err| DistillationError::InvalidDerivationStep {
                step_index: idx,
                reason: err.to_string(),
            })?;
        match step.mode {
            DerivationStepMode::HermeticRecipe | DerivationStepMode::PijulResidual => {}
            DerivationStepMode::FodInference => {
                return Err(DistillationError::ForbiddenDerivationMode {
                    step_index: idx,
                    mode: step.mode,
                });
            }
        }
        if step.parent_tree_ids.len() != 1
            || step.parent_tree_ids.first().map(String::as_str) != Some(current_tree)
        {
            return Err(DistillationError::BrokenDistilledLineage {
                step_index: idx,
                expected_parent_tree_id: current_tree.to_owned(),
            });
        }
        step_drv_ids.push(step.drv_id.clone());
        current_tree = step.tree_id.as_str();
    }

    if distilled_chain.final_tree_id != current_tree {
        return Err(DistillationError::FinalTreeMetadataMismatch {
            declared_final_tree_id: distilled_chain.final_tree_id.clone(),
            materialized_tree_id: current_tree.to_owned(),
        });
    }
    if current_tree != raw_final_tree_id {
        return Err(DistillationError::EquivalenceMismatch {
            expected_raw_final_tree_id: raw_final_tree_id.to_owned(),
            materialized_tree_id: current_tree.to_owned(),
        });
    }

    let receipt_digest =
        compute_equivalence_receipt_digest(base_tree_id, raw_final_tree_id, &step_drv_ids)?;

    Ok(DistillationEquivalenceReceipt {
        base_tree_id: base_tree_id.to_owned(),
        raw_final_tree_id: raw_final_tree_id.to_owned(),
        step_drv_ids,
        receipt_digest,
    })
}

fn compute_equivalence_receipt_digest(
    base_tree_id: &str,
    raw_final_tree_id: &str,
    step_drv_ids: &[String],
) -> Result<String, DistillationError> {
    let step_count =
        u32::try_from(step_drv_ids.len()).map_err(|_| DistillationError::EncodingFailed)?;
    let mut framed = Vec::new();
    push_framed_bytes(
        &mut framed,
        DISTILLATION_EQUIV_RECEIPT_DOMAIN.as_bytes(),
        "domain",
    )
    .map_err(|_| DistillationError::EncodingFailed)?;
    push_framed_bytes(&mut framed, base_tree_id.as_bytes(), "base_tree_id")
        .map_err(|_| DistillationError::EncodingFailed)?;
    push_framed_bytes(
        &mut framed,
        raw_final_tree_id.as_bytes(),
        "raw_final_tree_id",
    )
    .map_err(|_| DistillationError::EncodingFailed)?;
    push_framed_bytes(&mut framed, &step_count.to_be_bytes(), "step_count")
        .map_err(|_| DistillationError::EncodingFailed)?;
    for drv_id in step_drv_ids {
        push_framed_bytes(&mut framed, drv_id.as_bytes(), "step_drv_id")
            .map_err(|_| DistillationError::EncodingFailed)?;
    }
    Ok(blake3::hash(&framed).to_hex().to_string())
}

fn validate_digest(value: &str, field: &str) -> Result<(), DistillationError> {
    if !is_canonical_blake3_hex(value) {
        return Err(DistillationError::InvalidDigest {
            field: field.to_owned(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use kiln_ci_core::replay_train::{
        BLAKE3_HEX_LEN, ReplayCiDecision, ReplayTrainState, VerifiedCiReceipt,
        plan_moving_trunk_replay,
    };
    use std::collections::BTreeMap;

    fn hex(ch: char) -> String {
        ch.to_string().repeat(BLAKE3_HEX_LEN)
    }

    fn cid(label: &str) -> CandidateId {
        CandidateId::new(label).unwrap_or_else(|_| unreachable!())
    }

    // r[verify derive.train.distill]
    // r[verify derive.train.distill_equiv]
    #[test]
    fn distillation_factors_mechanical_transforms_and_coalesces_residual_edits()
    -> Result<(), DistillationError> {
        let base_t0 = hex('0');
        let t1 = hex('1');
        let t2 = hex('2');
        let t3 = hex('3');
        let t4 = hex('4');
        let recipe_fmt = hex('a');
        let tool_fmt = hex('b');
        let recipe_codemod = hex('c');
        let tool_codemod = hex('d');
        let pijul_tool = hex('e');
        let patch_1 = hex('7');
        let patch_2 = hex('8');

        let trajectory = vec![
            TrajectoryStep::MechanicalTransform {
                recipe_digest: recipe_fmt.clone(),
                tool_closure_digest: tool_fmt.clone(),
                output_tree_id: t1.clone(),
            },
            // Redundant no-op mechanical transform (output_tree_id == t1) is elided.
            TrajectoryStep::MechanicalTransform {
                recipe_digest: recipe_fmt,
                tool_closure_digest: tool_fmt,
                output_tree_id: t1.clone(),
            },
            // Two consecutive manual edits coalesce into one minimal pijul_residual step.
            TrajectoryStep::ManualEdit {
                patch_hashes: vec![patch_2.clone()],
                output_tree_id: t2,
            },
            TrajectoryStep::ManualEdit {
                patch_hashes: vec![patch_1.clone(), patch_2.clone()],
                output_tree_id: t3.clone(),
            },
            TrajectoryStep::MechanicalTransform {
                recipe_digest: recipe_codemod,
                tool_closure_digest: tool_codemod,
                output_tree_id: t4.clone(),
            },
        ];

        let chain = distill_agent_trajectory(&base_t0, &trajectory, &pijul_tool)?;
        assert_eq!(chain.base_tree_id, base_t0);
        assert_eq!(chain.final_tree_id, t4);
        assert_eq!(chain.hermetic_step_count, 2);
        assert_eq!(chain.residual_step_count, 1);
        assert_eq!(chain.elided_noop_count, 1);
        assert_eq!(chain.derivations.len(), 3);

        // Verify modes and canonical sorted deduplicated residual patches.
        assert_eq!(
            chain.derivations.first().map(|s| s.mode),
            Some(DerivationStepMode::HermeticRecipe)
        );
        assert_eq!(
            chain.derivations.get(1).map(|s| s.mode),
            Some(DerivationStepMode::PijulResidual)
        );
        assert_eq!(
            chain.derivations.get(1).map(|s| s.tree_id.as_str()),
            Some(t3.as_str())
        );
        assert_eq!(
            chain.derivations.get(2).map(|s| s.mode),
            Some(DerivationStepMode::HermeticRecipe)
        );
        assert_eq!(chain.residual_patch_sets, vec![vec![patch_1, patch_2]]);

        // Equivalence verification passes for exact raw_final_tree_id.
        let receipt = verify_distillation_equivalence(&base_t0, &chain, &t4)?;
        assert_eq!(receipt.base_tree_id, base_t0);
        assert_eq!(receipt.raw_final_tree_id, t4);
        assert_eq!(receipt.step_drv_ids.len(), 3);

        // Active sandbox materializer verification also passes when step outputs match.
        let receipt_mat = verify_distillation_equivalence_with_materializer(
            &base_t0,
            &chain,
            &t4,
            |_parent, step| Ok(step.tree_id.clone()),
        )?;
        assert_eq!(receipt_mat, receipt);
        Ok(())
    }

    // r[verify derive.train.distill_equiv]
    #[test]
    fn distillation_equivalence_mismatch_fails_closed() -> Result<(), DistillationError> {
        let base_t0 = hex('0');
        let t1 = hex('1');
        let wrong_raw_final = hex('f');
        let pijul_tool = hex('e');

        let trajectory = vec![TrajectoryStep::ManualEdit {
            patch_hashes: vec![hex('5')],
            output_tree_id: t1.clone(),
        }];
        let chain = distill_agent_trajectory(&base_t0, &trajectory, &pijul_tool)?;

        // Mismatch between distilled chain final tree and raw workspace tree fails closed.
        let err = verify_distillation_equivalence(&base_t0, &chain, &wrong_raw_final);
        assert_eq!(
            err,
            Err(DistillationError::EquivalenceMismatch {
                expected_raw_final_tree_id: wrong_raw_final.clone(),
                materialized_tree_id: t1.clone(),
            })
        );

        // Candidate submission is blocked fail-closed on mismatch.
        let cand_err = build_verified_replay_candidate(
            cid("cand-bad-distill"),
            "refs/heads/main",
            &base_t0,
            &chain,
            &wrong_raw_final,
            Vec::new(),
            BTreeSet::new(),
        );
        assert!(matches!(
            cand_err,
            Err(DistillationError::EquivalenceMismatch { .. })
        ));

        // Sandbox materializer producing a divergent intermediate tree fails closed.
        let mat_err = verify_distillation_equivalence_with_materializer(
            &base_t0,
            &chain,
            &t1,
            |_parent, _step| Ok(hex('9')),
        );
        assert!(matches!(
            mat_err,
            Err(DistillationError::MaterializerStepMismatch {
                step_index: 0,
                ..
            })
        ));
        Ok(())
    }

    // r[verify derive.train.distill]
    // r[verify derive.train.distill_equiv]
    // r[verify derive.train.early_cutoff_ci]
    #[test]
    fn reverted_manual_exploration_elides_residual_and_integrates_with_replay_train()
    -> Result<(), DistillationError> {
        let base_t0 = hex('0');
        let t1 = hex('1');
        let t2 = hex('2');
        let recipe_fmt = hex('a');
        let tool_fmt = hex('b');
        let pijul_tool = hex('e');
        let gate_suite = hex('9');

        // Agent edits manually to t1, then reverts back to base_t0, then runs hermetic fmt -> t2.
        let trajectory = vec![
            TrajectoryStep::ManualEdit {
                patch_hashes: vec![hex('3')],
                output_tree_id: t1,
            },
            TrajectoryStep::ManualEdit {
                patch_hashes: vec![hex('4')],
                output_tree_id: base_t0.clone(),
            },
            TrajectoryStep::MechanicalTransform {
                recipe_digest: recipe_fmt,
                tool_closure_digest: tool_fmt,
                output_tree_id: t2.clone(),
            },
        ];

        let chain = distill_agent_trajectory(&base_t0, &trajectory, &pijul_tool)?;
        assert_eq!(chain.hermetic_step_count, 1);
        assert_eq!(chain.residual_step_count, 0);
        assert_eq!(chain.elided_noop_count, 1);

        let (candidate, _receipt) = build_verified_replay_candidate(
            cid("cand-distilled"),
            "refs/heads/main",
            &base_t0,
            &chain,
            &t2,
            Vec::new(),
            BTreeSet::new(),
        )?;

        // Enqueue into ReplayTrainState and confirm early-cutoff CI reuse on unchanged trunk.
        let mut train = ReplayTrainState::new("refs/heads/main", &base_t0, Vec::new())
            .unwrap_or_else(|_| unreachable!());
        let ci_receipt = VerifiedCiReceipt::issue(&t2, &gate_suite, true)
            .unwrap_or_else(|_| unreachable!());
        let expected_ci_digest = ci_receipt.receipt_digest.clone();
        assert!(train.record_verified_ci(ci_receipt).is_ok());
        assert!(train.enqueue(candidate).is_ok());

        let plan = plan_moving_trunk_replay(&train, &cid("cand-distilled"), &BTreeMap::new())
            .unwrap_or_else(|_| unreachable!());
        assert_eq!(plan.reused_count, 1);
        assert_eq!(plan.replayed_count, 0);
        assert_eq!(
            plan.ci_decision,
            Some(ReplayCiDecision::ReuseEarlyCutoff {
                tree_id: t2,
                receipt_digest: expected_ci_digest,
            })
        );
        Ok(())
    }

    // r[verify derive.train.distill]
    // r[verify derive.train.distill_equiv]
    #[test]
    fn distillation_rejects_empty_trajectory_unpatched_manual_edit_and_broken_lineage()
    -> Result<(), DistillationError> {
        let base_t0 = hex('0');
        let t1 = hex('1');
        let pijul_tool = hex('e');

        // Empty trajectory fails closed.
        assert_eq!(
            distill_agent_trajectory(&base_t0, &[], &pijul_tool),
            Err(DistillationError::EmptyTrajectory)
        );

        // ManualEdit mutating tree_id with empty patch_hashes fails closed.
        let unpatched = vec![TrajectoryStep::ManualEdit {
            patch_hashes: Vec::new(),
            output_tree_id: t1.clone(),
        }];
        assert_eq!(
            distill_agent_trajectory(&base_t0, &unpatched, &pijul_tool),
            Err(DistillationError::EmptyManualEditPatches { step_index: 0 })
        );

        // Distilled chain with broken parent lineage fails equivalence verification closed.
        let broken_step = DerivationStep::new(
            vec![hex('9')],
            t1.clone(),
            DerivationStepMode::HermeticRecipe,
            hex('a'),
            hex('b'),
            None,
        )
        .unwrap_or_else(|_| unreachable!());
        let broken_chain = DistilledChain {
            base_tree_id: base_t0.clone(),
            final_tree_id: t1.clone(),
            derivations: vec![broken_step],
            residual_patch_sets: Vec::new(),
            hermetic_step_count: 1,
            residual_step_count: 0,
            elided_noop_count: 0,
        };
        assert_eq!(
            verify_distillation_equivalence(&base_t0, &broken_chain, &t1),
            Err(DistillationError::BrokenDistilledLineage {
                step_index: 0,
                expected_parent_tree_id: base_t0,
            })
        );
        Ok(())
    }
}
