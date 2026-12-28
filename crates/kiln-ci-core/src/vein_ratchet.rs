//! Pure `no_std + alloc` Vein monotonic Lyapunov ratchet, deterministic
//! multi-hunk binary-search bisection rollback (`VeinEditsAndScanner.lean`),
//! and proof-carrying floating Vein tip admission (`FloatingVeinTipSpec`) for
//! Kiln's Derivation Replay Train.

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

use kiln_types::{CandidateId, push_framed_bytes};
use serde::{Deserialize, Serialize};

use crate::replay_train::{
    BLAKE3_HEX_LEN, FloatingTipSpec, MAX_BRANCH_REF_BYTES, MAX_DIAGNOSTIC_BYTES, MAX_FLOATING_TIPS,
    MAX_PATH_BYTES, MAX_TIP_NAME_BYTES, ReplayTrainError, ReplayTrainState,
    is_canonical_blake3_hex,
};

/// Canonical schema version for floating proof-carrying Vein tip specifications.
pub const FLOATING_VEIN_TIP_SCHEMA: &str = "cairn.floating-vein-tip.v1";
/// Domain tag separating monotonic Lyapunov ratchet receipt BLAKE3 digests.
pub const VEIN_RATCHET_RECEIPT_DOMAIN: &str = "kiln.ci.vein-lyapunov-ratchet.v1";
/// Domain tag separating multi-hunk bisection rollback plan BLAKE3 digests.
pub const VEIN_BISECT_PLAN_DOMAIN: &str = "kiln.ci.vein-bisect-rollback.v1";
/// Domain tag separating floating Vein tip derivation recipe bindings.
pub const FLOATING_VEIN_TIP_BINDING_DOMAIN: &str = "kiln.ci.floating-vein-tip.v1";

/// Monotonic ratchet status line emitted on pass (`derive-world-wave6-vein-convergence.ncl`).
pub const RATCHET_STATUS_MONOTONIC: &str = "RATCHET_STATUS=MONOTONIC";
/// Regressed ratchet status line emitted on fail-closed rejection.
pub const RATCHET_STATUS_REGRESSED: &str = "RATCHET_STATUS=REGRESSED";

/// Maximum number of multi-hunk edits accepted in a single bisection rollback pass.
pub const MAX_BISECT_HUNKS: usize = 256;
/// Maximum UTF-8 byte length of a hunk identifier.
pub const MAX_HUNK_ID_BYTES: usize = 128;

/// Typed fail-closed error for Vein ratchet, bisection rollback, and floating Vein tip admission.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VeinRatchetError {
    InvalidSchemaVersion {
        expected: &'static str,
        actual: String,
    },
    InvalidDigest {
        field: String,
    },
    InvalidField {
        field: &'static str,
        reason: &'static str,
    },
    KilnClaimsNotRespected,
    UnknownCandidate {
        candidate_id: CandidateId,
    },
    BranchMismatch {
        train_branch: String,
        tip_branch: String,
    },
    BoundExceeded {
        collection: &'static str,
        count: usize,
        max: usize,
    },
    DuplicateHunkId {
        hunk_id: String,
    },
    ReplayTrainFailed {
        reason: String,
    },
    EncodingFailed,
}

impl fmt::Display for VeinRatchetError {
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
                    "field '{field}' must be a canonical lowercase {BLAKE3_HEX_LEN}-hex BLAKE3 digest"
                )
            }
            Self::InvalidField { field, reason } => {
                write!(f, "invalid field '{field}': {reason}")
            }
            Self::KilnClaimsNotRespected => {
                write!(
                    f,
                    "floating Vein tip must set respect_kiln_claims = true (fail-closed)"
                )
            }
            Self::UnknownCandidate { candidate_id } => {
                write!(f, "unknown candidate '{}'", candidate_id.as_str())
            }
            Self::BranchMismatch {
                train_branch,
                tip_branch,
            } => write!(
                f,
                "floating Vein tip branch_ref '{tip_branch}' does not match train branch_ref '{train_branch}'"
            ),
            Self::BoundExceeded {
                collection,
                count,
                max,
            } => write!(f, "{collection} length {count} exceeds bound {max}"),
            Self::DuplicateHunkId { hunk_id } => {
                write!(f, "duplicate hunk_id '{hunk_id}' in bisection input")
            }
            Self::ReplayTrainFailed { reason } => {
                write!(f, "replay train error: {reason}")
            }
            Self::EncodingFailed => {
                write!(f, "failed to encode canonical Vein ratchet framing")
            }
        }
    }
}

// ===========================================================================
// 1. Floating Vein Tip Admission (`FloatingVeinTipSpec`)
// ===========================================================================

/// Operating mode of a proof-carrying floating Vein guardrail tip.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FloatingVeinTipMode {
    /// `vein --fix-all-drift --respect-kiln-claims`
    FixAllDrift,
    /// `vein --consolidate-algo-equiv --respect-kiln-claims`
    ConsolidateAlgoEquiv,
    /// `vein --fix-all-drift --consolidate-algo-equiv --respect-kiln-claims`
    FixAllDriftAndConsolidate,
}

impl FloatingVeinTipMode {
    /// Canonical kebab-case mode tag.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FixAllDrift => "fix-all-drift",
            Self::ConsolidateAlgoEquiv => "consolidate-algo-equiv",
            Self::FixAllDriftAndConsolidate => "fix-all-drift-and-consolidate",
        }
    }
}

/// Declared floating proof-carrying Vein tip admitted into Kiln's Derivation Replay Train.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FloatingVeinTipSpec {
    pub schema_version: String,
    pub branch_ref: String,
    pub mode: FloatingVeinTipMode,
    pub recipe_digest: String,
    pub tool_closure_digest: String,
    /// Reproducible repository-relative `--cert-logical-path` for emitted Lean 4 certs.
    pub cert_logical_path: String,
    /// Must be `true` so Vein never mutates scopes claimed by peer swarm agents.
    pub respect_kiln_claims: bool,
    /// Require offline pure-kernel verification of emitted `EquivCerts.lean` / `RustNickelEquivCerts.lean`.
    pub require_pure_kernel_cert: bool,
    /// Enforce monotonic Lyapunov ratchet on tip output.
    pub enforce_monotonic_ratchet: bool,
    pub dequeue_on_failure: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tip_name: Option<String>,
}

impl FloatingVeinTipSpec {
    /// Construct and validate a canonical `cairn.floating-vein-tip.v1` specification.
    // r[impl derive.w6.floating_vein_distill]
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        branch_ref: impl Into<String>,
        mode: FloatingVeinTipMode,
        recipe_digest: impl Into<String>,
        tool_closure_digest: impl Into<String>,
        cert_logical_path: impl Into<String>,
        respect_kiln_claims: bool,
        require_pure_kernel_cert: bool,
        enforce_monotonic_ratchet: bool,
        dequeue_on_failure: bool,
    ) -> Result<Self, VeinRatchetError> {
        let spec = Self {
            schema_version: FLOATING_VEIN_TIP_SCHEMA.to_string(),
            branch_ref: branch_ref.into(),
            mode,
            recipe_digest: recipe_digest.into(),
            tool_closure_digest: tool_closure_digest.into(),
            cert_logical_path: cert_logical_path.into(),
            respect_kiln_claims,
            require_pure_kernel_cert,
            enforce_monotonic_ratchet,
            dequeue_on_failure,
            tip_name: None,
        };
        spec.validate()?;
        Ok(spec)
    }

    /// Attach an optional bounded tip label (e.g. `"vein-fix-all-drift"`).
    pub fn with_tip_name(mut self, tip_name: impl Into<String>) -> Result<Self, VeinRatchetError> {
        let name = tip_name.into();
        validate_bounded_str(&name, MAX_TIP_NAME_BYTES, "floating_vein_tip.tip_name")?;
        self.tip_name = Some(name);
        Ok(self)
    }

    /// Fail-closed validation of schema version, digests, logical cert path, and
    /// `--respect-kiln-claims`.
    // r[impl derive.w6.floating_vein_distill]
    pub fn validate(&self) -> Result<(), VeinRatchetError> {
        if self.schema_version != FLOATING_VEIN_TIP_SCHEMA {
            return Err(VeinRatchetError::InvalidSchemaVersion {
                expected: FLOATING_VEIN_TIP_SCHEMA,
                actual: self.schema_version.clone(),
            });
        }
        validate_bounded_str(
            &self.branch_ref,
            MAX_BRANCH_REF_BYTES,
            "floating_vein_tip.branch_ref",
        )?;
        validate_digest(&self.recipe_digest, "floating_vein_tip.recipe_digest")?;
        validate_digest(
            &self.tool_closure_digest,
            "floating_vein_tip.tool_closure_digest",
        )?;
        validate_relative_path(
            &self.cert_logical_path,
            "floating_vein_tip.cert_logical_path",
        )?;
        if !self.respect_kiln_claims {
            return Err(VeinRatchetError::KilnClaimsNotRespected);
        }
        if let Some(name) = &self.tip_name {
            validate_bounded_str(name, MAX_TIP_NAME_BYTES, "floating_vein_tip.tip_name")?;
        }
        Ok(())
    }

    /// Compute the deterministic recipe binding digest combining `(mode, recipe_digest,
    /// cert_logical_path, flags)` for Replay-Train `FloatingTipSpec` admission.
    pub fn bound_recipe_digest(&self) -> Result<String, VeinRatchetError> {
        self.validate()?;
        let mut framed = Vec::new();
        push_framed_bytes(
            &mut framed,
            FLOATING_VEIN_TIP_BINDING_DOMAIN.as_bytes(),
            "domain",
        )
        .map_err(|_| VeinRatchetError::EncodingFailed)?;
        push_framed_bytes(&mut framed, self.mode.as_str().as_bytes(), "mode")
            .map_err(|_| VeinRatchetError::EncodingFailed)?;
        push_framed_bytes(&mut framed, self.recipe_digest.as_bytes(), "recipe_digest")
            .map_err(|_| VeinRatchetError::EncodingFailed)?;
        push_framed_bytes(
            &mut framed,
            self.cert_logical_path.as_bytes(),
            "cert_logical_path",
        )
        .map_err(|_| VeinRatchetError::EncodingFailed)?;
        let flags: [u8; 3] = [
            u8::from(self.respect_kiln_claims),
            u8::from(self.require_pure_kernel_cert),
            u8::from(self.enforce_monotonic_ratchet),
        ];
        push_framed_bytes(&mut framed, &flags, "flags")
            .map_err(|_| VeinRatchetError::EncodingFailed)?;
        Ok(blake3::hash(&framed).to_hex().to_string())
    }

    /// Lower this Vein tip specification into a canonical [`FloatingTipSpec`] compatible
    /// with [`ReplayTrainState`].
    // r[impl derive.w6.floating_vein_distill]
    pub fn to_floating_tip_spec(&self) -> Result<FloatingTipSpec, VeinRatchetError> {
        let bound_recipe = self.bound_recipe_digest()?;
        let default_name = format!("vein-{}", self.mode.as_str());
        let label = self.tip_name.clone().unwrap_or(default_name);
        let tip = FloatingTipSpec::new(
            self.branch_ref.clone(),
            bound_recipe,
            self.tool_closure_digest.clone(),
            self.dequeue_on_failure,
        )
        .and_then(|spec| spec.with_tip_name(label))
        .map_err(
            |err: ReplayTrainError| VeinRatchetError::ReplayTrainFailed {
                reason: err.to_string(),
            },
        )?;
        Ok(tip)
    }
}

/// Admit a validated [`FloatingVeinTipSpec`] onto `state`'s Replay Train floating-tip list.
///
/// Idempotent if the exact lowered [`FloatingTipSpec`] is already registered; fails closed on
/// branch mismatch, missing `--respect-kiln-claims`, or `MAX_FLOATING_TIPS` overflow.
// r[impl derive.w6.floating_vein_distill]
pub fn admit_floating_vein_tip(
    state: &mut ReplayTrainState,
    spec: &FloatingVeinTipSpec,
) -> Result<FloatingTipSpec, VeinRatchetError> {
    spec.validate()?;
    if spec.branch_ref != state.branch_ref {
        return Err(VeinRatchetError::BranchMismatch {
            train_branch: state.branch_ref.clone(),
            tip_branch: spec.branch_ref.clone(),
        });
    }
    let lowered = spec.to_floating_tip_spec()?;
    if state
        .floating_tips
        .iter()
        .any(|existing| existing == &lowered)
    {
        return Ok(lowered);
    }
    let next_len = state.floating_tips.len().saturating_add(1);
    if next_len > MAX_FLOATING_TIPS {
        return Err(VeinRatchetError::BoundExceeded {
            collection: "replay_train.floating_tips",
            count: next_len,
            max: MAX_FLOATING_TIPS,
        });
    }
    state.floating_tips.push(lowered.clone());
    Ok(lowered)
}

/// Early-cutoff idempotency verification result for a floating Vein tip execution.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum VeinTipCutoffVerdict {
    /// First pass produced zero diff (`output_tree_id == parent_tree_id`) and hit BLAKE3 cutoff.
    ImmediateEarlyCutoff { tree_id: String },
    /// First pass converged to `output_tree_id`, and rerun on `output_tree_id` hit early cutoff.
    IdempotentConvergence {
        parent_tree_id: String,
        converged_tree_id: String,
    },
    /// Rerun drifted away from `output_tree_id`; violates `VeinAcyclicity.lean` idempotency.
    NonIdempotentDrift {
        first_output_tree_id: String,
        rerun_output_tree_id: String,
    },
}

/// Verify `VeinAcyclicity.lean` idempotency and BLAKE3 early cutoff for a floating Vein tip.
// r[impl derive.w6.floating_vein_distill]
pub fn verify_vein_tip_early_cutoff(
    spec: &FloatingVeinTipSpec,
    parent_tree_id: &str,
    first_output_tree_id: &str,
    rerun_output_tree_id: &str,
) -> Result<VeinTipCutoffVerdict, VeinRatchetError> {
    spec.validate()?;
    validate_digest(parent_tree_id, "parent_tree_id")?;
    validate_digest(first_output_tree_id, "first_output_tree_id")?;
    validate_digest(rerun_output_tree_id, "rerun_output_tree_id")?;

    if first_output_tree_id != rerun_output_tree_id {
        return Ok(VeinTipCutoffVerdict::NonIdempotentDrift {
            first_output_tree_id: first_output_tree_id.to_string(),
            rerun_output_tree_id: rerun_output_tree_id.to_string(),
        });
    }
    if first_output_tree_id == parent_tree_id {
        return Ok(VeinTipCutoffVerdict::ImmediateEarlyCutoff {
            tree_id: parent_tree_id.to_string(),
        });
    }
    Ok(VeinTipCutoffVerdict::IdempotentConvergence {
        parent_tree_id: parent_tree_id.to_string(),
        converged_tree_id: first_output_tree_id.to_string(),
    })
}

// ===========================================================================
// 2. Monotonic Lyapunov Ratchet (`RATCHET_STATUS=MONOTONIC` vs `Regressed`)
// ===========================================================================

/// Baseline Lyapunov duplication & contract-drift metrics anchored at trunk.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VeinRatchetBaseline {
    pub baseline_snapshot_digest: String,
    pub total_seams: u64,
    pub total_clusters: u64,
    pub total_type_clusters: u64,
    pub weaker_rust_nickel_drift: u64,
}

impl VeinRatchetBaseline {
    /// Compute the scalar Lyapunov potential `V = seams + clusters + type_clusters + weaker_drift`.
    #[must_use]
    pub const fn lyapunov_potential(&self) -> u64 {
        self.total_seams
            .saturating_add(self.total_clusters)
            .saturating_add(self.total_type_clusters)
            .saturating_add(self.weaker_rust_nickel_drift)
    }
}

/// Candidate-tree Vein ratchet observation compared against [`VeinRatchetBaseline`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VeinRatchetObservation {
    pub current_snapshot_digest: String,
    pub total_seams: u64,
    pub total_clusters: u64,
    pub total_type_clusters: u64,
    pub new_seams: u64,
    pub new_clusters: u64,
    pub grown_clusters: u64,
    pub new_type_clusters: u64,
    pub resolved_seams: u64,
    pub resolved_clusters: u64,
    pub weaker_rust_nickel_drift: u64,
}

impl VeinRatchetObservation {
    /// Compute the candidate's scalar Lyapunov potential.
    #[must_use]
    pub const fn lyapunov_potential(&self) -> u64 {
        self.total_seams
            .saturating_add(self.total_clusters)
            .saturating_add(self.total_type_clusters)
            .saturating_add(self.weaker_rust_nickel_drift)
    }
}

/// Specific monotonic Lyapunov invariant violated by a candidate commit.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RatchetRegressionReason {
    NewSeams {
        count: u64,
    },
    NewClusters {
        count: u64,
    },
    GrownClusters {
        count: u64,
    },
    NewTypeClusters {
        count: u64,
    },
    WeakerRustNickelDrift {
        count: u64,
    },
    LyapunovPotentialIncreased {
        baseline_potential: u64,
        current_potential: u64,
    },
}

/// Replay-Train verdict for Vein's monotonic Lyapunov ratchet (`VeinRatchetAndCalls.lean`).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum LyapunovRatchetVerdict {
    /// Candidate is strictly non-increasing; emits `RATCHET_STATUS=MONOTONIC`.
    Monotonic {
        status_line: String,
        candidate_id: CandidateId,
        tree_id: String,
        baseline_potential: u64,
        current_potential: u64,
        resolved_seams: u64,
        resolved_clusters: u64,
        receipt_digest: String,
    },
    /// Candidate regressed duplication or Rust<->Nickel contract strength; fails closed.
    Regressed {
        status_line: String,
        candidate_id: CandidateId,
        tree_id: String,
        dequeued: bool,
        reasons: Vec<RatchetRegressionReason>,
        receipt_digest: String,
    },
}

impl LyapunovRatchetVerdict {
    /// Returns `"RATCHET_STATUS=MONOTONIC"` or `"RATCHET_STATUS=REGRESSED"`.
    #[must_use]
    pub const fn status_line(&self) -> &'static str {
        match self {
            Self::Monotonic { .. } => RATCHET_STATUS_MONOTONIC,
            Self::Regressed { .. } => RATCHET_STATUS_REGRESSED,
        }
    }

    /// Returns `true` iff the candidate passed the monotonic Lyapunov ratchet.
    #[must_use]
    pub const fn is_monotonic(&self) -> bool {
        matches!(self, Self::Monotonic { .. })
    }
}

/// Enforce Vein's monotonic Lyapunov ratchet inside Kiln's Derivation Replay Train.
///
/// Fails closed (and optionally dequeues the candidate from `state.queue`) whenever any
/// new seam, new cluster, grown cluster, new type cluster, weaker Rust<->Nickel contract,
/// or Lyapunov potential increase is observed.
// r[impl derive.w6.lyapunov_bisect]
pub fn evaluate_replay_train_ratchet(
    state: &mut ReplayTrainState,
    candidate_id: &CandidateId,
    realized_tree_id: &str,
    baseline: &VeinRatchetBaseline,
    observation: &VeinRatchetObservation,
    dequeue_on_regression: bool,
) -> Result<LyapunovRatchetVerdict, VeinRatchetError> {
    validate_digest(realized_tree_id, "realized_tree_id")?;
    validate_digest(
        &baseline.baseline_snapshot_digest,
        "baseline.baseline_snapshot_digest",
    )?;
    validate_digest(
        &observation.current_snapshot_digest,
        "observation.current_snapshot_digest",
    )?;

    if !state
        .queue
        .iter()
        .any(|item| &item.candidate_id == candidate_id)
    {
        return Err(VeinRatchetError::UnknownCandidate {
            candidate_id: candidate_id.clone(),
        });
    }

    let baseline_potential = baseline.lyapunov_potential();
    let current_potential = observation.lyapunov_potential();

    let mut reasons = Vec::new();
    if observation.new_seams > 0 {
        reasons.push(RatchetRegressionReason::NewSeams {
            count: observation.new_seams,
        });
    }
    if observation.new_clusters > 0 {
        reasons.push(RatchetRegressionReason::NewClusters {
            count: observation.new_clusters,
        });
    }
    if observation.grown_clusters > 0 {
        reasons.push(RatchetRegressionReason::GrownClusters {
            count: observation.grown_clusters,
        });
    }
    if observation.new_type_clusters > 0 {
        reasons.push(RatchetRegressionReason::NewTypeClusters {
            count: observation.new_type_clusters,
        });
    }
    if observation.weaker_rust_nickel_drift > 0 {
        reasons.push(RatchetRegressionReason::WeakerRustNickelDrift {
            count: observation.weaker_rust_nickel_drift,
        });
    }
    if current_potential > baseline_potential {
        reasons.push(RatchetRegressionReason::LyapunovPotentialIncreased {
            baseline_potential,
            current_potential,
        });
    }

    let monotonic = reasons.is_empty();
    let receipt_digest = compute_ratchet_receipt_digest(
        candidate_id,
        realized_tree_id,
        &baseline.baseline_snapshot_digest,
        &observation.current_snapshot_digest,
        baseline_potential,
        current_potential,
        monotonic,
    )?;

    if monotonic {
        Ok(LyapunovRatchetVerdict::Monotonic {
            status_line: RATCHET_STATUS_MONOTONIC.to_string(),
            candidate_id: candidate_id.clone(),
            tree_id: realized_tree_id.to_string(),
            baseline_potential,
            current_potential,
            resolved_seams: observation.resolved_seams,
            resolved_clusters: observation.resolved_clusters,
            receipt_digest,
        })
    } else {
        let dequeued = if dequeue_on_regression {
            state.dequeue_candidate(candidate_id).is_some()
        } else {
            false
        };
        Ok(LyapunovRatchetVerdict::Regressed {
            status_line: RATCHET_STATUS_REGRESSED.to_string(),
            candidate_id: candidate_id.clone(),
            tree_id: realized_tree_id.to_string(),
            dequeued,
            reasons,
            receipt_digest,
        })
    }
}

// ===========================================================================
// 3. Deterministic Multi-Hunk Bisection Rollback (`plan_bisect_rollback`)
// ===========================================================================

/// One content-addressed edit hunk participating in Replay-Train bisection rollback.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HunkRef {
    pub hunk_id: String,
    pub file_path: String,
    pub content_blake3: String,
}

impl HunkRef {
    /// Construct and validate a canonical [`HunkRef`].
    pub fn new(
        hunk_id: impl Into<String>,
        file_path: impl Into<String>,
        content_blake3: impl Into<String>,
    ) -> Result<Self, VeinRatchetError> {
        let hunk = Self {
            hunk_id: hunk_id.into(),
            file_path: file_path.into(),
            content_blake3: content_blake3.into(),
        };
        hunk.validate()?;
        Ok(hunk)
    }

    /// Fail-closed validation of hunk identifier, path, and BLAKE3 digest.
    pub fn validate(&self) -> Result<(), VeinRatchetError> {
        validate_bounded_str(&self.hunk_id, MAX_HUNK_ID_BYTES, "hunk.hunk_id")?;
        validate_relative_path(&self.file_path, "hunk.file_path")?;
        validate_digest(&self.content_blake3, "hunk.content_blake3")?;
        Ok(())
    }
}

/// Deterministic verification probe outcome for a candidate hunk subset.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum BisectProbeOutcome {
    Passed,
    Failed { diagnostic: String },
}

/// Deterministic rollback plan produced by [`plan_bisect_rollback`] refining
/// `VeinEditsAndScanner.lean`'s formally proved multi-hunk bisector.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BisectRollbackPlan {
    pub candidate_id: CandidateId,
    pub original_hunk_count: usize,
    pub isolated_failing_hunks: Vec<HunkRef>,
    pub safe_rollback_hunks: Vec<HunkRef>,
    pub probe_count: usize,
    pub all_passed: bool,
    pub base_failed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_diagnostic: Option<String>,
    pub plan_digest: String,
}

/// Deterministically bisect a failing multi-hunk edit batch inside Kiln's Derivation
/// Replay Train using binary search (`VeinEditsAndScanner.lean`), isolating minimal
/// failing hunks and producing a verified safe rollback subset.
// r[impl derive.w6.lyapunov_bisect]
pub fn plan_bisect_rollback<F>(
    candidate_id: CandidateId,
    hunks: &[HunkRef],
    mut probe: F,
) -> Result<BisectRollbackPlan, VeinRatchetError>
where
    F: FnMut(&[HunkRef]) -> BisectProbeOutcome,
{
    if hunks.len() > MAX_BISECT_HUNKS {
        return Err(VeinRatchetError::BoundExceeded {
            collection: "bisect.hunks",
            count: hunks.len(),
            max: MAX_BISECT_HUNKS,
        });
    }
    let mut seen_ids = BTreeSet::new();
    for hunk in hunks {
        hunk.validate()?;
        if !seen_ids.insert(hunk.hunk_id.as_str()) {
            return Err(VeinRatchetError::DuplicateHunkId {
                hunk_id: hunk.hunk_id.clone(),
            });
        }
    }

    let mut probe_count: usize = 1;
    let first_diagnostic = match probe(hunks) {
        BisectProbeOutcome::Passed => {
            let safe_rollback_hunks = hunks.to_vec();
            let plan_digest =
                compute_bisect_plan_digest(&candidate_id, &[], &safe_rollback_hunks, true, false)?;
            return Ok(BisectRollbackPlan {
                candidate_id,
                original_hunk_count: hunks.len(),
                isolated_failing_hunks: Vec::new(),
                safe_rollback_hunks,
                probe_count,
                all_passed: true,
                base_failed: false,
                first_diagnostic: None,
                plan_digest,
            });
        }
        BisectProbeOutcome::Failed { diagnostic } => {
            validate_bounded_str(&diagnostic, MAX_DIAGNOSTIC_BYTES, "bisect.diagnostic")?;
            diagnostic
        }
    };

    // Fail closed if even the unmodified base (`&[]`) fails verification.
    probe_count = probe_count.saturating_add(1);
    match probe(&[]) {
        BisectProbeOutcome::Passed => {}
        BisectProbeOutcome::Failed { diagnostic } => {
            validate_bounded_str(&diagnostic, MAX_DIAGNOSTIC_BYTES, "bisect.base_diagnostic")?;
            let plan_digest = compute_bisect_plan_digest(&candidate_id, &[], &[], false, true)?;
            return Ok(BisectRollbackPlan {
                candidate_id,
                original_hunk_count: hunks.len(),
                isolated_failing_hunks: Vec::new(),
                safe_rollback_hunks: Vec::new(),
                probe_count,
                all_passed: false,
                base_failed: true,
                first_diagnostic: Some(diagnostic),
                plan_digest,
            });
        }
    }

    let mut active: Vec<usize> = (0..hunks.len()).collect();
    let mut failing: Vec<usize> = Vec::new();

    while !active.is_empty() {
        let mut lo: usize = 0;
        let mut hi: usize = active.len();
        while lo.saturating_add(1) < hi {
            let span = hi.saturating_sub(lo);
            let mid = lo.saturating_add(span >> 1);
            let subset = collect_subset(hunks, active.get(..mid).unwrap_or(&[]));
            probe_count = probe_count.saturating_add(1);
            match probe(&subset) {
                BisectProbeOutcome::Passed => lo = mid,
                BisectProbeOutcome::Failed { .. } => hi = mid,
            }
        }
        let culprit_pos = hi.saturating_sub(1);
        if culprit_pos < active.len() {
            let culprit_idx = active.remove(culprit_pos);
            failing.push(culprit_idx);
        } else {
            break;
        }
        if active.is_empty() {
            break;
        }
        let remaining = collect_subset(hunks, &active);
        probe_count = probe_count.saturating_add(1);
        match probe(&remaining) {
            BisectProbeOutcome::Passed => break,
            BisectProbeOutcome::Failed { .. } => {}
        }
    }

    failing.sort_unstable();
    active.sort_unstable();

    let isolated_failing_hunks = collect_subset(hunks, &failing);
    let safe_rollback_hunks = collect_subset(hunks, &active);
    let plan_digest = compute_bisect_plan_digest(
        &candidate_id,
        &isolated_failing_hunks,
        &safe_rollback_hunks,
        false,
        false,
    )?;

    Ok(BisectRollbackPlan {
        candidate_id,
        original_hunk_count: hunks.len(),
        isolated_failing_hunks,
        safe_rollback_hunks,
        probe_count,
        all_passed: false,
        base_failed: false,
        first_diagnostic: Some(first_diagnostic),
        plan_digest,
    })
}

/// Combined Replay-Train trunk-advancement outcome enforcing Vein's monotonic
/// Lyapunov ratchet (`RATCHET_STATUS=MONOTONIC`) and deterministic multi-hunk
/// bisection rollback (`VeinEditsAndScanner.lean`).
// r[impl derive.w6.lyapunov_bisect]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum ReplayTrainRatchetGateOutcome {
    /// Candidate satisfied `RATCHET_STATUS=MONOTONIC`; trunk advanced to `new_trunk_tree_id`.
    TrunkAdmitted {
        verdict: LyapunovRatchetVerdict,
        previous_trunk_tree_id: String,
        new_trunk_tree_id: String,
    },
    /// Candidate violated the monotonic ratchet; trunk remained unchanged and
    /// multi-hunk bisection isolated the minimal regressing hunk subset.
    RegressedAndBisected {
        verdict: LyapunovRatchetVerdict,
        preserved_trunk_tree_id: String,
        bisect_plan: BisectRollbackPlan,
    },
}

/// Gate trunk advancement in [`ReplayTrainState`] on Vein's monotonic Lyapunov
/// ratchet (`RATCHET_STATUS=MONOTONIC`), automatically triggering
/// `VeinEditsAndScanner.lean` multi-hunk bisection rollback without advancing
/// trunk on any regression.
// r[impl derive.w6.lyapunov_bisect]
pub fn enforce_replay_train_ratchet_and_bisect<F>(
    state: &mut ReplayTrainState,
    candidate_id: &CandidateId,
    realized_tree_id: &str,
    baseline: &VeinRatchetBaseline,
    observation: &VeinRatchetObservation,
    hunks: &[HunkRef],
    probe: F,
) -> Result<ReplayTrainRatchetGateOutcome, VeinRatchetError>
where
    F: FnMut(&[HunkRef]) -> BisectProbeOutcome,
{
    let previous_trunk_tree_id = state.trunk_tree_id.clone();
    let verdict = evaluate_replay_train_ratchet(
        state,
        candidate_id,
        realized_tree_id,
        baseline,
        observation,
        true,
    )?;

    match &verdict {
        LyapunovRatchetVerdict::Monotonic { .. } => {
            let _ = state.dequeue_candidate(candidate_id);
            state.trunk_tree_id = realized_tree_id.to_string();
            Ok(ReplayTrainRatchetGateOutcome::TrunkAdmitted {
                verdict,
                previous_trunk_tree_id,
                new_trunk_tree_id: state.trunk_tree_id.clone(),
            })
        }
        LyapunovRatchetVerdict::Regressed { .. } => {
            let bisect_plan = plan_bisect_rollback(candidate_id.clone(), hunks, probe)?;
            Ok(ReplayTrainRatchetGateOutcome::RegressedAndBisected {
                verdict,
                preserved_trunk_tree_id: previous_trunk_tree_id,
                bisect_plan,
            })
        }
    }
}

fn collect_subset(hunks: &[HunkRef], indices: &[usize]) -> Vec<HunkRef> {
    let mut out = Vec::with_capacity(indices.len());
    for &idx in indices {
        if let Some(item) = hunks.get(idx) {
            out.push(item.clone());
        }
    }
    out
}

fn compute_ratchet_receipt_digest(
    candidate_id: &CandidateId,
    tree_id: &str,
    baseline_digest: &str,
    current_digest: &str,
    baseline_potential: u64,
    current_potential: u64,
    monotonic: bool,
) -> Result<String, VeinRatchetError> {
    let mut framed = Vec::new();
    push_framed_bytes(
        &mut framed,
        VEIN_RATCHET_RECEIPT_DOMAIN.as_bytes(),
        "domain",
    )
    .map_err(|_| VeinRatchetError::EncodingFailed)?;
    push_framed_bytes(
        &mut framed,
        candidate_id.as_str().as_bytes(),
        "candidate_id",
    )
    .map_err(|_| VeinRatchetError::EncodingFailed)?;
    push_framed_bytes(&mut framed, tree_id.as_bytes(), "tree_id")
        .map_err(|_| VeinRatchetError::EncodingFailed)?;
    push_framed_bytes(&mut framed, baseline_digest.as_bytes(), "baseline_digest")
        .map_err(|_| VeinRatchetError::EncodingFailed)?;
    push_framed_bytes(&mut framed, current_digest.as_bytes(), "current_digest")
        .map_err(|_| VeinRatchetError::EncodingFailed)?;
    push_framed_bytes(
        &mut framed,
        &baseline_potential.to_be_bytes(),
        "baseline_potential",
    )
    .map_err(|_| VeinRatchetError::EncodingFailed)?;
    push_framed_bytes(
        &mut framed,
        &current_potential.to_be_bytes(),
        "current_potential",
    )
    .map_err(|_| VeinRatchetError::EncodingFailed)?;
    let flag = [u8::from(monotonic)];
    push_framed_bytes(&mut framed, &flag, "monotonic")
        .map_err(|_| VeinRatchetError::EncodingFailed)?;
    Ok(blake3::hash(&framed).to_hex().to_string())
}

fn compute_bisect_plan_digest(
    candidate_id: &CandidateId,
    failing: &[HunkRef],
    safe: &[HunkRef],
    all_passed: bool,
    base_failed: bool,
) -> Result<String, VeinRatchetError> {
    let fail_count = u32::try_from(failing.len()).map_err(|_| VeinRatchetError::EncodingFailed)?;
    let safe_count = u32::try_from(safe.len()).map_err(|_| VeinRatchetError::EncodingFailed)?;
    let mut framed = Vec::new();
    push_framed_bytes(&mut framed, VEIN_BISECT_PLAN_DOMAIN.as_bytes(), "domain")
        .map_err(|_| VeinRatchetError::EncodingFailed)?;
    push_framed_bytes(
        &mut framed,
        candidate_id.as_str().as_bytes(),
        "candidate_id",
    )
    .map_err(|_| VeinRatchetError::EncodingFailed)?;
    let flags = [u8::from(all_passed), u8::from(base_failed)];
    push_framed_bytes(&mut framed, &flags, "flags")
        .map_err(|_| VeinRatchetError::EncodingFailed)?;
    push_framed_bytes(&mut framed, &fail_count.to_be_bytes(), "failing_count")
        .map_err(|_| VeinRatchetError::EncodingFailed)?;
    for h in failing {
        push_framed_bytes(&mut framed, h.hunk_id.as_bytes(), "failing.hunk_id")
            .map_err(|_| VeinRatchetError::EncodingFailed)?;
        push_framed_bytes(
            &mut framed,
            h.content_blake3.as_bytes(),
            "failing.content_blake3",
        )
        .map_err(|_| VeinRatchetError::EncodingFailed)?;
    }
    push_framed_bytes(&mut framed, &safe_count.to_be_bytes(), "safe_count")
        .map_err(|_| VeinRatchetError::EncodingFailed)?;
    for h in safe {
        push_framed_bytes(&mut framed, h.hunk_id.as_bytes(), "safe.hunk_id")
            .map_err(|_| VeinRatchetError::EncodingFailed)?;
        push_framed_bytes(
            &mut framed,
            h.content_blake3.as_bytes(),
            "safe.content_blake3",
        )
        .map_err(|_| VeinRatchetError::EncodingFailed)?;
    }
    Ok(blake3::hash(&framed).to_hex().to_string())
}

fn validate_digest(value: &str, field: &str) -> Result<(), VeinRatchetError> {
    if !is_canonical_blake3_hex(value) {
        return Err(VeinRatchetError::InvalidDigest {
            field: field.to_string(),
        });
    }
    Ok(())
}

fn validate_bounded_str(
    value: &str,
    max_bytes: usize,
    field: &'static str,
) -> Result<(), VeinRatchetError> {
    if value.is_empty() || value.len() > max_bytes || value.bytes().any(|b| b == 0 || b < 0x20) {
        return Err(VeinRatchetError::InvalidField {
            field,
            reason: "must be non-empty, bounded, and free of control bytes",
        });
    }
    Ok(())
}

fn validate_relative_path(path: &str, field: &'static str) -> Result<(), VeinRatchetError> {
    validate_bounded_str(path, MAX_PATH_BYTES, field)?;
    if path.starts_with('/') || path.contains('\\') {
        return Err(VeinRatchetError::InvalidField {
            field,
            reason: "must be a repo-relative POSIX path",
        });
    }
    for segment in path.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(VeinRatchetError::InvalidField {
                field,
                reason: "must not contain empty, `.`, or `..` segments",
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replay_train::{DerivationStep, DerivationStepMode, ReplayTrainCandidate};
    use alloc::vec;

    fn hex(ch: char) -> String {
        ch.to_string().repeat(BLAKE3_HEX_LEN)
    }

    fn cid(label: &str) -> CandidateId {
        CandidateId::new(label).unwrap_or_else(|_| unreachable!())
    }

    fn make_train_with_candidate(candidate_id: &CandidateId) -> ReplayTrainState {
        let mut train = ReplayTrainState::new("refs/heads/main", hex('0'), Vec::new())
            .unwrap_or_else(|_| unreachable!());
        let step = DerivationStep::new(
            vec![hex('0')],
            hex('1'),
            DerivationStepMode::HermeticRecipe,
            hex('a'),
            hex('b'),
            None,
        )
        .unwrap_or_else(|_| unreachable!());
        let cand = ReplayTrainCandidate {
            candidate_id: candidate_id.clone(),
            branch_ref: "refs/heads/main".to_string(),
            base_tree_id: hex('0'),
            derivations: vec![step],
            pre_verified_tree_id: None,
            renames: Vec::new(),
            residual_paths: BTreeSet::new(),
        };
        train.enqueue(cand).unwrap_or_else(|_| unreachable!());
        train
    }

    // r[verify derive.w6.floating_vein_distill]
    #[test]
    fn floating_vein_tip_admission_enforces_claims_and_idempotent_cutoff()
    -> Result<(), VeinRatchetError> {
        let err = FloatingVeinTipSpec::new(
            "refs/heads/main",
            FloatingVeinTipMode::FixAllDriftAndConsolidate,
            hex('a'),
            hex('b'),
            "crates/vein-shared-core/proofs/EquivCerts.lean",
            false,
            true,
            true,
            true,
        );
        assert_eq!(err, Err(VeinRatchetError::KilnClaimsNotRespected));

        let spec = FloatingVeinTipSpec::new(
            "refs/heads/main",
            FloatingVeinTipMode::FixAllDriftAndConsolidate,
            hex('a'),
            hex('b'),
            "crates/vein-shared-core/proofs/EquivCerts.lean",
            true,
            true,
            true,
            true,
        )?
        .with_tip_name("vein-converge")?;

        let mut train = make_train_with_candidate(&cid("cand-1"));
        let admitted_1 = admit_floating_vein_tip(&mut train, &spec)?;
        let admitted_2 = admit_floating_vein_tip(&mut train, &spec)?;
        assert_eq!(admitted_1, admitted_2);
        assert_eq!(train.floating_tips.len(), 1);
        assert_eq!(admitted_1.tip_name.as_deref(), Some("vein-converge"));

        // Verify idempotency & BLAKE3 early cutoff.
        assert_eq!(
            verify_vein_tip_early_cutoff(&spec, &hex('1'), &hex('1'), &hex('1'))?,
            VeinTipCutoffVerdict::ImmediateEarlyCutoff { tree_id: hex('1') }
        );
        assert_eq!(
            verify_vein_tip_early_cutoff(&spec, &hex('1'), &hex('2'), &hex('2'))?,
            VeinTipCutoffVerdict::IdempotentConvergence {
                parent_tree_id: hex('1'),
                converged_tree_id: hex('2'),
            }
        );
        assert_eq!(
            verify_vein_tip_early_cutoff(&spec, &hex('1'), &hex('2'), &hex('3'))?,
            VeinTipCutoffVerdict::NonIdempotentDrift {
                first_output_tree_id: hex('2'),
                rerun_output_tree_id: hex('3'),
            }
        );
        Ok(())
    }

    // r[verify derive.w6.lyapunov_bisect]
    #[test]
    fn replay_train_lyapunov_ratchet_enforces_monotonic_and_dequeues_on_regression()
    -> Result<(), VeinRatchetError> {
        let candidate = cid("cand-ratchet");
        let mut train = make_train_with_candidate(&candidate);
        let baseline = VeinRatchetBaseline {
            baseline_snapshot_digest: hex('4'),
            total_seams: 10,
            total_clusters: 4,
            total_type_clusters: 2,
            weaker_rust_nickel_drift: 0,
        };
        let improved = VeinRatchetObservation {
            current_snapshot_digest: hex('5'),
            total_seams: 8,
            total_clusters: 3,
            total_type_clusters: 2,
            new_seams: 0,
            new_clusters: 0,
            grown_clusters: 0,
            new_type_clusters: 0,
            resolved_seams: 2,
            resolved_clusters: 1,
            weaker_rust_nickel_drift: 0,
        };
        let ok = evaluate_replay_train_ratchet(
            &mut train,
            &candidate,
            &hex('1'),
            &baseline,
            &improved,
            true,
        )?;
        assert!(ok.is_monotonic());
        assert_eq!(ok.status_line(), RATCHET_STATUS_MONOTONIC);
        assert_eq!(train.queue.len(), 1);

        let regressed = VeinRatchetObservation {
            current_snapshot_digest: hex('6'),
            total_seams: 11,
            total_clusters: 4,
            total_type_clusters: 2,
            new_seams: 1,
            new_clusters: 0,
            grown_clusters: 1,
            new_type_clusters: 0,
            resolved_seams: 0,
            resolved_clusters: 0,
            weaker_rust_nickel_drift: 1,
        };
        let bad = evaluate_replay_train_ratchet(
            &mut train,
            &candidate,
            &hex('1'),
            &baseline,
            &regressed,
            true,
        )?;
        assert!(!bad.is_monotonic());
        assert_eq!(bad.status_line(), RATCHET_STATUS_REGRESSED);
        assert!(train.queue.is_empty());
        match bad {
            LyapunovRatchetVerdict::Regressed {
                dequeued, reasons, ..
            } => {
                assert!(dequeued);
                assert!(reasons.contains(&RatchetRegressionReason::NewSeams { count: 1 }));
                assert!(reasons.contains(&RatchetRegressionReason::GrownClusters { count: 1 }));
                assert!(
                    reasons.contains(&RatchetRegressionReason::WeakerRustNickelDrift { count: 1 })
                );
            }
            LyapunovRatchetVerdict::Monotonic { .. } => unreachable!(),
        }
        Ok(())
    }

    // r[verify derive.w6.lyapunov_bisect]
    #[test]
    fn bisect_rollback_isolates_minimal_failing_hunks_and_handles_broken_base()
    -> Result<(), VeinRatchetError> {
        let mut hunks = Vec::new();
        for idx in 0usize..12 {
            let digit = char::from_digit(u32::try_from(idx % 10).unwrap_or(0), 10).unwrap_or('0');
            hunks.push(HunkRef::new(
                format!("hunk-{idx:02}"),
                format!("crates/demo/src/f{idx}.rs"),
                hex(digit),
            )?);
        }

        let plan = plan_bisect_rollback(cid("cand-bisect"), &hunks, |subset| {
            if subset
                .iter()
                .any(|h| h.hunk_id == "hunk-03" || h.hunk_id == "hunk-09")
            {
                BisectProbeOutcome::Failed {
                    diagnostic: "cargo test failed on hunk".to_string(),
                }
            } else {
                BisectProbeOutcome::Passed
            }
        })?;
        assert!(!plan.all_passed);
        assert!(!plan.base_failed);
        let isolated_ids: Vec<&str> = plan
            .isolated_failing_hunks
            .iter()
            .map(|h| h.hunk_id.as_str())
            .collect();
        assert_eq!(isolated_ids, vec!["hunk-03", "hunk-09"]);
        assert_eq!(plan.safe_rollback_hunks.len(), 10);
        assert!(plan.probe_count <= 14);

        // Broken base fails closed without blaming any hunk.
        let broken =
            plan_bisect_rollback(cid("cand-broken"), &hunks, |_| BisectProbeOutcome::Failed {
                diagnostic: "trunk already red".to_string(),
            })?;
        assert!(broken.base_failed);
        assert!(broken.safe_rollback_hunks.is_empty());
        assert!(broken.isolated_failing_hunks.is_empty());
        Ok(())
    }

    // r[verify derive.w6.lyapunov_bisect]
    #[test]
    fn replay_train_ratchet_gate_advances_on_monotonic_and_bisects_without_advancing_on_every_regression()
    -> Result<(), VeinRatchetError> {
        let baseline = VeinRatchetBaseline {
            baseline_snapshot_digest: hex('4'),
            total_seams: 10,
            total_clusters: 4,
            total_type_clusters: 2,
            weaker_rust_nickel_drift: 0,
        };
        let hunks = vec![
            HunkRef::new("hunk-a", "crates/demo/src/a.rs", hex('a'))?,
            HunkRef::new("hunk-bad", "crates/demo/src/bad.rs", hex('b'))?,
            HunkRef::new("hunk-c", "crates/demo/src/c.rs", hex('c'))?,
        ];

        // 1. Monotonic pass advances trunk without calling bisection probe.
        let ok_cand = cid("cand-monotonic");
        let mut ok_train = make_train_with_candidate(&ok_cand);
        let neutral_obs = VeinRatchetObservation {
            current_snapshot_digest: hex('5'),
            total_seams: 10,
            total_clusters: 4,
            total_type_clusters: 2,
            new_seams: 0,
            new_clusters: 0,
            grown_clusters: 0,
            new_type_clusters: 0,
            resolved_seams: 0,
            resolved_clusters: 0,
            weaker_rust_nickel_drift: 0,
        };
        let mut probe_calls: usize = 0;
        let outcome = enforce_replay_train_ratchet_and_bisect(
            &mut ok_train,
            &ok_cand,
            &hex('9'),
            &baseline,
            &neutral_obs,
            &hunks,
            |_| {
                probe_calls = probe_calls.saturating_add(1);
                BisectProbeOutcome::Passed
            },
        )?;
        assert_eq!(probe_calls, 0);
        assert_eq!(ok_train.trunk_tree_id, hex('9'));
        assert!(ok_train.queue.is_empty());
        assert!(matches!(
            outcome,
            ReplayTrainRatchetGateOutcome::TrunkAdmitted { ref verdict, .. }
                if verdict.status_line() == RATCHET_STATUS_MONOTONIC
        ));

        // 2. Every regression category fails closed, preserves trunk, and bisects to hunk-bad.
        let regressions: [(VeinRatchetObservation, RatchetRegressionReason); 6] = [
            (
                VeinRatchetObservation {
                    new_seams: 1,
                    ..neutral_obs.clone()
                },
                RatchetRegressionReason::NewSeams { count: 1 },
            ),
            (
                VeinRatchetObservation {
                    new_clusters: 2,
                    ..neutral_obs.clone()
                },
                RatchetRegressionReason::NewClusters { count: 2 },
            ),
            (
                VeinRatchetObservation {
                    grown_clusters: 1,
                    ..neutral_obs.clone()
                },
                RatchetRegressionReason::GrownClusters { count: 1 },
            ),
            (
                VeinRatchetObservation {
                    new_type_clusters: 1,
                    ..neutral_obs.clone()
                },
                RatchetRegressionReason::NewTypeClusters { count: 1 },
            ),
            (
                VeinRatchetObservation {
                    weaker_rust_nickel_drift: 1,
                    ..neutral_obs.clone()
                },
                RatchetRegressionReason::WeakerRustNickelDrift { count: 1 },
            ),
            (
                VeinRatchetObservation {
                    total_seams: 11,
                    ..neutral_obs
                },
                RatchetRegressionReason::LyapunovPotentialIncreased {
                    baseline_potential: 16,
                    current_potential: 17,
                },
            ),
        ];

        for (idx, (obs, expected_reason)) in regressions.into_iter().enumerate() {
            let cand = cid(&format!("cand-reg-{idx}"));
            let mut train = make_train_with_candidate(&cand);
            let orig_trunk = train.trunk_tree_id.clone();
            let result = enforce_replay_train_ratchet_and_bisect(
                &mut train,
                &cand,
                &hex('8'),
                &baseline,
                &obs,
                &hunks,
                |subset| {
                    if subset.iter().any(|h| h.hunk_id == "hunk-bad") {
                        BisectProbeOutcome::Failed {
                            diagnostic: "ratchet regressed on hunk-bad".to_string(),
                        }
                    } else {
                        BisectProbeOutcome::Passed
                    }
                },
            )?;
            assert_eq!(train.trunk_tree_id, orig_trunk);
            assert!(train.queue.is_empty());
            match result {
                ReplayTrainRatchetGateOutcome::RegressedAndBisected {
                    verdict,
                    preserved_trunk_tree_id,
                    bisect_plan,
                } => {
                    assert_eq!(verdict.status_line(), RATCHET_STATUS_REGRESSED);
                    assert_eq!(preserved_trunk_tree_id, orig_trunk);
                    match verdict {
                        LyapunovRatchetVerdict::Regressed { reasons, .. } => {
                            assert!(reasons.contains(&expected_reason));
                        }
                        LyapunovRatchetVerdict::Monotonic { .. } => unreachable!(),
                    }
                    assert_eq!(bisect_plan.isolated_failing_hunks.len(), 1);
                    assert_eq!(
                        bisect_plan
                            .isolated_failing_hunks
                            .first()
                            .map(|h| h.hunk_id.as_str()),
                        Some("hunk-bad")
                    );
                    assert_eq!(bisect_plan.safe_rollback_hunks.len(), 2);
                }
                ReplayTrainRatchetGateOutcome::TrunkAdmitted { .. } => unreachable!(),
            }
        }

        // 3. Path traversal and duplicate hunk IDs fail closed.
        assert!(matches!(
            HunkRef::new("bad-path", "../escape.rs", hex('a')),
            Err(VeinRatchetError::InvalidField { .. })
        ));
        assert!(matches!(
            plan_bisect_rollback(
                cid("cand-dup"),
                &[
                    HunkRef::new("dup", "crates/a.rs", hex('a'))?,
                    HunkRef::new("dup", "crates/b.rs", hex('b'))?,
                ],
                |_| BisectProbeOutcome::Passed,
            ),
            Err(VeinRatchetError::DuplicateHunkId { .. })
        ));
        Ok(())
    }
}
