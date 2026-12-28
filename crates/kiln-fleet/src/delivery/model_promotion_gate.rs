//! Derive-the-World Wave 14 (`derive-world-silicon-rsi-continuum`) Model-Promotion Gate
//! for `kiln-fleet`.
//!
//! Binds all four Silicon-to-RSI continuum arms into a fail-closed Kiln promotion gate
//! emitting tamper-evident [`ModelPromotionReceiptV1`] receipts:
//! 1. **Environment-Lab Single-Use Blind Lockbox**: enforces
//!    `LOCKBOX_SINGLE_USE=UNCONSUMED_VERIFIED` (`python-algo-t4`), failing closed with
//!    `E_LOCKBOX_REPLAY_REFUSED` on replay status, replay error code, pre-existing
//!    consumption tombstone, or duplicate token consumption in a replay ledger.
//! 2. **Inference-Lab Weight-Space Lineage & Serving**: enforces
//!    `theta_lineage_screen --verify-lineage`, `PhysicalHardware` RoCEv2 Pareto sweep
//!    qualification, `--verify-live-serve` + negative control, and untampered lineage
//!    receipt BLAKE3 digest.
//! 3. **Compiler-Lab `sm_121a` Silicon Kernel & MIR-to-Lean Qualification**: enforces
//!    `sm_121a` MXFP8 small-M CUDA-graph qualification (`M <= 8, N*K <= 8_388_608`),
//!    exhaustive 65,536-pair bit-exact FP8+UE8M0->BF16 Engram qualification
//!    (`engram_verified_pairs == 65_536` and `engram_bit_differences == 0`), and
//!    `vein_mir` / `vein_equiv` verification.
//! 4. **RSI-Lab Preregistered Governance & OOD Shrinkage**: enforces pre-Stage-B
//!    preregistration freeze, compiled-skill manifest binding, and zero-overlap OOD
//!    shrinkage / bounded OOD loss delta.

use std::collections::BTreeSet;
use std::fmt;

use kiln_fleet_core::GitRevision;
use serde::{Deserialize, Serialize};

use super::is_valid_bounded_text;

/// Schema identifier for Kiln Wave 14 model-promotion gate decisions.
pub const MODEL_PROMOTION_GATE_SCHEMA_V1: &str = "kiln.fleet.model-promotion-gate.v1";

/// Schema identifier for sealed Kiln Wave 14 model-promotion receipts.
pub const MODEL_PROMOTION_RECEIPT_SCHEMA_V1: &str = "kiln.fleet.model-promotion-receipt.v1";

/// Exact Lattice token certifying an unconsumed single-use blind lockbox.
pub const LOCKBOX_SINGLE_USE_UNCONSUMED_TOKEN: &str = "LOCKBOX_SINGLE_USE=UNCONSUMED_VERIFIED";

/// Exact Lattice token certifying a refused blind lockbox replay.
pub const LOCKBOX_SINGLE_USE_REPLAY_REFUSED_TOKEN: &str = "LOCKBOX_SINGLE_USE=REPLAY_REFUSED";

/// Typed anti-replay error code emitted by `environment-lab` blind lockboxes.
pub const E_LOCKBOX_REPLAY_REFUSED: &str = "E_LOCKBOX_REPLAY_REFUSED";

/// Required CUDA compute architecture for Wave 14 MXFP8 small-M kernel receipts.
pub const REQUIRED_SM_ARCH: &str = "sm_121a";

/// Exhaustive FP8 E4M3FN x UE8M0 -> BF16 pair coverage strictly required for Engram receipts.
pub const REQUIRED_ENGRAM_VERIFIED_PAIRS: u32 = 65_536;

/// Required `inference-lab` `spark-rdma-tp` hardware class for RoCEv2 Pareto qualification.
pub const REQUIRED_ROCEV2_HARDWARE_CLASS: &str = "PhysicalHardware";

const LINEAGE_RECEIPT_DOMAIN_V1: &[u8] = b"kiln.fleet.wave14.theta-lineage-receipt.v1\0";
const LOCKBOX_TOMBSTONE_DOMAIN_V1: &[u8] = b"kiln.fleet.wave14.lockbox-tombstone.v1\0";
const MODEL_PROMOTION_RECEIPT_DOMAIN_V1: &[u8] = b"kiln.fleet.wave14.model-promotion-receipt.v1\0";

fn push_framed(hasher: &mut blake3::Hasher, bytes: &[u8]) {
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    hasher.update(&len.to_le_bytes());
    hasher.update(bytes);
}

fn push_bool(hasher: &mut blake3::Hasher, value: bool) {
    hasher.update(&[u8::from(value)]);
}

/// Single-use blind lockbox status emitted by `environment-lab` (`python-algo-t4`).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum LockboxSingleUseStatus {
    UnconsumedVerified,
    ReplayRefused,
}

impl LockboxSingleUseStatus {
    /// Exact Lattice condition token (`LOCKBOX_SINGLE_USE=UNCONSUMED_VERIFIED|REPLAY_REFUSED`).
    #[must_use]
    pub const fn as_lattice_token(self) -> &'static str {
        match self {
            Self::UnconsumedVerified => LOCKBOX_SINGLE_USE_UNCONSUMED_TOKEN,
            Self::ReplayRefused => LOCKBOX_SINGLE_USE_REPLAY_REFUSED_TOKEN,
        }
    }

    /// Parse an exact Lattice single-use lockbox token.
    #[must_use]
    pub fn from_lattice_token(token: &str) -> Option<Self> {
        match token.trim() {
            LOCKBOX_SINGLE_USE_UNCONSUMED_TOKEN => Some(Self::UnconsumedVerified),
            LOCKBOX_SINGLE_USE_REPLAY_REFUSED_TOKEN => Some(Self::ReplayRefused),
            _ => None,
        }
    }
}

/// Wire projection of `environment-lab` single-use blind lockbox evidence.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LockboxGateEvidence {
    pub suite_id: String,
    pub lockbox_token_id: String,
    pub status: LockboxSingleUseStatus,
    pub lattice_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    pub lockbox_digest_blake3: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prior_consumption_tombstone_blake3: Option<String>,
}

/// Wire projection of `inference-lab` `theta_lineage_screen --verify-lineage`,
/// `spark-rdma-tp` `PhysicalHardware` RoCEv2 Pareto, and `--verify-live-serve` evidence.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThetaLineageGateEvidence {
    pub parent_theta_blake3: String,
    pub candidate_theta_blake3: String,
    pub delta_composition_blake3: String,
    pub verify_lineage_passed: bool,
    pub rocev2_hardware_class: String,
    pub rocev2_pareto_digest_blake3: String,
    pub rocev2_pareto_passed: bool,
    pub verify_live_serve_passed: bool,
    pub live_serve_negative_control_passed: bool,
    pub lineage_receipt_blake3: String,
}

impl ThetaLineageGateEvidence {
    /// Recompute the domain-separated BLAKE3 digest over all `theta_lineage_screen`
    /// and RoCEv2/live-serve fields to detect any tampering.
    #[must_use]
    pub fn compute_digest(&self) -> String {
        let mut h = blake3::Hasher::new();
        h.update(LINEAGE_RECEIPT_DOMAIN_V1);
        push_framed(&mut h, self.parent_theta_blake3.as_bytes());
        push_framed(&mut h, self.candidate_theta_blake3.as_bytes());
        push_framed(&mut h, self.delta_composition_blake3.as_bytes());
        push_bool(&mut h, self.verify_lineage_passed);
        push_framed(&mut h, self.rocev2_hardware_class.as_bytes());
        push_framed(&mut h, self.rocev2_pareto_digest_blake3.as_bytes());
        push_bool(&mut h, self.rocev2_pareto_passed);
        push_bool(&mut h, self.verify_live_serve_passed);
        push_bool(&mut h, self.live_serve_negative_control_passed);
        h.finalize().to_hex().to_string()
    }
}

/// Wire projection of `compiler-lab` `sm_121a` MXFP8 small-M CUDA-graph,
/// 65,536-pair FP8+UE8M0->BF16 Engram, and `vein_mir`/`vein_equiv` qualification receipts.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sm121aKernelQualificationEvidence {
    pub target_arch: String,
    pub mxfp8_small_m_passed: bool,
    pub mxfp8_cuda_graph_verified: bool,
    pub mxfp8_receipt_blake3: String,
    pub engram_verified_pairs: u32,
    pub engram_bit_differences: u64,
    pub engram_passed: bool,
    pub engram_receipt_blake3: String,
    pub vein_mir_lean_passed: bool,
    pub silicon_manifest_blake3: String,
}

/// Wire projection of `rwkv-clm` (`rsi-governance` & `rsi-compiler`) preregistration
/// freeze and OOD shrinkage checks.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RsiGovernanceOodEvidence {
    pub campaign_id: String,
    pub prereg_manifest_digest_hex64: String,
    pub preregistered_and_frozen: bool,
    pub compiled_skill_manifest_digest_hex64: String,
    pub ood_shrinkage_passed: bool,
    pub ood_loss_delta_milli: i64,
    pub max_ood_loss_delta_milli: i64,
    pub rsi_gate_receipt_digest_hex64: String,
}

/// Complete Wave 14 model-promotion gate input consumed by `kiln-fleet`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelPromotionGateInput {
    pub promotion_id: String,
    pub candidate_id: String,
    pub repository: String,
    pub commit_sha: GitRevision,
    pub target_branch: String,
    pub lockbox: LockboxGateEvidence,
    pub theta_lineage: ThetaLineageGateEvidence,
    pub silicon_qual: Sm121aKernelQualificationEvidence,
    pub rsi_governance: RsiGovernanceOodEvidence,
}

/// Fail-closed rejection reasons blocking Wave 14 model promotion.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum ModelPromotionRejectionReason {
    /// Blind lockbox replay detected (`E_LOCKBOX_REPLAY_REFUSED`).
    LockboxReplayRefused {
        error_code: String,
        suite_id: String,
        token_id: String,
        detail: String,
    },
    /// `theta_lineage_screen --verify-lineage` failed or lineage receipt was tampered.
    ThetaLineageRejected { detail: String },
    /// `spark-rdma-tp` `PhysicalHardware` RoCEv2 Pareto or `--verify-live-serve` failed.
    Rocev2OrLiveServeRejected { detail: String },
    /// `sm_121a` MXFP8 small-M CUDA-graph or `vein_mir`/`vein_equiv` qualification failed.
    UnqualifiedSiliconKernel { detail: String },
    /// Engram FP8+UE8M0->BF16 exhaustive 65,536-pair bit-exact coverage was incomplete.
    EngramCoverageIncomplete {
        observed_pairs: u32,
        required_pairs: u32,
        bit_differences: u64,
    },
    /// Candidate was unpreregistered, unfrozen, or regressed on OOD shrinkage.
    RsiGovernanceOrOodRejected { detail: String },
    /// Malformed identifier, schema string, or canonical 64-char lowercase hex digest.
    InvalidInput { field: String, detail: String },
    /// Tamper check failed on a cryptographic receipt digest.
    DigestMismatch {
        field: String,
        expected: String,
        found: String,
    },
}

impl fmt::Display for ModelPromotionRejectionReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LockboxReplayRefused {
                error_code,
                suite_id,
                token_id,
                detail,
            } => write!(
                f,
                "{error_code}: blind lockbox replay refused (suite={suite_id:?}, token={token_id:?}): {detail}"
            ),
            Self::ThetaLineageRejected { detail } => {
                write!(f, "theta_lineage_screen rejected candidate: {detail}")
            }
            Self::Rocev2OrLiveServeRejected { detail } => {
                write!(
                    f,
                    "RoCEv2 Pareto or live-serve verification failed: {detail}"
                )
            }
            Self::UnqualifiedSiliconKernel { detail } => {
                write!(f, "unqualified sm_121a silicon kernel receipt: {detail}")
            }
            Self::EngramCoverageIncomplete {
                observed_pairs,
                required_pairs,
                bit_differences,
            } => write!(
                f,
                "engram coverage incomplete: verified_pairs={observed_pairs} (required {required_pairs}), bit_differences={bit_differences}"
            ),
            Self::RsiGovernanceOrOodRejected { detail } => {
                write!(f, "RSI governance or OOD shrinkage gate rejected: {detail}")
            }
            Self::InvalidInput { field, detail } => {
                write!(f, "invalid model-promotion input {field}: {detail}")
            }
            Self::DigestMismatch {
                field,
                expected,
                found,
            } => write!(
                f,
                "{field} mismatch (possible tamper): expected {expected}, found {found}"
            ),
        }
    }
}

impl std::error::Error for ModelPromotionRejectionReason {}

/// Sealed Kiln Wave 14 model-promotion receipt binding all four Silicon-to-RSI arms.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelPromotionReceiptV1 {
    pub schema: String,
    pub promotion_id: String,
    pub candidate_id: String,
    pub repository: String,
    pub commit_sha: GitRevision,
    pub target_branch: String,
    pub lockbox_suite_id: String,
    pub lockbox_token_id: String,
    pub lockbox_single_use_token: String,
    pub lockbox_consumed_tombstone_blake3: String,
    pub parent_theta_blake3: String,
    pub candidate_theta_blake3: String,
    pub delta_composition_blake3: String,
    pub theta_lineage_receipt_blake3: String,
    pub target_arch: String,
    pub engram_verified_pairs: u32,
    pub silicon_manifest_blake3: String,
    pub campaign_id: String,
    pub prereg_manifest_digest_hex64: String,
    pub compiled_skill_manifest_digest_hex64: String,
    pub rsi_gate_receipt_digest_hex64: String,
    pub receipt_digest_blake3: String,
}

impl ModelPromotionReceiptV1 {
    /// Compute the deterministic single-use lockbox consumption tombstone.
    #[must_use]
    pub fn compute_lockbox_tombstone(
        promotion_id: &str,
        candidate_theta_blake3: &str,
        lockbox: &LockboxGateEvidence,
    ) -> String {
        let mut h = blake3::Hasher::new();
        h.update(LOCKBOX_TOMBSTONE_DOMAIN_V1);
        push_framed(&mut h, promotion_id.as_bytes());
        push_framed(&mut h, candidate_theta_blake3.as_bytes());
        push_framed(&mut h, lockbox.suite_id.as_bytes());
        push_framed(&mut h, lockbox.lockbox_token_id.as_bytes());
        push_framed(&mut h, lockbox.lockbox_digest_blake3.as_bytes());
        h.finalize().to_hex().to_string()
    }

    /// Recompute the domain-separated BLAKE3 digest sealing this model-promotion receipt.
    #[must_use]
    pub fn compute_digest(&self) -> String {
        let mut h = blake3::Hasher::new();
        h.update(MODEL_PROMOTION_RECEIPT_DOMAIN_V1);
        push_framed(&mut h, self.schema.as_bytes());
        push_framed(&mut h, self.promotion_id.as_bytes());
        push_framed(&mut h, self.candidate_id.as_bytes());
        push_framed(&mut h, self.repository.as_bytes());
        push_framed(&mut h, self.commit_sha.as_bytes());
        push_framed(&mut h, self.target_branch.as_bytes());
        push_framed(&mut h, self.lockbox_suite_id.as_bytes());
        push_framed(&mut h, self.lockbox_token_id.as_bytes());
        push_framed(&mut h, self.lockbox_single_use_token.as_bytes());
        push_framed(&mut h, self.lockbox_consumed_tombstone_blake3.as_bytes());
        push_framed(&mut h, self.parent_theta_blake3.as_bytes());
        push_framed(&mut h, self.candidate_theta_blake3.as_bytes());
        push_framed(&mut h, self.delta_composition_blake3.as_bytes());
        push_framed(&mut h, self.theta_lineage_receipt_blake3.as_bytes());
        push_framed(&mut h, self.target_arch.as_bytes());
        h.update(&self.engram_verified_pairs.to_le_bytes());
        push_framed(&mut h, self.silicon_manifest_blake3.as_bytes());
        push_framed(&mut h, self.campaign_id.as_bytes());
        push_framed(&mut h, self.prereg_manifest_digest_hex64.as_bytes());
        push_framed(&mut h, self.compiled_skill_manifest_digest_hex64.as_bytes());
        push_framed(&mut h, self.rsi_gate_receipt_digest_hex64.as_bytes());
        h.finalize().to_hex().to_string()
    }

    /// Fail-closed verification of every sealed invariant and digest on this receipt.
    ///
    /// # Errors
    /// Returns [`ModelPromotionRejectionReason`] if any field is malformed, violates
    /// Wave 14 invariants, or fails BLAKE3 digest verification.
    pub fn verify(&self) -> Result<(), ModelPromotionRejectionReason> {
        if self.schema != MODEL_PROMOTION_RECEIPT_SCHEMA_V1 {
            return Err(ModelPromotionRejectionReason::InvalidInput {
                field: "schema".to_string(),
                detail: format!(
                    "expected {MODEL_PROMOTION_RECEIPT_SCHEMA_V1:?}, got {:?}",
                    self.schema
                ),
            });
        }
        for (field, value) in [
            ("promotion_id", self.promotion_id.as_str()),
            ("candidate_id", self.candidate_id.as_str()),
            ("repository", self.repository.as_str()),
            ("commit_sha", self.commit_sha.as_str()),
            ("target_branch", self.target_branch.as_str()),
            ("lockbox_suite_id", self.lockbox_suite_id.as_str()),
            ("lockbox_token_id", self.lockbox_token_id.as_str()),
            ("campaign_id", self.campaign_id.as_str()),
        ] {
            if !is_valid_bounded_text(value) {
                return Err(ModelPromotionRejectionReason::InvalidInput {
                    field: field.to_string(),
                    detail: "must be non-empty bounded printable text".to_string(),
                });
            }
        }
        if self.lockbox_single_use_token != LOCKBOX_SINGLE_USE_UNCONSUMED_TOKEN {
            return Err(ModelPromotionRejectionReason::LockboxReplayRefused {
                error_code: E_LOCKBOX_REPLAY_REFUSED.to_string(),
                suite_id: self.lockbox_suite_id.clone(),
                token_id: self.lockbox_token_id.clone(),
                detail: format!(
                    "expected {LOCKBOX_SINGLE_USE_UNCONSUMED_TOKEN:?}, got {:?}",
                    self.lockbox_single_use_token
                ),
            });
        }
        if self.target_arch != REQUIRED_SM_ARCH {
            return Err(ModelPromotionRejectionReason::UnqualifiedSiliconKernel {
                detail: format!(
                    "target_arch {:?} != required {REQUIRED_SM_ARCH:?}",
                    self.target_arch
                ),
            });
        }
        if self.engram_verified_pairs != REQUIRED_ENGRAM_VERIFIED_PAIRS {
            return Err(ModelPromotionRejectionReason::EngramCoverageIncomplete {
                observed_pairs: self.engram_verified_pairs,
                required_pairs: REQUIRED_ENGRAM_VERIFIED_PAIRS,
                bit_differences: 0,
            });
        }
        for (field, digest) in [
            (
                "lockbox_consumed_tombstone_blake3",
                self.lockbox_consumed_tombstone_blake3.as_str(),
            ),
            ("parent_theta_blake3", self.parent_theta_blake3.as_str()),
            (
                "candidate_theta_blake3",
                self.candidate_theta_blake3.as_str(),
            ),
            (
                "delta_composition_blake3",
                self.delta_composition_blake3.as_str(),
            ),
            (
                "theta_lineage_receipt_blake3",
                self.theta_lineage_receipt_blake3.as_str(),
            ),
            (
                "silicon_manifest_blake3",
                self.silicon_manifest_blake3.as_str(),
            ),
            (
                "prereg_manifest_digest_hex64",
                self.prereg_manifest_digest_hex64.as_str(),
            ),
            (
                "compiled_skill_manifest_digest_hex64",
                self.compiled_skill_manifest_digest_hex64.as_str(),
            ),
            (
                "rsi_gate_receipt_digest_hex64",
                self.rsi_gate_receipt_digest_hex64.as_str(),
            ),
            ("receipt_digest_blake3", self.receipt_digest_blake3.as_str()),
        ] {
            if !kiln_types::is_hex64(digest) {
                return Err(ModelPromotionRejectionReason::InvalidInput {
                    field: field.to_string(),
                    detail: "expected canonical 64-char lowercase hex digest".to_string(),
                });
            }
        }
        let expected = self.compute_digest();
        if self.receipt_digest_blake3 != expected {
            return Err(ModelPromotionRejectionReason::DigestMismatch {
                field: "receipt_digest_blake3".to_string(),
                expected,
                found: self.receipt_digest_blake3.clone(),
            });
        }
        Ok(())
    }
}

/// Fail-closed Kiln Wave 14 model-promotion decision.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum ModelPromotionGateDecision {
    /// All four Wave 14 arms verified cleanly; promotion granted with a sealed receipt.
    Promoted {
        schema: String,
        receipt: Box<ModelPromotionReceiptV1>,
    },
    /// Candidate blocked fail-closed with all detected violations recorded.
    BlockedFailClosed {
        schema: String,
        reasons: Vec<ModelPromotionRejectionReason>,
    },
}

impl ModelPromotionGateDecision {
    /// Returns `true` iff promotion was granted.
    #[must_use]
    pub const fn is_promoted(&self) -> bool {
        matches!(self, Self::Promoted { .. })
    }
}

/// Evaluate all Wave 14 Silicon-to-RSI model-promotion gates fail-closed.
///
/// Checks:
/// - `LOCKBOX_SINGLE_USE=UNCONSUMED_VERIFIED` (failing closed on `E_LOCKBOX_REPLAY_REFUSED`,
///   `ReplayRefused`, or prior consumption tombstone)
/// - `theta_lineage_screen --verify-lineage`, `PhysicalHardware` RoCEv2 Pareto,
///   `--verify-live-serve` + negative control, and untampered lineage receipt digest
/// - `sm_121a` MXFP8 small-M CUDA-graph receipt, exhaustive 65,536-pair bit-exact Engram
///   receipt (`verified_pairs == 65_536` and `bit_differences == 0`), and `vein_mir`/`vein_equiv`
/// - Preregistered & frozen RSI campaign, compiled-skill manifest digest, and OOD shrinkage
#[must_use]
pub fn evaluate_model_promotion_gate(
    input: &ModelPromotionGateInput,
) -> ModelPromotionGateDecision {
    let mut reasons = Vec::new();

    for (field, value) in [
        ("promotion_id", input.promotion_id.as_str()),
        ("candidate_id", input.candidate_id.as_str()),
        ("repository", input.repository.as_str()),
        ("commit_sha", input.commit_sha.as_str()),
        ("target_branch", input.target_branch.as_str()),
        ("lockbox.suite_id", input.lockbox.suite_id.as_str()),
        (
            "lockbox.lockbox_token_id",
            input.lockbox.lockbox_token_id.as_str(),
        ),
        (
            "rsi_governance.campaign_id",
            input.rsi_governance.campaign_id.as_str(),
        ),
    ] {
        if !is_valid_bounded_text(value) {
            reasons.push(ModelPromotionRejectionReason::InvalidInput {
                field: field.to_string(),
                detail: "must be non-empty bounded printable text".to_string(),
            });
        }
    }

    for (field, digest) in [
        (
            "lockbox.lockbox_digest_blake3",
            input.lockbox.lockbox_digest_blake3.as_str(),
        ),
        (
            "theta_lineage.parent_theta_blake3",
            input.theta_lineage.parent_theta_blake3.as_str(),
        ),
        (
            "theta_lineage.candidate_theta_blake3",
            input.theta_lineage.candidate_theta_blake3.as_str(),
        ),
        (
            "theta_lineage.delta_composition_blake3",
            input.theta_lineage.delta_composition_blake3.as_str(),
        ),
        (
            "theta_lineage.rocev2_pareto_digest_blake3",
            input.theta_lineage.rocev2_pareto_digest_blake3.as_str(),
        ),
        (
            "theta_lineage.lineage_receipt_blake3",
            input.theta_lineage.lineage_receipt_blake3.as_str(),
        ),
        (
            "silicon_qual.mxfp8_receipt_blake3",
            input.silicon_qual.mxfp8_receipt_blake3.as_str(),
        ),
        (
            "silicon_qual.engram_receipt_blake3",
            input.silicon_qual.engram_receipt_blake3.as_str(),
        ),
        (
            "silicon_qual.silicon_manifest_blake3",
            input.silicon_qual.silicon_manifest_blake3.as_str(),
        ),
        (
            "rsi_governance.prereg_manifest_digest_hex64",
            input.rsi_governance.prereg_manifest_digest_hex64.as_str(),
        ),
        (
            "rsi_governance.compiled_skill_manifest_digest_hex64",
            input
                .rsi_governance
                .compiled_skill_manifest_digest_hex64
                .as_str(),
        ),
        (
            "rsi_governance.rsi_gate_receipt_digest_hex64",
            input.rsi_governance.rsi_gate_receipt_digest_hex64.as_str(),
        ),
    ] {
        if !kiln_types::is_hex64(digest) {
            reasons.push(ModelPromotionRejectionReason::InvalidInput {
                field: field.to_string(),
                detail: "expected canonical 64-char lowercase hex digest".to_string(),
            });
        }
    }

    // 1. Environment-Lab single-use blind lockbox gate (`E_LOCKBOX_REPLAY_REFUSED`).
    if input.lockbox.prior_consumption_tombstone_blake3.is_some() {
        reasons.push(ModelPromotionRejectionReason::LockboxReplayRefused {
            error_code: E_LOCKBOX_REPLAY_REFUSED.to_string(),
            suite_id: input.lockbox.suite_id.clone(),
            token_id: input.lockbox.lockbox_token_id.clone(),
            detail: "lockbox already carries a prior consumption tombstone".to_string(),
        });
    } else if input.lockbox.error_code.as_deref() == Some(E_LOCKBOX_REPLAY_REFUSED)
        || input.lockbox.status == LockboxSingleUseStatus::ReplayRefused
        || input.lockbox.lattice_token.trim() == LOCKBOX_SINGLE_USE_REPLAY_REFUSED_TOKEN
    {
        reasons.push(ModelPromotionRejectionReason::LockboxReplayRefused {
            error_code: E_LOCKBOX_REPLAY_REFUSED.to_string(),
            suite_id: input.lockbox.suite_id.clone(),
            token_id: input.lockbox.lockbox_token_id.clone(),
            detail: format!(
                "status={:?} lattice_token={:?} error_code={:?}",
                input.lockbox.status, input.lockbox.lattice_token, input.lockbox.error_code
            ),
        });
    } else if let Some(code) = &input.lockbox.error_code {
        reasons.push(ModelPromotionRejectionReason::InvalidInput {
            field: "lockbox.error_code".to_string(),
            detail: format!("unexpected lockbox error_code {code:?}"),
        });
    } else if input.lockbox.lattice_token.trim() != LOCKBOX_SINGLE_USE_UNCONSUMED_TOKEN {
        reasons.push(ModelPromotionRejectionReason::InvalidInput {
            field: "lockbox.lattice_token".to_string(),
            detail: format!(
                "expected {LOCKBOX_SINGLE_USE_UNCONSUMED_TOKEN:?}, got {:?}",
                input.lockbox.lattice_token
            ),
        });
    }

    // 2. Inference-Lab `theta_lineage_screen --verify-lineage`, RoCEv2 Pareto & `--verify-live-serve`.
    if !input.theta_lineage.verify_lineage_passed {
        reasons.push(ModelPromotionRejectionReason::ThetaLineageRejected {
            detail: "theta_lineage_screen --verify-lineage failed".to_string(),
        });
    }
    if input.theta_lineage.parent_theta_blake3 == input.theta_lineage.candidate_theta_blake3 {
        reasons.push(ModelPromotionRejectionReason::ThetaLineageRejected {
            detail: "candidate_theta_blake3 must advance from parent_theta_blake3".to_string(),
        });
    }
    let expected_lineage_digest = input.theta_lineage.compute_digest();
    if input.theta_lineage.lineage_receipt_blake3 != expected_lineage_digest {
        reasons.push(ModelPromotionRejectionReason::DigestMismatch {
            field: "theta_lineage.lineage_receipt_blake3".to_string(),
            expected: expected_lineage_digest,
            found: input.theta_lineage.lineage_receipt_blake3.clone(),
        });
    }
    if input.theta_lineage.rocev2_hardware_class != REQUIRED_ROCEV2_HARDWARE_CLASS
        || !input.theta_lineage.rocev2_pareto_passed
    {
        reasons.push(ModelPromotionRejectionReason::Rocev2OrLiveServeRejected {
            detail: format!(
                "rocev2_hardware_class={:?} (required {REQUIRED_ROCEV2_HARDWARE_CLASS:?}), pareto_passed={}",
                input.theta_lineage.rocev2_hardware_class, input.theta_lineage.rocev2_pareto_passed
            ),
        });
    }
    if !input.theta_lineage.verify_live_serve_passed
        || !input.theta_lineage.live_serve_negative_control_passed
    {
        reasons.push(ModelPromotionRejectionReason::Rocev2OrLiveServeRejected {
            detail: format!(
                "verify_live_serve_passed={}, negative_control_passed={}",
                input.theta_lineage.verify_live_serve_passed,
                input.theta_lineage.live_serve_negative_control_passed
            ),
        });
    }

    // 3. Compiler-Lab `sm_121a` MXFP8 small-M CUDA-graph + 65,536-pair Engram + MIR-to-Lean.
    if input.silicon_qual.target_arch != REQUIRED_SM_ARCH {
        reasons.push(ModelPromotionRejectionReason::UnqualifiedSiliconKernel {
            detail: format!(
                "target_arch {:?} != required {REQUIRED_SM_ARCH:?}",
                input.silicon_qual.target_arch
            ),
        });
    }
    if !input.silicon_qual.mxfp8_small_m_passed || !input.silicon_qual.mxfp8_cuda_graph_verified {
        reasons.push(ModelPromotionRejectionReason::UnqualifiedSiliconKernel {
            detail: format!(
                "MXFP8 small-M gate failed (passed={}, cuda_graph_verified={})",
                input.silicon_qual.mxfp8_small_m_passed,
                input.silicon_qual.mxfp8_cuda_graph_verified
            ),
        });
    }
    if input.silicon_qual.engram_verified_pairs != REQUIRED_ENGRAM_VERIFIED_PAIRS
        || input.silicon_qual.engram_bit_differences != 0
        || !input.silicon_qual.engram_passed
    {
        reasons.push(ModelPromotionRejectionReason::EngramCoverageIncomplete {
            observed_pairs: input.silicon_qual.engram_verified_pairs,
            required_pairs: REQUIRED_ENGRAM_VERIFIED_PAIRS,
            bit_differences: input.silicon_qual.engram_bit_differences,
        });
    }
    if !input.silicon_qual.vein_mir_lean_passed {
        reasons.push(ModelPromotionRejectionReason::UnqualifiedSiliconKernel {
            detail: "vein_mir / vein_equiv Lean qualification did not pass".to_string(),
        });
    }

    // 4. RSI-Lab preregistration freeze & OOD shrinkage checks.
    if !input.rsi_governance.preregistered_and_frozen {
        reasons.push(ModelPromotionRejectionReason::RsiGovernanceOrOodRejected {
            detail: format!(
                "campaign {:?} is not preregistered and frozen prior to Stage-B",
                input.rsi_governance.campaign_id
            ),
        });
    }
    if input.rsi_governance.max_ood_loss_delta_milli < 0 {
        reasons.push(ModelPromotionRejectionReason::InvalidInput {
            field: "rsi_governance.max_ood_loss_delta_milli".to_string(),
            detail: "must be >= 0".to_string(),
        });
    }
    if !input.rsi_governance.ood_shrinkage_passed
        || input.rsi_governance.ood_loss_delta_milli > input.rsi_governance.max_ood_loss_delta_milli
    {
        reasons.push(ModelPromotionRejectionReason::RsiGovernanceOrOodRejected {
            detail: format!(
                "OOD shrinkage rejected (passed={}, loss_delta_milli={} > max={})",
                input.rsi_governance.ood_shrinkage_passed,
                input.rsi_governance.ood_loss_delta_milli,
                input.rsi_governance.max_ood_loss_delta_milli
            ),
        });
    }

    if !reasons.is_empty() {
        return ModelPromotionGateDecision::BlockedFailClosed {
            schema: MODEL_PROMOTION_GATE_SCHEMA_V1.to_string(),
            reasons,
        };
    }

    let tombstone = ModelPromotionReceiptV1::compute_lockbox_tombstone(
        &input.promotion_id,
        &input.theta_lineage.candidate_theta_blake3,
        &input.lockbox,
    );
    let mut receipt = ModelPromotionReceiptV1 {
        schema: MODEL_PROMOTION_RECEIPT_SCHEMA_V1.to_string(),
        promotion_id: input.promotion_id.clone(),
        candidate_id: input.candidate_id.clone(),
        repository: input.repository.clone(),
        commit_sha: input.commit_sha.clone(),
        target_branch: input.target_branch.clone(),
        lockbox_suite_id: input.lockbox.suite_id.clone(),
        lockbox_token_id: input.lockbox.lockbox_token_id.clone(),
        lockbox_single_use_token: LOCKBOX_SINGLE_USE_UNCONSUMED_TOKEN.to_string(),
        lockbox_consumed_tombstone_blake3: tombstone,
        parent_theta_blake3: input.theta_lineage.parent_theta_blake3.clone(),
        candidate_theta_blake3: input.theta_lineage.candidate_theta_blake3.clone(),
        delta_composition_blake3: input.theta_lineage.delta_composition_blake3.clone(),
        theta_lineage_receipt_blake3: input.theta_lineage.lineage_receipt_blake3.clone(),
        target_arch: input.silicon_qual.target_arch.clone(),
        engram_verified_pairs: input.silicon_qual.engram_verified_pairs,
        silicon_manifest_blake3: input.silicon_qual.silicon_manifest_blake3.clone(),
        campaign_id: input.rsi_governance.campaign_id.clone(),
        prereg_manifest_digest_hex64: input.rsi_governance.prereg_manifest_digest_hex64.clone(),
        compiled_skill_manifest_digest_hex64: input
            .rsi_governance
            .compiled_skill_manifest_digest_hex64
            .clone(),
        rsi_gate_receipt_digest_hex64: input.rsi_governance.rsi_gate_receipt_digest_hex64.clone(),
        receipt_digest_blake3: String::new(),
    };
    receipt.receipt_digest_blake3 = receipt.compute_digest();

    ModelPromotionGateDecision::Promoted {
        schema: MODEL_PROMOTION_GATE_SCHEMA_V1.to_string(),
        receipt: Box::new(receipt),
    }
}

/// Evaluate the Wave 14 model-promotion gate against a stateful consumed-lockbox ledger,
/// burning the lockbox token on promotion and failing closed with `E_LOCKBOX_REPLAY_REFUSED`
/// on any subsequent reuse of the same `(suite_id, lockbox_token_id)`.
#[must_use]
pub fn evaluate_model_promotion_gate_with_ledger(
    input: &ModelPromotionGateInput,
    consumed_lockboxes: &mut BTreeSet<String>,
) -> ModelPromotionGateDecision {
    let ledger_key = format!(
        "{}:{}",
        input.lockbox.suite_id, input.lockbox.lockbox_token_id
    );
    if consumed_lockboxes.contains(&ledger_key) {
        return ModelPromotionGateDecision::BlockedFailClosed {
            schema: MODEL_PROMOTION_GATE_SCHEMA_V1.to_string(),
            reasons: vec![ModelPromotionRejectionReason::LockboxReplayRefused {
                error_code: E_LOCKBOX_REPLAY_REFUSED.to_string(),
                suite_id: input.lockbox.suite_id.clone(),
                token_id: input.lockbox.lockbox_token_id.clone(),
                detail: "lockbox token already consumed in Kiln promotion ledger".to_string(),
            }],
        };
    }

    let decision = evaluate_model_promotion_gate(input);
    if decision.is_promoted() {
        consumed_lockboxes.insert(ledger_key);
    }
    decision
}

/// Verify a sealed [`ModelPromotionReceiptV1`] before release publication.
///
/// # Errors
/// Returns [`ModelPromotionRejectionReason`] if any invariant or BLAKE3 digest fails.
pub fn verify_model_promotion_receipt(
    receipt: &ModelPromotionReceiptV1,
) -> Result<(), ModelPromotionRejectionReason> {
    receipt.verify()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex64(ch: char) -> String {
        std::iter::repeat_n(ch, 64).collect()
    }

    fn clean_gate_input() -> ModelPromotionGateInput {
        let mut theta_lineage = ThetaLineageGateEvidence {
            parent_theta_blake3: hex64('1'),
            candidate_theta_blake3: hex64('2'),
            delta_composition_blake3: hex64('3'),
            verify_lineage_passed: true,
            rocev2_hardware_class: REQUIRED_ROCEV2_HARDWARE_CLASS.to_string(),
            rocev2_pareto_digest_blake3: hex64('4'),
            rocev2_pareto_passed: true,
            verify_live_serve_passed: true,
            live_serve_negative_control_passed: true,
            lineage_receipt_blake3: String::new(),
        };
        theta_lineage.lineage_receipt_blake3 = theta_lineage.compute_digest();

        ModelPromotionGateInput {
            promotion_id: "promo-wave14-001".to_string(),
            candidate_id: "qwen4-rsi-v11-cand-01".to_string(),
            repository: "OnixResearch/rsi-lab".to_string(),
            commit_sha: GitRevision::parse("f695930b12345678")
                .unwrap_or_else(|err| unreachable!("{err}")),
            target_branch: "main".to_string(),
            lockbox: LockboxGateEvidence {
                suite_id: "python-algo-t4".to_string(),
                lockbox_token_id: "t4-blind-2026-12-16-001".to_string(),
                status: LockboxSingleUseStatus::UnconsumedVerified,
                lattice_token: LOCKBOX_SINGLE_USE_UNCONSUMED_TOKEN.to_string(),
                error_code: None,
                lockbox_digest_blake3: hex64('5'),
                prior_consumption_tombstone_blake3: None,
            },
            theta_lineage,
            silicon_qual: Sm121aKernelQualificationEvidence {
                target_arch: REQUIRED_SM_ARCH.to_string(),
                mxfp8_small_m_passed: true,
                mxfp8_cuda_graph_verified: true,
                mxfp8_receipt_blake3: hex64('6'),
                engram_verified_pairs: REQUIRED_ENGRAM_VERIFIED_PAIRS,
                engram_bit_differences: 0,
                engram_passed: true,
                engram_receipt_blake3: hex64('7'),
                vein_mir_lean_passed: true,
                silicon_manifest_blake3: hex64('8'),
            },
            rsi_governance: RsiGovernanceOodEvidence {
                campaign_id: "Qwen4-RoutedSkill-RSI-v11".to_string(),
                prereg_manifest_digest_hex64: hex64('9'),
                preregistered_and_frozen: true,
                compiled_skill_manifest_digest_hex64: hex64('a'),
                ood_shrinkage_passed: true,
                ood_loss_delta_milli: -12,
                max_ood_loss_delta_milli: 10,
                rsi_gate_receipt_digest_hex64: hex64('b'),
            },
        }
    }

    #[test]
    fn clean_wave14_input_promotes_verifies_and_burns_lockbox_token() -> Result<(), String> {
        let input = clean_gate_input();
        let mut ledger = BTreeSet::new();

        let decision = evaluate_model_promotion_gate_with_ledger(&input, &mut ledger);
        assert!(decision.is_promoted());
        let receipt = match decision {
            ModelPromotionGateDecision::Promoted { receipt, .. } => *receipt,
            ModelPromotionGateDecision::BlockedFailClosed { reasons, .. } => {
                return Err(format!("expected promotion, got blocked: {reasons:?}"));
            }
        };

        assert_eq!(receipt.schema, MODEL_PROMOTION_RECEIPT_SCHEMA_V1);
        assert_eq!(
            receipt.lockbox_single_use_token,
            LOCKBOX_SINGLE_USE_UNCONSUMED_TOKEN
        );
        assert_eq!(receipt.target_arch, REQUIRED_SM_ARCH);
        assert_eq!(
            receipt.engram_verified_pairs,
            REQUIRED_ENGRAM_VERIFIED_PAIRS
        );
        verify_model_promotion_receipt(&receipt).map_err(|e| e.to_string())?;

        // Tampering with the sealed receipt fails closed.
        let mut tampered = receipt;
        tampered.engram_verified_pairs = 65_535;
        assert!(verify_model_promotion_receipt(&tampered).is_err());

        // Second promotion using the same single-use lockbox fails closed with E_LOCKBOX_REPLAY_REFUSED.
        let replay = evaluate_model_promotion_gate_with_ledger(&input, &mut ledger);
        assert!(!replay.is_promoted());
        match replay {
            ModelPromotionGateDecision::BlockedFailClosed { reasons, .. } => {
                assert!(reasons.iter().any(|r| matches!(
                    r,
                    ModelPromotionRejectionReason::LockboxReplayRefused { error_code, .. }
                        if error_code == E_LOCKBOX_REPLAY_REFUSED
                )));
            }
            ModelPromotionGateDecision::Promoted { .. } => {
                return Err("lockbox replay must be refused".to_string());
            }
        }
        Ok(())
    }

    #[test]
    fn replay_refused_and_lineage_tampering_block_fail_closed() {
        // 1. E_LOCKBOX_REPLAY_REFUSED status/error code
        let mut replay = clean_gate_input();
        replay.lockbox.status = LockboxSingleUseStatus::ReplayRefused;
        replay.lockbox.lattice_token = LOCKBOX_SINGLE_USE_REPLAY_REFUSED_TOKEN.to_string();
        replay.lockbox.error_code = Some(E_LOCKBOX_REPLAY_REFUSED.to_string());
        let replay_decision = evaluate_model_promotion_gate(&replay);
        assert!(!replay_decision.is_promoted());
        if let ModelPromotionGateDecision::BlockedFailClosed { reasons, .. } = replay_decision {
            assert!(reasons.iter().any(|r| matches!(
                r,
                ModelPromotionRejectionReason::LockboxReplayRefused { error_code, .. }
                    if error_code == E_LOCKBOX_REPLAY_REFUSED
            )));
        }

        // 2. Lineage tampering (mutating candidate_theta_blake3 without resealing receipt)
        let mut tampered_lineage = clean_gate_input();
        tampered_lineage.theta_lineage.candidate_theta_blake3 = hex64('f');
        let lineage_decision = evaluate_model_promotion_gate(&tampered_lineage);
        assert!(!lineage_decision.is_promoted());
        if let ModelPromotionGateDecision::BlockedFailClosed { reasons, .. } = lineage_decision {
            assert!(reasons.iter().any(|r| matches!(
                r,
                ModelPromotionRejectionReason::DigestMismatch { field, .. }
                    if field == "theta_lineage.lineage_receipt_blake3"
            )));
        }
    }

    #[test]
    fn unqualified_sm121a_engram_and_ood_or_unpreregistered_block_fail_closed() {
        // 1. Wrong GPU arch & incomplete Engram pairs
        let mut bad_silicon = clean_gate_input();
        bad_silicon.silicon_qual.target_arch = "sm_90".to_string();
        bad_silicon.silicon_qual.engram_verified_pairs = 65_535;
        let silicon_decision = evaluate_model_promotion_gate(&bad_silicon);
        assert!(!silicon_decision.is_promoted());
        if let ModelPromotionGateDecision::BlockedFailClosed { reasons, .. } = silicon_decision {
            assert!(reasons.iter().any(|r| matches!(
                r,
                ModelPromotionRejectionReason::UnqualifiedSiliconKernel { .. }
            )));
            assert!(reasons.iter().any(|r| matches!(
                r,
                ModelPromotionRejectionReason::EngramCoverageIncomplete {
                    observed_pairs: 65_535,
                    required_pairs: 65_536,
                    ..
                }
            )));
        }

        // 2. Unpreregistered & OOD-degraded candidate
        let mut bad_rsi = clean_gate_input();
        bad_rsi.rsi_governance.preregistered_and_frozen = false;
        bad_rsi.rsi_governance.ood_shrinkage_passed = false;
        bad_rsi.rsi_governance.ood_loss_delta_milli = 50;
        let rsi_decision = evaluate_model_promotion_gate(&bad_rsi);
        assert!(!rsi_decision.is_promoted());
        if let ModelPromotionGateDecision::BlockedFailClosed { reasons, .. } = rsi_decision {
            assert!(reasons.iter().any(|r| matches!(
                r,
                ModelPromotionRejectionReason::RsiGovernanceOrOodRejected { .. }
            )));
        }
    }
}
