//! Wave 6 Vein `--parameterize` anti-unification distillation pass wired into
//! Kiln's Recipe Distiller BEFORE `pijul_residual` emission.
//!
//! Compresses repetitive multi-file manual agent edits into deterministic,
//! Lean-certified `HermeticRecipe` derivations (`--parameterize` /
//! `--parameterize-closures`) and enforces fail-closed exact byte and
//! `materialize(base_tree_id, distilled_chain) == raw_final_tree_id`
//! equivalence before candidate admission to Kiln's Derivation Replay Train.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use kiln_ci_core::replay_train::{
    DerivationStep, PathRename, ReplayTrainCandidate, is_canonical_blake3_hex,
};
use kiln_types::{CandidateId, push_framed_bytes};
use serde::{Deserialize, Serialize};

use crate::recipe_distiller::{
    DistillationEquivalenceReceipt, DistillationError, DistilledChain, TrajectoryStep,
    build_verified_replay_candidate, distill_agent_trajectory,
    verify_distillation_equivalence_with_materializer,
};

/// Domain separation tag for Vein `--parameterize` anti-unification recipe digests.
pub const VEIN_PARAMETERIZE_RECIPE_DOMAIN: &str = "kiln.distiller.vein-parameterize.v1";
/// Domain separation tag for Vein distillation attestation receipts.
pub const VEIN_DISTILL_ATTESTATION_DOMAIN: &str = "kiln.distiller.vein-attestation.v1";

/// Maximum number of repetitive multi-file edits accepted in one distillation pass.
pub const MAX_VEIN_PARAMETERIZE_EDITS: usize = 512;
/// Maximum number of holes allowed in a single anti-unified template.
pub const MAX_VEIN_PARAMETERIZE_HOLES: usize = 16;

/// Vein anti-unification mode invoked before `pijul_residual` emission.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum VeinParameterizeMode {
    /// `vein --parameterize` (literal anti-unification into typed parameters).
    Parameterize,
    /// `vein --parameterize-closures` (literal + operator/predicate closure lifting).
    ParameterizeClosures,
}

impl VeinParameterizeMode {
    /// Canonical CLI flag hashed into `recipe_digest`.
    #[must_use]
    pub const fn as_flag(self) -> &'static str {
        match self {
            Self::Parameterize => "--parameterize",
            Self::ParameterizeClosures => "--parameterize-closures",
        }
    }
}

/// One repetitive manual file edit candidate eligible for Vein `--parameterize`
/// anti-unification before `pijul_residual` emission.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepetitiveFileEdit {
    /// Repository-relative file path modified by this edit.
    pub path: String,
    /// Pijul patch hash corresponding to this manual edit in the raw trajectory.
    pub patch_hash: String,
    /// Stable template family identifier emitted by Vein anti-unification.
    pub template_id: String,
    /// Parameterized template body containing `{{0}}`, `{{1}}`, ... hole markers.
    pub template_body: String,
    /// Concrete per-file hole arguments instantiating `template_body`.
    pub hole_values: Vec<String>,
    /// Expected post-edit file bytes from the raw agent workspace (for exact byte equivalence).
    pub expected_after_bytes: Vec<u8>,
}

/// Input to [`distill_with_vein_parameterize`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VeinParameterizeInput {
    pub base_tree_id: String,
    pub raw_final_tree_id: String,
    /// Raw agent trajectory steps (`MechanicalTransform` and `ManualEdit`).
    pub steps: Vec<TrajectoryStep>,
    /// Multi-file repetitive edit descriptors discovered by Vein `--parameterize`.
    pub repetitive_edits: Vec<RepetitiveFileEdit>,
    /// Output `tree_id` materialized immediately after applying the Vein `--parameterize`
    /// `HermeticRecipe` pass (before any remaining `pijul_residual` step).
    pub parameterized_output_tree_id: String,
    pub mode: VeinParameterizeMode,
    /// Pinned Nix/Mantle tool closure digest for `vein`.
    pub vein_tool_closure_digest: String,
    /// Pinned Nix/Mantle tool closure digest for `pijul`.
    pub pijul_tool_closure_digest: String,
    /// Optional Lean 4 `VeinAntiUnifySound.lean` / `EquivCerts.lean` digest certifying
    /// this anti-unification pass.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lean_cert_digest: Option<String>,
    /// Fail closed when `true` and `lean_cert_digest` is absent.
    pub require_lean_cert: bool,
}

/// One collapsed multi-file parameterized recipe emitted BEFORE `pijul_residual`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParameterizedRecipeGroup {
    pub template_id: String,
    pub mode: VeinParameterizeMode,
    pub collapsed_paths: Vec<String>,
    pub collapsed_patch_hashes: Vec<String>,
    pub hole_arity: usize,
    pub recipe_digest: String,
}

/// Complete verified result of running Vein's `--parameterize` pass before
/// Kiln's `pijul_residual` emission.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VeinDistillationReport {
    pub distilled_chain: DistilledChain,
    pub equivalence_receipt: DistillationEquivalenceReceipt,
    pub parameterized_groups: Vec<ParameterizedRecipeGroup>,
    pub collapsed_patch_count: usize,
    pub remaining_residual_patch_count: usize,
    pub attestation_digest: String,
}

/// Typed fail-closed error for Vein anti-unification distillation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VeinDistillError {
    InvalidDigest {
        field: String,
    },
    BoundExceeded {
        collection: &'static str,
        count: usize,
        max: usize,
    },
    InvalidField {
        field: &'static str,
        reason: &'static str,
    },
    MissingLeanCert,
    TemplateBodyMismatch {
        template_id: String,
        path: String,
    },
    TemplateArityMismatch {
        template_id: String,
        expected_arity: usize,
        actual_arity: usize,
    },
    TemplateByteMismatch {
        template_id: String,
        path: String,
        expected_blake3: String,
        rendered_blake3: String,
    },
    DuplicateEditPath {
        path: String,
    },
    Distillation(DistillationError),
    EncodingFailed,
}

impl From<DistillationError> for VeinDistillError {
    fn from(err: DistillationError) -> Self {
        Self::Distillation(err)
    }
}

impl fmt::Display for VeinDistillError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidDigest { field } => write!(
                f,
                "field '{field}' must be a canonical lowercase 64-hex BLAKE3 digest"
            ),
            Self::BoundExceeded {
                collection,
                count,
                max,
            } => write!(f, "{collection} length {count} exceeds bound {max}"),
            Self::InvalidField { field, reason } => write!(f, "invalid field '{field}': {reason}"),
            Self::MissingLeanCert => write!(
                f,
                "Vein --parameterize distillation requires a canonical Lean soundness cert digest"
            ),
            Self::TemplateBodyMismatch { template_id, path } => write!(
                f,
                "repetitive edit at '{path}' has a conflicting template_body for template_id '{template_id}'"
            ),
            Self::TemplateArityMismatch {
                template_id,
                expected_arity,
                actual_arity,
            } => write!(
                f,
                "template_id '{template_id}' hole arity mismatch: expected {expected_arity}, got {actual_arity}"
            ),
            Self::TemplateByteMismatch {
                template_id,
                path,
                expected_blake3,
                rendered_blake3,
            } => write!(
                f,
                "Vein --parameterize byte equivalence failed for template '{template_id}' at '{path}': rendered '{rendered_blake3}' != expected '{expected_blake3}'"
            ),
            Self::DuplicateEditPath { path } => {
                write!(f, "duplicate repetitive edit path '{path}'")
            }
            Self::Distillation(err) => write!(f, "{err}"),
            Self::EncodingFailed => write!(f, "failed to encode Vein distillation framing"),
        }
    }
}

impl std::error::Error for VeinDistillError {}

/// Render a parameterized template body by substituting `{{0}}`, `{{1}}`, ... with
/// `hole_values` in deterministic index order.
#[must_use]
pub fn render_parameterized_template(template_body: &str, hole_values: &[String]) -> String {
    let mut rendered = template_body.to_owned();
    for (idx, val) in hole_values.iter().enumerate() {
        let placeholder = format!("{{{{{idx}}}}}");
        rendered = rendered.replace(&placeholder, val);
    }
    rendered
}

/// Wire Vein's `--parameterize` / `--parameterize-closures` anti-unification distillation
/// pass into Kiln's Recipe Distiller BEFORE `pijul_residual` emission.
///
/// 1. Validates all digests, bounds, and optional Lean soundness cert requirement.
/// 2. Verifies exact byte-for-byte template instantiation for every repetitive multi-file
///    edit (`render_parameterized_template(template_body, hole_values) == expected_after_bytes`),
///    failing closed on any byte divergence.
/// 3. Collapses groups of `>= 2` files sharing a `template_id` into deterministic
///    `HermeticRecipe` derivations emitted BEFORE any remaining `pijul_residual` step.
/// 4. Runs [`distill_agent_trajectory`] and [`verify_distillation_equivalence_with_materializer`],
///    failing closed if `materialize(base_tree_id, distilled_chain) != raw_final_tree_id`.
// r[impl derive.w6.floating_vein_distill]
pub fn distill_with_vein_parameterize<F>(
    input: &VeinParameterizeInput,
    materialize_step: F,
) -> Result<VeinDistillationReport, VeinDistillError>
where
    F: FnMut(&str, &DerivationStep) -> Result<String, DistillationError>,
{
    validate_digest(&input.base_tree_id, "base_tree_id")?;
    validate_digest(&input.raw_final_tree_id, "raw_final_tree_id")?;
    validate_digest(
        &input.parameterized_output_tree_id,
        "parameterized_output_tree_id",
    )?;
    validate_digest(&input.vein_tool_closure_digest, "vein_tool_closure_digest")?;
    validate_digest(
        &input.pijul_tool_closure_digest,
        "pijul_tool_closure_digest",
    )?;

    if let Some(cert) = input.lean_cert_digest.as_deref() {
        validate_digest(cert, "lean_cert_digest")?;
    } else if input.require_lean_cert {
        return Err(VeinDistillError::MissingLeanCert);
    }

    if input.repetitive_edits.len() > MAX_VEIN_PARAMETERIZE_EDITS {
        return Err(VeinDistillError::BoundExceeded {
            collection: "repetitive_edits",
            count: input.repetitive_edits.len(),
            max: MAX_VEIN_PARAMETERIZE_EDITS,
        });
    }

    // Group repetitive edits by `template_id` and prove exact byte equivalence per file.
    let mut seen_paths: BTreeSet<&str> = BTreeSet::new();
    let mut grouped: BTreeMap<&str, Vec<&RepetitiveFileEdit>> = BTreeMap::new();
    for edit in &input.repetitive_edits {
        if edit.path.is_empty() || edit.path.starts_with('/') || edit.path.contains("..") {
            return Err(VeinDistillError::InvalidField {
                field: "repetitive_edit.path",
                reason: "must be a clean repo-relative path",
            });
        }
        if edit.template_id.is_empty() {
            return Err(VeinDistillError::InvalidField {
                field: "repetitive_edit.template_id",
                reason: "must not be empty",
            });
        }
        if edit.hole_values.len() > MAX_VEIN_PARAMETERIZE_HOLES {
            return Err(VeinDistillError::BoundExceeded {
                collection: "repetitive_edit.hole_values",
                count: edit.hole_values.len(),
                max: MAX_VEIN_PARAMETERIZE_HOLES,
            });
        }
        validate_digest(&edit.patch_hash, "repetitive_edit.patch_hash")?;
        if !seen_paths.insert(edit.path.as_str()) {
            return Err(VeinDistillError::DuplicateEditPath {
                path: edit.path.clone(),
            });
        }
        grouped.entry(edit.template_id.as_str()).or_default().push(edit);
    }

    let mut parameterized_groups = Vec::new();
    let mut collapsed_patch_hashes: BTreeSet<String> = BTreeSet::new();

    for (template_id, mut edits) in grouped {
        if edits.len() < 2 {
            // Single-file edits stay in `pijul_residual`; anti-unification only lifts >=2 sites.
            continue;
        }
        edits.sort_by(|a, b| a.path.cmp(&b.path));
        let Some(first_edit) = edits.first() else {
            continue;
        };
        let canonical_body = first_edit.template_body.as_str();
        let expected_arity = first_edit.hole_values.len();

        for edit in &edits {
            if edit.template_body != canonical_body {
                return Err(VeinDistillError::TemplateBodyMismatch {
                    template_id: template_id.to_owned(),
                    path: edit.path.clone(),
                });
            }
            if edit.hole_values.len() != expected_arity {
                return Err(VeinDistillError::TemplateArityMismatch {
                    template_id: template_id.to_owned(),
                    expected_arity,
                    actual_arity: edit.hole_values.len(),
                });
            }
            let rendered = render_parameterized_template(&edit.template_body, &edit.hole_values);
            if rendered.as_bytes() != edit.expected_after_bytes.as_slice() {
                return Err(VeinDistillError::TemplateByteMismatch {
                    template_id: template_id.to_owned(),
                    path: edit.path.clone(),
                    expected_blake3: blake3::hash(&edit.expected_after_bytes)
                        .to_hex()
                        .to_string(),
                    rendered_blake3: blake3::hash(rendered.as_bytes()).to_hex().to_string(),
                });
            }
        }

        let recipe_digest = compute_parameterized_group_digest(
            input.mode,
            template_id,
            canonical_body,
            &edits,
            input.lean_cert_digest.as_deref(),
        )?;

        let mut group_paths = Vec::with_capacity(edits.len());
        let mut group_patches = BTreeSet::new();
        for edit in &edits {
            group_paths.push(edit.path.clone());
            group_patches.insert(edit.patch_hash.clone());
            collapsed_patch_hashes.insert(edit.patch_hash.clone());
        }
        parameterized_groups.push(ParameterizedRecipeGroup {
            template_id: template_id.to_owned(),
            mode: input.mode,
            collapsed_paths: group_paths,
            collapsed_patch_hashes: group_patches.into_iter().collect(),
            hole_arity: expected_arity,
            recipe_digest,
        });
    }

    // Rewrite raw trajectory: emit Vein `--parameterize` HermeticRecipe BEFORE any
    // remaining un-collapsed `ManualEdit` (pijul_residual) steps.
    let rewritten_steps = rewrite_trajectory_with_parameterized_groups(
        &input.steps,
        &parameterized_groups,
        &collapsed_patch_hashes,
        &input.parameterized_output_tree_id,
        &input.vein_tool_closure_digest,
        input.mode,
        input.lean_cert_digest.as_deref(),
    )?;

    let distilled_chain = distill_agent_trajectory(
        &input.base_tree_id,
        &rewritten_steps,
        &input.pijul_tool_closure_digest,
    )?;

    // Fail-closed verification: materialize(base_tree_id, distilled_chain) == raw_final_tree_id.
    let equivalence_receipt = verify_distillation_equivalence_with_materializer(
        &input.base_tree_id,
        &distilled_chain,
        &input.raw_final_tree_id,
        materialize_step,
    )?;

    let remaining_residual_patch_count: usize = distilled_chain
        .residual_patch_sets
        .iter()
        .map(Vec::len)
        .sum();
    let collapsed_patch_count = collapsed_patch_hashes.len();
    let attestation_digest = compute_vein_distill_attestation(
        &equivalence_receipt.receipt_digest,
        &parameterized_groups,
        collapsed_patch_count,
        remaining_residual_patch_count,
    )?;

    Ok(VeinDistillationReport {
        distilled_chain,
        equivalence_receipt,
        parameterized_groups,
        collapsed_patch_count,
        remaining_residual_patch_count,
        attestation_digest,
    })
}

/// Convenience bridge wiring [`VeinDistillationReport`] directly into a validated
/// [`ReplayTrainCandidate`] via [`build_verified_replay_candidate`].
// r[impl derive.w6.floating_vein_distill]
pub fn build_vein_distilled_replay_candidate(
    candidate_id: CandidateId,
    branch_ref: impl Into<String>,
    report: &VeinDistillationReport,
    raw_final_tree_id: &str,
    renames: Vec<PathRename>,
    residual_paths: BTreeSet<String>,
) -> Result<(ReplayTrainCandidate, DistillationEquivalenceReceipt), VeinDistillError> {
    let built = build_verified_replay_candidate(
        candidate_id,
        branch_ref,
        &report.distilled_chain.base_tree_id,
        &report.distilled_chain,
        raw_final_tree_id,
        renames,
        residual_paths,
    )?;
    Ok(built)
}

fn rewrite_trajectory_with_parameterized_groups(
    steps: &[TrajectoryStep],
    groups: &[ParameterizedRecipeGroup],
    collapsed_patches: &BTreeSet<String>,
    parameterized_output_tree_id: &str,
    vein_tool_closure_digest: &str,
    mode: VeinParameterizeMode,
    lean_cert_digest: Option<&str>,
) -> Result<Vec<TrajectoryStep>, VeinDistillError> {
    if groups.is_empty() {
        return Ok(steps.to_vec());
    }

    let combined_recipe_digest = compute_combined_vein_recipe_digest(mode, groups, lean_cert_digest)?;
    let mut rewritten = Vec::with_capacity(steps.len().saturating_add(1));
    let mut vein_step_emitted = false;

    for step in steps {
        match step {
            TrajectoryStep::MechanicalTransform { .. } => {
                rewritten.push(step.clone());
            }
            TrajectoryStep::ManualEdit {
                patch_hashes,
                output_tree_id,
            } => {
                let touches_collapsed = patch_hashes
                    .iter()
                    .any(|p| collapsed_patches.contains(p));
                if touches_collapsed && !vein_step_emitted {
                    rewritten.push(TrajectoryStep::MechanicalTransform {
                        recipe_digest: combined_recipe_digest.clone(),
                        tool_closure_digest: vein_tool_closure_digest.to_owned(),
                        output_tree_id: parameterized_output_tree_id.to_owned(),
                    });
                    vein_step_emitted = true;
                }
                let residual_only: Vec<String> = patch_hashes
                    .iter()
                    .filter(|p| !collapsed_patches.contains(*p))
                    .cloned()
                    .collect();
                if !residual_only.is_empty() {
                    rewritten.push(TrajectoryStep::ManualEdit {
                        patch_hashes: residual_only,
                        output_tree_id: output_tree_id.clone(),
                    });
                }
            }
        }
    }

    Ok(rewritten)
}

fn compute_parameterized_group_digest(
    mode: VeinParameterizeMode,
    template_id: &str,
    template_body: &str,
    edits: &[&RepetitiveFileEdit],
    lean_cert_digest: Option<&str>,
) -> Result<String, VeinDistillError> {
    let mut framed = Vec::new();
    push_framed_bytes(
        &mut framed,
        VEIN_PARAMETERIZE_RECIPE_DOMAIN.as_bytes(),
        "domain",
    )
    .map_err(|_| VeinDistillError::EncodingFailed)?;
    push_framed_bytes(&mut framed, mode.as_flag().as_bytes(), "mode")
        .map_err(|_| VeinDistillError::EncodingFailed)?;
    push_framed_bytes(&mut framed, template_id.as_bytes(), "template_id")
        .map_err(|_| VeinDistillError::EncodingFailed)?;
    push_framed_bytes(&mut framed, template_body.as_bytes(), "template_body")
        .map_err(|_| VeinDistillError::EncodingFailed)?;
    push_framed_bytes(
        &mut framed,
        lean_cert_digest.unwrap_or("").as_bytes(),
        "lean_cert_digest",
    )
    .map_err(|_| VeinDistillError::EncodingFailed)?;
    let edit_count = u32::try_from(edits.len()).map_err(|_| VeinDistillError::EncodingFailed)?;
    push_framed_bytes(&mut framed, &edit_count.to_be_bytes(), "edit_count")
        .map_err(|_| VeinDistillError::EncodingFailed)?;
    for edit in edits {
        push_framed_bytes(&mut framed, edit.path.as_bytes(), "edit.path")
            .map_err(|_| VeinDistillError::EncodingFailed)?;
        let arity =
            u32::try_from(edit.hole_values.len()).map_err(|_| VeinDistillError::EncodingFailed)?;
        push_framed_bytes(&mut framed, &arity.to_be_bytes(), "edit.arity")
            .map_err(|_| VeinDistillError::EncodingFailed)?;
        for val in &edit.hole_values {
            push_framed_bytes(&mut framed, val.as_bytes(), "edit.hole_value")
                .map_err(|_| VeinDistillError::EncodingFailed)?;
        }
    }
    Ok(blake3::hash(&framed).to_hex().to_string())
}

fn compute_combined_vein_recipe_digest(
    mode: VeinParameterizeMode,
    groups: &[ParameterizedRecipeGroup],
    lean_cert_digest: Option<&str>,
) -> Result<String, VeinDistillError> {
    let mut framed = Vec::new();
    push_framed_bytes(
        &mut framed,
        VEIN_PARAMETERIZE_RECIPE_DOMAIN.as_bytes(),
        "domain",
    )
    .map_err(|_| VeinDistillError::EncodingFailed)?;
    push_framed_bytes(&mut framed, mode.as_flag().as_bytes(), "mode")
        .map_err(|_| VeinDistillError::EncodingFailed)?;
    push_framed_bytes(
        &mut framed,
        lean_cert_digest.unwrap_or("").as_bytes(),
        "lean_cert_digest",
    )
    .map_err(|_| VeinDistillError::EncodingFailed)?;
    let count = u32::try_from(groups.len()).map_err(|_| VeinDistillError::EncodingFailed)?;
    push_framed_bytes(&mut framed, &count.to_be_bytes(), "group_count")
        .map_err(|_| VeinDistillError::EncodingFailed)?;
    for g in groups {
        push_framed_bytes(&mut framed, g.recipe_digest.as_bytes(), "group.recipe_digest")
            .map_err(|_| VeinDistillError::EncodingFailed)?;
    }
    Ok(blake3::hash(&framed).to_hex().to_string())
}

fn compute_vein_distill_attestation(
    equiv_receipt_digest: &str,
    groups: &[ParameterizedRecipeGroup],
    collapsed_patch_count: usize,
    remaining_residual_patch_count: usize,
) -> Result<String, VeinDistillError> {
    let mut framed = Vec::new();
    push_framed_bytes(
        &mut framed,
        VEIN_DISTILL_ATTESTATION_DOMAIN.as_bytes(),
        "domain",
    )
    .map_err(|_| VeinDistillError::EncodingFailed)?;
    push_framed_bytes(
        &mut framed,
        equiv_receipt_digest.as_bytes(),
        "equiv_receipt_digest",
    )
    .map_err(|_| VeinDistillError::EncodingFailed)?;
    let c_u64 =
        u64::try_from(collapsed_patch_count).map_err(|_| VeinDistillError::EncodingFailed)?;
    let r_u64 = u64::try_from(remaining_residual_patch_count)
        .map_err(|_| VeinDistillError::EncodingFailed)?;
    push_framed_bytes(&mut framed, &c_u64.to_be_bytes(), "collapsed_patch_count")
        .map_err(|_| VeinDistillError::EncodingFailed)?;
    push_framed_bytes(
        &mut framed,
        &r_u64.to_be_bytes(),
        "remaining_residual_patch_count",
    )
    .map_err(|_| VeinDistillError::EncodingFailed)?;
    for g in groups {
        push_framed_bytes(&mut framed, g.recipe_digest.as_bytes(), "group.recipe_digest")
            .map_err(|_| VeinDistillError::EncodingFailed)?;
    }
    Ok(blake3::hash(&framed).to_hex().to_string())
}

fn validate_digest(value: &str, field: &str) -> Result<(), VeinDistillError> {
    if !is_canonical_blake3_hex(value) {
        return Err(VeinDistillError::InvalidDigest {
            field: field.to_owned(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use kiln_ci_core::replay_train::{BLAKE3_HEX_LEN, DerivationStepMode};

    fn hex(ch: char) -> String {
        ch.to_string().repeat(BLAKE3_HEX_LEN)
    }

    fn cid(label: &str) -> CandidateId {
        CandidateId::new(label).unwrap_or_else(|_| unreachable!())
    }

    // r[verify derive.w6.floating_vein_distill]
    #[test]
    fn vein_parameterize_collapses_repetitive_multi_file_edits_before_pijul_residual()
    -> Result<(), VeinDistillError> {
        let base_t0 = hex('0');
        let t_param = hex('1');
        let t_final = hex('2');
        let vein_tool = hex('a');
        let pijul_tool = hex('b');
        let lean_cert = hex('c');
        let p_rep_1 = hex('3');
        let p_rep_2 = hex('4');
        let p_rep_3 = hex('5');
        let p_unique = hex('6');

        let template = "pub fn validate_{{0}}(x: &[u8]) -> bool { x.len() == {{1}} }\n";
        let make_edit = |path: &str, patch: &str, name: &str, len: &str| RepetitiveFileEdit {
            path: path.to_owned(),
            patch_hash: patch.to_owned(),
            template_id: "validator-len-check".to_owned(),
            template_body: template.to_owned(),
            hole_values: vec![name.to_owned(), len.to_owned()],
            expected_after_bytes: format!(
                "pub fn validate_{name}(x: &[u8]) -> bool {{ x.len() == {len} }}\n"
            )
            .into_bytes(),
        };

        let input = VeinParameterizeInput {
            base_tree_id: base_t0.clone(),
            raw_final_tree_id: t_final.clone(),
            steps: vec![
                TrajectoryStep::ManualEdit {
                    patch_hashes: vec![p_rep_1.clone(), p_rep_2.clone()],
                    output_tree_id: t_param.clone(),
                },
                TrajectoryStep::ManualEdit {
                    patch_hashes: vec![p_rep_3.clone(), p_unique.clone()],
                    output_tree_id: t_final.clone(),
                },
            ],
            repetitive_edits: vec![
                make_edit("crates/a/src/lib.rs", &p_rep_1, "alpha", "64"),
                make_edit("crates/b/src/lib.rs", &p_rep_2, "beta", "32"),
                make_edit("crates/c/src/lib.rs", &p_rep_3, "gamma", "16"),
            ],
            parameterized_output_tree_id: t_param.clone(),
            mode: VeinParameterizeMode::Parameterize,
            vein_tool_closure_digest: vein_tool,
            pijul_tool_closure_digest: pijul_tool,
            lean_cert_digest: Some(lean_cert),
            require_lean_cert: true,
        };

        let report = distill_with_vein_parameterize(&input, |_parent, step| {
            Ok(step.tree_id.clone())
        })?;
        assert_eq!(report.parameterized_groups.len(), 1);
        assert_eq!(report.collapsed_patch_count, 3);
        assert_eq!(report.remaining_residual_patch_count, 1);

        // Step 0 is the Vein `--parameterize` HermeticRecipe BEFORE Step 1 PijulResidual!
        assert_eq!(report.distilled_chain.derivations.len(), 2);
        assert_eq!(
            report.distilled_chain.derivations.first().map(|s| s.mode),
            Some(DerivationStepMode::HermeticRecipe)
        );
        assert_eq!(
            report
                .distilled_chain
                .derivations
                .first()
                .map(|s| s.tree_id.as_str()),
            Some(t_param.as_str())
        );
        assert_eq!(
            report.distilled_chain.derivations.get(1).map(|s| s.mode),
            Some(DerivationStepMode::PijulResidual)
        );
        assert_eq!(
            report
                .distilled_chain
                .derivations
                .get(1)
                .map(|s| s.tree_id.as_str()),
            Some(t_final.as_str())
        );
        assert_eq!(
            report.distilled_chain.residual_patch_sets,
            vec![vec![p_unique]]
        );

        let (candidate, receipt) = build_vein_distilled_replay_candidate(
            cid("cand-vein-distill"),
            "refs/heads/main",
            &report,
            &t_final,
            Vec::new(),
            BTreeSet::from(["crates/c/src/unique.rs".to_owned()]),
        )?;
        assert_eq!(candidate.derivations.len(), 2);
        assert_eq!(receipt.raw_final_tree_id, t_final);
        Ok(())
    }

    // r[verify derive.w6.floating_vein_distill]
    #[test]
    fn vein_parameterize_fails_closed_on_byte_or_equivalence_mismatch() {
        let base_t0 = hex('0');
        let t_param = hex('1');
        let vein_tool = hex('a');
        let pijul_tool = hex('b');
        let p1 = hex('3');
        let p2 = hex('4');

        // 1. Byte mismatch between rendered template and expected_after_bytes fails closed.
        let bad_bytes_input = VeinParameterizeInput {
            base_tree_id: base_t0.clone(),
            raw_final_tree_id: t_param.clone(),
            steps: vec![TrajectoryStep::ManualEdit {
                patch_hashes: vec![p1.clone(), p2.clone()],
                output_tree_id: t_param.clone(),
            }],
            repetitive_edits: vec![
                RepetitiveFileEdit {
                    path: "crates/a/src/lib.rs".to_owned(),
                    patch_hash: p1.clone(),
                    template_id: "t1".to_owned(),
                    template_body: "const X: u8 = {{0}};\n".to_owned(),
                    hole_values: vec!["1".to_owned()],
                    expected_after_bytes: b"const X: u8 = 1;\n".to_vec(),
                },
                RepetitiveFileEdit {
                    path: "crates/b/src/lib.rs".to_owned(),
                    patch_hash: p2.clone(),
                    template_id: "t1".to_owned(),
                    template_body: "const X: u8 = {{0}};\n".to_owned(),
                    hole_values: vec!["2".to_owned()],
                    expected_after_bytes: b"const X: u8 = 99;\n".to_vec(),
                },
            ],
            parameterized_output_tree_id: t_param.clone(),
            mode: VeinParameterizeMode::ParameterizeClosures,
            vein_tool_closure_digest: vein_tool.clone(),
            pijul_tool_closure_digest: pijul_tool.clone(),
            lean_cert_digest: Some(hex('c')),
            require_lean_cert: true,
        };
        let byte_res = distill_with_vein_parameterize(&bad_bytes_input, |_p, s| {
            Ok(s.tree_id.clone())
        });
        assert!(matches!(
            byte_res,
            Err(VeinDistillError::TemplateByteMismatch { .. })
        ));

        // 2. Equivalence mismatch in sandbox materializer fails closed.
        let mut equiv_mismatch_input = bad_bytes_input;
        if let Some(second) = equiv_mismatch_input.repetitive_edits.get_mut(1) {
            second.expected_after_bytes = b"const X: u8 = 2;\n".to_vec();
        }
        let wrong_tree = hex('f');
        let mat_res =
            distill_with_vein_parameterize(&equiv_mismatch_input, |_p, _s| Ok(wrong_tree.clone()));
        assert!(matches!(
            mat_res,
            Err(VeinDistillError::Distillation(
                DistillationError::MaterializerStepMismatch { .. }
            ))
        ));

        // 3. Missing required Lean cert fails closed.
        equiv_mismatch_input.lean_cert_digest = None;
        let cert_res = distill_with_vein_parameterize(&equiv_mismatch_input, |_p, s| {
            Ok(s.tree_id.clone())
        });
        assert_eq!(cert_res, Err(VeinDistillError::MissingLeanCert));
    }
}
