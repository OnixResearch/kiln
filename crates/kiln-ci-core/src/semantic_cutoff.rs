//! Pure `#![no_std]` + `alloc` Wave 11 proof-carrying semantic early-cutoff
//! gate (`semantic-cutoff-cert-v1` + `SEMANTIC_CUTOFF_PROOF=PASS`) for Kiln
//! merge-train early-cutoff bypasses.
//!
//! Enforces fail-closed rejection on:
//! - tampered `cert_digest` or non-canonical BLAKE3 digests,
//! - `SEMANTIC_CUTOFF_PROOF=FAIL` or mismatched status lines,
//! - unproved rewrite rules (`E_RECIPE_UNPROVED_RULE`),
//! - constant-time (CT) separation gate violations (`E_CT_GATE_VIOLATION`),
//! - Vermilion zero-Z3 Lean 4 axiom ceiling breaches outside
//!   `{propext, Classical.choice, Quot.sound}` (`E_VERMILION_AXIOM_CEILING`),
//! - missing or failed pre-cutoff Octet drift gate receipts
//!   (`E_OCTET_DIFF_GATE_FAILED`), and
//! - cross-tree certificate replay (`candidate_tree_id != expected_tree_id`).

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

use kiln_types::{CandidateId, push_framed_bytes};
use serde::{Deserialize, Serialize};

use crate::replay_train::{
    BLAKE3_HEX_LEN, MAX_DIAGNOSTIC_BYTES, ReplayTrainState, is_canonical_blake3_hex,
};

/// Canonical schema version for Wave 11 semantic early-cutoff certificates.
pub const SEMANTIC_CUTOFF_CERT_SCHEMA_V1: &str = "semantic-cutoff-cert-v1";
/// Domain tag separating `SemanticCutoffCertV1::cert_digest` BLAKE3 computations.
pub const SEMANTIC_CUTOFF_CERT_DIGEST_DOMAIN_V1: &str = "kiln.ci.semantic-cutoff-cert.v1";
/// Domain tag separating merge-train early-cutoff bypass receipt BLAKE3 digests.
pub const SEMANTIC_CUTOFF_BYPASS_RECEIPT_DOMAIN_V1: &str = "kiln.ci.semantic-cutoff-bypass.v1";

/// Machine-readable status line emitted when all Wave 11 proof gates pass.
pub const SEMANTIC_CUTOFF_PROOF_PASS: &str = "SEMANTIC_CUTOFF_PROOF=PASS";
/// Machine-readable status line emitted when any Wave 11 proof gate fails closed.
pub const SEMANTIC_CUTOFF_PROOF_FAIL: &str = "SEMANTIC_CUTOFF_PROOF=FAIL";

/// Closed zero-Z3 Lean 4 axiom ceiling enforced on all Vermilion and Noble proofs.
pub const VERMILION_ALLOWED_AXIOMS: &[&str] = &["propext", "Classical.choice", "Quot.sound"];

/// Denial code: rewrite trace references an unproved or unauthorized rule hash.
pub const E_RECIPE_UNPROVED_RULE: &str = "E_RECIPE_UNPROVED_RULE";
/// Denial code: constant-time separation gate (`checkProgramCT_sound`) failed.
pub const E_CT_GATE_VIOLATION: &str = "E_CT_GATE_VIOLATION";
/// Denial code: Lean 4 proof breached the zero-Z3 axiom ceiling.
pub const E_VERMILION_AXIOM_CEILING: &str = "E_VERMILION_AXIOM_CEILING";
/// Denial code: pre-cutoff Octet drift gate missing or failed.
pub const E_OCTET_DIFF_GATE_FAILED: &str = "E_OCTET_DIFF_GATE_FAILED";
/// Denial code: certificate digest tampering detected.
pub const E_CERT_DIGEST_TAMPERED: &str = "E_CERT_DIGEST_TAMPERED";
/// Denial code: certificate metadata, schema, tree binding, or status failed validation.
pub const E_CERT_REJECTED: &str = "E_CERT_REJECTED";

/// Hard upper bound on rewrite rule hashes in a single certificate.
pub const MAX_RULE_HASHES: usize = 128;
/// Hard upper bound on observed Lean 4 axioms recorded in a single certificate.
pub const MAX_OBSERVED_AXIOMS: usize = 64;
/// Hard upper bound on constant-time violation records in a single certificate.
pub const MAX_CT_VIOLATIONS: usize = 64;
/// Hard upper bound on failure codes carried by a single certificate.
pub const MAX_FAILURE_CODES: usize = 64;

/// Binary proof-gate status carried by `semantic-cutoff-cert-v1`.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum SemanticCutoffProofStatus {
    Pass,
    Fail,
}

impl SemanticCutoffProofStatus {
    /// Short uppercase token (`"PASS"` or `"FAIL"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pass => "PASS",
            Self::Fail => "FAIL",
        }
    }

    /// Canonical Wave 11 status line (`"SEMANTIC_CUTOFF_PROOF=PASS"` or `"SEMANTIC_CUTOFF_PROOF=FAIL"`).
    #[must_use]
    pub const fn status_line(self) -> &'static str {
        match self {
            Self::Pass => SEMANTIC_CUTOFF_PROOF_PASS,
            Self::Fail => SEMANTIC_CUTOFF_PROOF_FAIL,
        }
    }
}

/// 4-layer semantic early-cutoff layer classification mirrored from Noble & Kamacite.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SemanticCutoffLayer {
    /// Alpha-identical `.nssa` SSA, contract, and ABI: skip all downstream stages.
    AstAlphaIdenticalSkipAll { canonical_ssa_blake3: String },
    /// Proved rewrite trace preserving `contract_id` and `abi_id`: reuse callers & CAS root.
    ContractPreservedReuseCallers { contract_id: String, abi_id: String },
    /// Portable `contract_id` preserved across an `abi_id` change: re-verify target ABI.
    ContractPreservedNewAbi {
        contract_id: String,
        old_abi_id: String,
        new_abi_id: String,
    },
    /// `contract_id` changed: full merge-train verification required.
    FullReverifyRequired { reason: String },
}

/// Constant-time (CT) separation gate violation witness from `NobleRewriteTraceSem`.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CtViolationRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule_hash: Option<String>,
    pub leak_kind: String,
    pub witness_summary: String,
}

/// Named parameters for issuing a sealed [`SemanticCutoffCertV1`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SemanticCutoffCertParams {
    pub status: SemanticCutoffProofStatus,
    pub candidate_tree_id: String,
    pub recipe_blake3: String,
    pub parent_canonical_ssa_blake3: String,
    pub expected_canonical_ssa_blake3: String,
    pub cutoff_layer: SemanticCutoffLayer,
    pub mantle_cas_output_root: Option<String>,
    pub rule_hashes: Vec<String>,
    pub proved_rule_hashes: Vec<String>,
    pub ct_gate_passed: bool,
    pub ct_violations: Vec<CtViolationRecord>,
    pub vermilion_axiom_ceiling_passed: bool,
    pub vermilion_obligation_count: u64,
    pub vermilion_axioms_observed: Vec<String>,
    pub octet_diff_gate_passed: bool,
    pub octet_diff_gate_blake3: Option<String>,
    pub failure_codes: Vec<String>,
}

/// Canonical `#![no_std]` `semantic-cutoff-cert-v1` artifact consumed by Kiln's
/// merge-train early-cutoff bypass evaluator.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SemanticCutoffCertV1 {
    pub schema_version: String,
    pub status: SemanticCutoffProofStatus,
    pub status_line: String,
    pub candidate_tree_id: String,
    pub recipe_blake3: String,
    pub parent_canonical_ssa_blake3: String,
    pub expected_canonical_ssa_blake3: String,
    pub cutoff_layer: SemanticCutoffLayer,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mantle_cas_output_root: Option<String>,
    #[serde(default)]
    pub rule_hashes: Vec<String>,
    #[serde(default)]
    pub proved_rule_hashes: Vec<String>,
    pub ct_gate_passed: bool,
    #[serde(default)]
    pub ct_violations: Vec<CtViolationRecord>,
    pub vermilion_axiom_ceiling_passed: bool,
    pub vermilion_obligation_count: u64,
    #[serde(default)]
    pub vermilion_axioms_observed: Vec<String>,
    pub octet_diff_gate_passed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub octet_diff_gate_blake3: Option<String>,
    #[serde(default)]
    pub failure_codes: Vec<String>,
    pub cert_digest: String,
}

impl SemanticCutoffCertV1 {
    /// Construct and seal a canonical `semantic-cutoff-cert-v1` with its computed
    /// domain-separated BLAKE3 `cert_digest`.
    pub fn issue(params: SemanticCutoffCertParams) -> Result<Self, SemanticCutoffRejectReason> {
        let mut cert = Self {
            schema_version: SEMANTIC_CUTOFF_CERT_SCHEMA_V1.to_string(),
            status: params.status,
            status_line: params.status.status_line().to_string(),
            candidate_tree_id: params.candidate_tree_id,
            recipe_blake3: params.recipe_blake3,
            parent_canonical_ssa_blake3: params.parent_canonical_ssa_blake3,
            expected_canonical_ssa_blake3: params.expected_canonical_ssa_blake3,
            cutoff_layer: params.cutoff_layer,
            mantle_cas_output_root: params.mantle_cas_output_root,
            rule_hashes: params.rule_hashes,
            proved_rule_hashes: params.proved_rule_hashes,
            ct_gate_passed: params.ct_gate_passed,
            ct_violations: params.ct_violations,
            vermilion_axiom_ceiling_passed: params.vermilion_axiom_ceiling_passed,
            vermilion_obligation_count: params.vermilion_obligation_count,
            vermilion_axioms_observed: params.vermilion_axioms_observed,
            octet_diff_gate_passed: params.octet_diff_gate_passed,
            octet_diff_gate_blake3: params.octet_diff_gate_blake3,
            failure_codes: params.failure_codes,
            cert_digest: String::new(),
        };
        cert.cert_digest = cert.compute_cert_digest()?;
        Ok(cert)
    }

    /// Deterministically compute the domain-separated BLAKE3 digest covering
    /// EVERY field of this certificate (exhaustive destructuring, no field omitted).
    pub fn compute_cert_digest(&self) -> Result<String, SemanticCutoffRejectReason> {
        let Self {
            schema_version,
            status,
            status_line,
            candidate_tree_id,
            recipe_blake3,
            parent_canonical_ssa_blake3,
            expected_canonical_ssa_blake3,
            cutoff_layer,
            mantle_cas_output_root,
            rule_hashes,
            proved_rule_hashes,
            ct_gate_passed,
            ct_violations,
            vermilion_axiom_ceiling_passed,
            vermilion_obligation_count,
            vermilion_axioms_observed,
            octet_diff_gate_passed,
            octet_diff_gate_blake3,
            failure_codes,
            cert_digest: _,
        } = self;

        let mut framed = Vec::new();
        push_field(
            &mut framed,
            SEMANTIC_CUTOFF_CERT_DIGEST_DOMAIN_V1.as_bytes(),
            "domain",
        )?;
        push_field(&mut framed, schema_version.as_bytes(), "schema_version")?;
        push_field(&mut framed, status.as_str().as_bytes(), "status")?;
        push_field(&mut framed, status_line.as_bytes(), "status_line")?;
        push_field(
            &mut framed,
            candidate_tree_id.as_bytes(),
            "candidate_tree_id",
        )?;
        push_field(&mut framed, recipe_blake3.as_bytes(), "recipe_blake3")?;
        push_field(
            &mut framed,
            parent_canonical_ssa_blake3.as_bytes(),
            "parent_canonical_ssa_blake3",
        )?;
        push_field(
            &mut framed,
            expected_canonical_ssa_blake3.as_bytes(),
            "expected_canonical_ssa_blake3",
        )?;
        encode_cutoff_layer(&mut framed, cutoff_layer)?;
        push_opt_str(
            &mut framed,
            mantle_cas_output_root.as_deref(),
            "mantle_cas_output_root",
        )?;
        push_str_slice(&mut framed, rule_hashes, "rule_hashes")?;
        push_str_slice(&mut framed, proved_rule_hashes, "proved_rule_hashes")?;
        push_field(&mut framed, &[u8::from(*ct_gate_passed)], "ct_gate_passed")?;
        let ct_len = u32::try_from(ct_violations.len())
            .map_err(|_| SemanticCutoffRejectReason::EncodingFailed)?;
        push_field(&mut framed, &ct_len.to_be_bytes(), "ct_violations_len")?;
        for violation in ct_violations {
            push_opt_str(&mut framed, violation.rule_hash.as_deref(), "ct_rule_hash")?;
            push_field(&mut framed, violation.leak_kind.as_bytes(), "ct_leak_kind")?;
            push_field(
                &mut framed,
                violation.witness_summary.as_bytes(),
                "ct_witness_summary",
            )?;
        }
        push_field(
            &mut framed,
            &[u8::from(*vermilion_axiom_ceiling_passed)],
            "vermilion_axiom_ceiling_passed",
        )?;
        push_field(
            &mut framed,
            &vermilion_obligation_count.to_be_bytes(),
            "vermilion_obligation_count",
        )?;
        push_str_slice(
            &mut framed,
            vermilion_axioms_observed,
            "vermilion_axioms_observed",
        )?;
        push_field(
            &mut framed,
            &[u8::from(*octet_diff_gate_passed)],
            "octet_diff_gate_passed",
        )?;
        push_opt_str(
            &mut framed,
            octet_diff_gate_blake3.as_deref(),
            "octet_diff_gate_blake3",
        )?;
        push_str_slice(&mut framed, failure_codes, "failure_codes")?;

        Ok(blake3::hash(&framed).to_hex().to_string())
    }
}

/// Typed fail-closed rejection reason for [`evaluate_semantic_cutoff_bypass`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SemanticCutoffRejectReason {
    InvalidSchemaVersion {
        expected: String,
        actual: String,
    },
    InvalidDigest {
        field: String,
    },
    BoundExceeded {
        collection: String,
        count: usize,
        max: usize,
    },
    TamperedCertDigest {
        expected: String,
        actual: String,
    },
    StatusLineMismatch {
        expected: String,
        actual: String,
    },
    ProofStatusFailed {
        failure_codes: Vec<String>,
    },
    CandidateTreeMismatch {
        expected_tree_id: String,
        cert_tree_id: String,
    },
    UnprovedRewriteRule {
        code: String,
        rule_hash: String,
    },
    CtGateViolation {
        code: String,
        leak_kind: String,
        witness_summary: String,
    },
    AxiomCeilingBreach {
        code: String,
        forbidden_axioms: Vec<String>,
    },
    ZeroVermilionObligations,
    MissingOctetDiffGate,
    OctetDiffGateFailed,
    MissingMantleCasOutputRoot,
    SsaDigestMismatch {
        parent_ssa: String,
        expected_ssa: String,
        layer_ssa: String,
    },
    UnknownCandidate {
        candidate_id: CandidateId,
    },
    EncodingFailed,
}

impl SemanticCutoffRejectReason {
    /// Machine-readable denial code for this rejection reason.
    #[must_use]
    pub const fn error_code(&self) -> &'static str {
        match self {
            Self::UnprovedRewriteRule { .. } => E_RECIPE_UNPROVED_RULE,
            Self::CtGateViolation { .. } => E_CT_GATE_VIOLATION,
            Self::AxiomCeilingBreach { .. } | Self::ZeroVermilionObligations => {
                E_VERMILION_AXIOM_CEILING
            }
            Self::MissingOctetDiffGate | Self::OctetDiffGateFailed => E_OCTET_DIFF_GATE_FAILED,
            Self::TamperedCertDigest { .. } => E_CERT_DIGEST_TAMPERED,
            Self::InvalidSchemaVersion { .. }
            | Self::InvalidDigest { .. }
            | Self::BoundExceeded { .. }
            | Self::StatusLineMismatch { .. }
            | Self::ProofStatusFailed { .. }
            | Self::CandidateTreeMismatch { .. }
            | Self::MissingMantleCasOutputRoot
            | Self::SsaDigestMismatch { .. }
            | Self::UnknownCandidate { .. }
            | Self::EncodingFailed => E_CERT_REJECTED,
        }
    }
}

impl fmt::Display for SemanticCutoffRejectReason {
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
            Self::BoundExceeded {
                collection,
                count,
                max,
            } => write!(f, "{collection} length {count} exceeds bound {max}"),
            Self::TamperedCertDigest { expected, actual } => {
                write!(
                    f,
                    "tampered cert_digest: declared '{actual}', recomputed '{expected}'"
                )
            }
            Self::StatusLineMismatch { expected, actual } => {
                write!(f, "status_line '{actual}' disagrees with '{expected}'")
            }
            Self::ProofStatusFailed { failure_codes } => {
                write!(
                    f,
                    "semantic cutoff proof failed with codes: {}",
                    failure_codes.join(",")
                )
            }
            Self::CandidateTreeMismatch {
                expected_tree_id,
                cert_tree_id,
            } => write!(
                f,
                "certificate bound to tree '{cert_tree_id}' does not match candidate tree '{expected_tree_id}'"
            ),
            Self::UnprovedRewriteRule { code, rule_hash } => {
                write!(f, "{code}: unproved rewrite rule '{rule_hash}'")
            }
            Self::CtGateViolation {
                code,
                leak_kind,
                witness_summary,
            } => write!(f, "{code}: CT violation ({leak_kind}): {witness_summary}"),
            Self::AxiomCeilingBreach {
                code,
                forbidden_axioms,
            } => write!(
                f,
                "{code}: forbidden axioms outside zero-Z3 ceiling: {}",
                forbidden_axioms.join(",")
            ),
            Self::ZeroVermilionObligations => {
                write!(
                    f,
                    "certificate carries zero Vermilion kernel-checked obligations"
                )
            }
            Self::MissingOctetDiffGate => {
                write!(
                    f,
                    "missing mandatory pre-cutoff Octet diff-base drift gate receipt"
                )
            }
            Self::OctetDiffGateFailed => {
                write!(f, "pre-cutoff Octet diff-base drift gate did not pass")
            }
            Self::MissingMantleCasOutputRoot => {
                write!(
                    f,
                    "early-cutoff bypass requires a bound canonical Mantle CAS output root"
                )
            }
            Self::SsaDigestMismatch {
                parent_ssa,
                expected_ssa,
                layer_ssa,
            } => write!(
                f,
                "AstAlphaIdenticalSkipAll SSA mismatch (parent='{parent_ssa}', expected='{expected_ssa}', layer='{layer_ssa}')"
            ),
            Self::UnknownCandidate { candidate_id } => {
                write!(
                    f,
                    "unknown merge-train candidate '{}'",
                    candidate_id.as_str()
                )
            }
            Self::EncodingFailed => write!(f, "failed to encode canonical semantic cutoff framing"),
        }
    }
}

/// Decision returned by [`evaluate_semantic_cutoff_bypass`] for Kiln merge-train
/// early-cutoff bypass admission.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum SemanticCutoffBypassDecision {
    /// Verified `semantic-cutoff-cert-v1` + `SEMANTIC_CUTOFF_PROOF=PASS` with
    /// an eligible cutoff hit: bypass redundant downstream merge-train stages
    /// and reuse the bound Mantle CAS output root.
    BypassEarlyCutoff {
        candidate_id: CandidateId,
        tree_id: String,
        mantle_cas_output_root: String,
        cutoff_layer: SemanticCutoffLayer,
        cert_digest: String,
        bypass_receipt_digest: String,
    },
    /// Certificate is valid and all proof/CT/axiom/Octet gates passed, but the
    /// cutoff layer requires full or target-ABI verification rather than bypass.
    RequireFullVerification {
        candidate_id: CandidateId,
        tree_id: String,
        cutoff_layer: SemanticCutoffLayer,
        reason: String,
        cert_digest: String,
    },
    /// Certificate failed integrity, proof status, rule provenance, CT gate,
    /// zero-Z3 axiom ceiling, or Octet pre-cutoff gate: fail closed!
    RejectedFailClosed {
        candidate_id: CandidateId,
        tree_id: String,
        error_code: String,
        reasons: Vec<SemanticCutoffRejectReason>,
    },
}

impl SemanticCutoffBypassDecision {
    /// Returns `true` iff merge-train early-cutoff bypass was granted.
    #[must_use]
    pub const fn is_bypass(&self) -> bool {
        matches!(self, Self::BypassEarlyCutoff { .. })
    }

    /// Returns `true` iff the certificate was rejected fail-closed.
    #[must_use]
    pub const fn is_rejected(&self) -> bool {
        matches!(self, Self::RejectedFailClosed { .. })
    }
}

/// Evaluate whether `cert` (`semantic-cutoff-cert-v1` + `SEMANTIC_CUTOFF_PROOF=PASS`)
/// grants a Kiln merge-train early-cutoff bypass for `(candidate_id, expected_tree_id)`.
///
/// Strictly fails closed on:
/// - tampered `cert_digest` or invalid 64-hex BLAKE3 digests,
/// - cross-tree replay (`cert.candidate_tree_id != expected_tree_id`),
/// - `SEMANTIC_CUTOFF_PROOF=FAIL` or status-line mismatch,
/// - unproved rewrite rules (`E_RECIPE_UNPROVED_RULE`),
/// - constant-time separation gate violations (`E_CT_GATE_VIOLATION`),
/// - Vermilion zero-Z3 axiom ceiling breaches (`E_VERMILION_AXIOM_CEILING`), and
/// - missing or failed Octet diff-base pre-cutoff gates (`E_OCTET_DIFF_GATE_FAILED`).
#[must_use]
pub fn evaluate_semantic_cutoff_bypass(
    candidate_id: &CandidateId,
    expected_tree_id: &str,
    cert: &SemanticCutoffCertV1,
) -> SemanticCutoffBypassDecision {
    let mut reasons = Vec::new();

    if !is_canonical_blake3_hex(expected_tree_id) {
        reasons.push(SemanticCutoffRejectReason::InvalidDigest {
            field: "expected_tree_id".to_string(),
        });
    }

    if cert.schema_version != SEMANTIC_CUTOFF_CERT_SCHEMA_V1 {
        reasons.push(SemanticCutoffRejectReason::InvalidSchemaVersion {
            expected: SEMANTIC_CUTOFF_CERT_SCHEMA_V1.to_string(),
            actual: cert.schema_version.clone(),
        });
    }

    check_bounds(cert, &mut reasons);
    check_digests(cert, &mut reasons);

    // Integrity check: recompute canonical domain-separated BLAKE3 digest.
    match cert.compute_cert_digest() {
        Ok(recomputed) => {
            if recomputed != cert.cert_digest {
                reasons.push(SemanticCutoffRejectReason::TamperedCertDigest {
                    expected: recomputed,
                    actual: cert.cert_digest.clone(),
                });
            }
        }
        Err(err) => reasons.push(err),
    }

    if is_canonical_blake3_hex(expected_tree_id) && cert.candidate_tree_id != expected_tree_id {
        reasons.push(SemanticCutoffRejectReason::CandidateTreeMismatch {
            expected_tree_id: expected_tree_id.to_string(),
            cert_tree_id: cert.candidate_tree_id.clone(),
        });
    }

    let expected_status_line = cert.status.status_line();
    if cert.status_line != expected_status_line {
        reasons.push(SemanticCutoffRejectReason::StatusLineMismatch {
            expected: expected_status_line.to_string(),
            actual: cert.status_line.clone(),
        });
    }

    // Rewrite rule provenance: every applied rule hash MUST be proved.
    let proved: BTreeSet<&str> = cert
        .proved_rule_hashes
        .iter()
        .map(String::as_str)
        .collect();
    for rule_hash in &cert.rule_hashes {
        if !proved.contains(rule_hash.as_str()) {
            reasons.push(SemanticCutoffRejectReason::UnprovedRewriteRule {
                code: E_RECIPE_UNPROVED_RULE.to_string(),
                rule_hash: rule_hash.clone(),
            });
        }
    }

    // Separate Constant-Time (CT) separation gate.
    if !cert.ct_gate_passed && cert.ct_violations.is_empty() {
        reasons.push(SemanticCutoffRejectReason::CtGateViolation {
            code: E_CT_GATE_VIOLATION.to_string(),
            leak_kind: "ct_gate_failed".to_string(),
            witness_summary: "ct_gate_passed == false".to_string(),
        });
    }
    for violation in &cert.ct_violations {
        reasons.push(SemanticCutoffRejectReason::CtGateViolation {
            code: E_CT_GATE_VIOLATION.to_string(),
            leak_kind: violation.leak_kind.clone(),
            witness_summary: violation.witness_summary.clone(),
        });
    }

    // Vermilion zero-Z3 Lean 4 axiom ceiling: axioms <= {propext, Classical.choice, Quot.sound}.
    let forbidden_axioms = collect_forbidden_axioms(&cert.vermilion_axioms_observed);
    if !forbidden_axioms.is_empty() {
        reasons.push(SemanticCutoffRejectReason::AxiomCeilingBreach {
            code: E_VERMILION_AXIOM_CEILING.to_string(),
            forbidden_axioms,
        });
    } else if !cert.vermilion_axiom_ceiling_passed {
        reasons.push(SemanticCutoffRejectReason::AxiomCeilingBreach {
            code: E_VERMILION_AXIOM_CEILING.to_string(),
            forbidden_axioms: alloc::vec!["vermilion_axiom_ceiling_passed=false".to_string()],
        });
    }
    if cert.vermilion_obligation_count == 0 {
        reasons.push(SemanticCutoffRejectReason::ZeroVermilionObligations);
    }

    // Mandatory pre-cutoff Octet drift gate.
    if cert.octet_diff_gate_blake3.is_none() {
        reasons.push(SemanticCutoffRejectReason::MissingOctetDiffGate);
    } else if !cert.octet_diff_gate_passed {
        reasons.push(SemanticCutoffRejectReason::OctetDiffGateFailed);
    }

    // Certificate status must be PASS with zero failure codes.
    if cert.status != SemanticCutoffProofStatus::Pass || !cert.failure_codes.is_empty() {
        reasons.push(SemanticCutoffRejectReason::ProofStatusFailed {
            failure_codes: cert.failure_codes.clone(),
        });
    }

    if !reasons.is_empty() {
        let error_code = select_primary_error_code(&reasons, &cert.failure_codes);
        return SemanticCutoffBypassDecision::RejectedFailClosed {
            candidate_id: candidate_id.clone(),
            tree_id: expected_tree_id.to_string(),
            error_code,
            reasons,
        };
    }

    // All cryptographic, proof, rule, CT, axiom-ceiling, and Octet checks passed.
    match &cert.cutoff_layer {
        SemanticCutoffLayer::AstAlphaIdenticalSkipAll {
            canonical_ssa_blake3,
        } => {
            if canonical_ssa_blake3 != &cert.parent_canonical_ssa_blake3
                || canonical_ssa_blake3 != &cert.expected_canonical_ssa_blake3
            {
                let reason = SemanticCutoffRejectReason::SsaDigestMismatch {
                    parent_ssa: cert.parent_canonical_ssa_blake3.clone(),
                    expected_ssa: cert.expected_canonical_ssa_blake3.clone(),
                    layer_ssa: canonical_ssa_blake3.clone(),
                };
                return SemanticCutoffBypassDecision::RejectedFailClosed {
                    candidate_id: candidate_id.clone(),
                    tree_id: expected_tree_id.to_string(),
                    error_code: reason.error_code().to_string(),
                    reasons: alloc::vec![reason],
                };
            }
            issue_bypass_decision(candidate_id, expected_tree_id, cert)
        }
        SemanticCutoffLayer::ContractPreservedReuseCallers { .. } => {
            issue_bypass_decision(candidate_id, expected_tree_id, cert)
        }
        SemanticCutoffLayer::ContractPreservedNewAbi {
            old_abi_id,
            new_abi_id,
            ..
        } => SemanticCutoffBypassDecision::RequireFullVerification {
            candidate_id: candidate_id.clone(),
            tree_id: expected_tree_id.to_string(),
            cutoff_layer: cert.cutoff_layer.clone(),
            reason: format!(
                "ABI changed from '{old_abi_id}' to '{new_abi_id}': target ABI & linking verification required"
            ),
            cert_digest: cert.cert_digest.clone(),
        },
        SemanticCutoffLayer::FullReverifyRequired { reason } => {
            SemanticCutoffBypassDecision::RequireFullVerification {
                candidate_id: candidate_id.clone(),
                tree_id: expected_tree_id.to_string(),
                cutoff_layer: cert.cutoff_layer.clone(),
                reason: reason.clone(),
                cert_digest: cert.cert_digest.clone(),
            }
        }
    }
}

/// Evaluate a merge-train candidate against a `semantic-cutoff-cert-v1` inside
/// [`ReplayTrainState`], optionally dequeuing the candidate on fail-closed
/// rejection.
#[must_use]
pub fn evaluate_merge_train_semantic_cutoff(
    state: &mut ReplayTrainState,
    candidate_id: &CandidateId,
    expected_tree_id: &str,
    cert: &SemanticCutoffCertV1,
    dequeue_on_rejection: bool,
) -> SemanticCutoffBypassDecision {
    if !state
        .queue
        .iter()
        .any(|item| &item.candidate_id == candidate_id)
    {
        let reason = SemanticCutoffRejectReason::UnknownCandidate {
            candidate_id: candidate_id.clone(),
        };
        return SemanticCutoffBypassDecision::RejectedFailClosed {
            candidate_id: candidate_id.clone(),
            tree_id: expected_tree_id.to_string(),
            error_code: reason.error_code().to_string(),
            reasons: alloc::vec![reason],
        };
    }

    let decision = evaluate_semantic_cutoff_bypass(candidate_id, expected_tree_id, cert);
    if decision.is_rejected() && dequeue_on_rejection {
        let _ = state.dequeue_candidate(candidate_id);
    }
    decision
}

fn issue_bypass_decision(
    candidate_id: &CandidateId,
    expected_tree_id: &str,
    cert: &SemanticCutoffCertV1,
) -> SemanticCutoffBypassDecision {
    let Some(cas_root) = cert.mantle_cas_output_root.as_ref() else {
        let reason = SemanticCutoffRejectReason::MissingMantleCasOutputRoot;
        return SemanticCutoffBypassDecision::RejectedFailClosed {
            candidate_id: candidate_id.clone(),
            tree_id: expected_tree_id.to_string(),
            error_code: reason.error_code().to_string(),
            reasons: alloc::vec![reason],
        };
    };

    match compute_bypass_receipt_digest(candidate_id, expected_tree_id, cas_root, &cert.cert_digest)
    {
        Ok(bypass_receipt_digest) => SemanticCutoffBypassDecision::BypassEarlyCutoff {
            candidate_id: candidate_id.clone(),
            tree_id: expected_tree_id.to_string(),
            mantle_cas_output_root: cas_root.clone(),
            cutoff_layer: cert.cutoff_layer.clone(),
            cert_digest: cert.cert_digest.clone(),
            bypass_receipt_digest,
        },
        Err(reason) => SemanticCutoffBypassDecision::RejectedFailClosed {
            candidate_id: candidate_id.clone(),
            tree_id: expected_tree_id.to_string(),
            error_code: reason.error_code().to_string(),
            reasons: alloc::vec![reason],
        },
    }
}

fn compute_bypass_receipt_digest(
    candidate_id: &CandidateId,
    tree_id: &str,
    mantle_cas_output_root: &str,
    cert_digest: &str,
) -> Result<String, SemanticCutoffRejectReason> {
    let mut framed = Vec::new();
    push_field(
        &mut framed,
        SEMANTIC_CUTOFF_BYPASS_RECEIPT_DOMAIN_V1.as_bytes(),
        "domain",
    )?;
    push_field(
        &mut framed,
        candidate_id.as_str().as_bytes(),
        "candidate_id",
    )?;
    push_field(&mut framed, tree_id.as_bytes(), "tree_id")?;
    push_field(
        &mut framed,
        mantle_cas_output_root.as_bytes(),
        "mantle_cas_output_root",
    )?;
    push_field(&mut framed, cert_digest.as_bytes(), "cert_digest")?;
    Ok(blake3::hash(&framed).to_hex().to_string())
}

fn check_bounds(cert: &SemanticCutoffCertV1, reasons: &mut Vec<SemanticCutoffRejectReason>) {
    if cert.rule_hashes.len() > MAX_RULE_HASHES {
        reasons.push(SemanticCutoffRejectReason::BoundExceeded {
            collection: "cert.rule_hashes".to_string(),
            count: cert.rule_hashes.len(),
            max: MAX_RULE_HASHES,
        });
    }
    if cert.proved_rule_hashes.len() > MAX_RULE_HASHES {
        reasons.push(SemanticCutoffRejectReason::BoundExceeded {
            collection: "cert.proved_rule_hashes".to_string(),
            count: cert.proved_rule_hashes.len(),
            max: MAX_RULE_HASHES,
        });
    }
    if cert.vermilion_axioms_observed.len() > MAX_OBSERVED_AXIOMS {
        reasons.push(SemanticCutoffRejectReason::BoundExceeded {
            collection: "cert.vermilion_axioms_observed".to_string(),
            count: cert.vermilion_axioms_observed.len(),
            max: MAX_OBSERVED_AXIOMS,
        });
    }
    if cert.ct_violations.len() > MAX_CT_VIOLATIONS {
        reasons.push(SemanticCutoffRejectReason::BoundExceeded {
            collection: "cert.ct_violations".to_string(),
            count: cert.ct_violations.len(),
            max: MAX_CT_VIOLATIONS,
        });
    }
    if cert.failure_codes.len() > MAX_FAILURE_CODES {
        reasons.push(SemanticCutoffRejectReason::BoundExceeded {
            collection: "cert.failure_codes".to_string(),
            count: cert.failure_codes.len(),
            max: MAX_FAILURE_CODES,
        });
    }
    if let SemanticCutoffLayer::FullReverifyRequired { reason } = &cert.cutoff_layer
        && reason.len() > MAX_DIAGNOSTIC_BYTES
    {
        reasons.push(SemanticCutoffRejectReason::BoundExceeded {
            collection: "cert.cutoff_layer.reason".to_string(),
            count: reason.len(),
            max: MAX_DIAGNOSTIC_BYTES,
        });
    }
}

fn check_digests(cert: &SemanticCutoffCertV1, reasons: &mut Vec<SemanticCutoffRejectReason>) {
    check_digest(
        &cert.candidate_tree_id,
        "cert.candidate_tree_id",
        reasons,
    );
    check_digest(&cert.recipe_blake3, "cert.recipe_blake3", reasons);
    check_digest(
        &cert.parent_canonical_ssa_blake3,
        "cert.parent_canonical_ssa_blake3",
        reasons,
    );
    check_digest(
        &cert.expected_canonical_ssa_blake3,
        "cert.expected_canonical_ssa_blake3",
        reasons,
    );
    check_digest(&cert.cert_digest, "cert.cert_digest", reasons);

    if let Some(root) = &cert.mantle_cas_output_root {
        check_digest(root, "cert.mantle_cas_output_root", reasons);
    }
    if let Some(gate) = &cert.octet_diff_gate_blake3 {
        check_digest(gate, "cert.octet_diff_gate_blake3", reasons);
    }
    for rule in &cert.rule_hashes {
        check_digest(rule, "cert.rule_hashes", reasons);
    }
    for rule in &cert.proved_rule_hashes {
        check_digest(rule, "cert.proved_rule_hashes", reasons);
    }
    match &cert.cutoff_layer {
        SemanticCutoffLayer::AstAlphaIdenticalSkipAll {
            canonical_ssa_blake3,
        } => {
            check_digest(
                canonical_ssa_blake3,
                "cert.cutoff_layer.canonical_ssa_blake3",
                reasons,
            );
        }
        SemanticCutoffLayer::ContractPreservedReuseCallers {
            contract_id,
            abi_id,
        } => {
            check_digest(contract_id, "cert.cutoff_layer.contract_id", reasons);
            check_digest(abi_id, "cert.cutoff_layer.abi_id", reasons);
        }
        SemanticCutoffLayer::ContractPreservedNewAbi {
            contract_id,
            old_abi_id,
            new_abi_id,
        } => {
            check_digest(contract_id, "cert.cutoff_layer.contract_id", reasons);
            check_digest(old_abi_id, "cert.cutoff_layer.old_abi_id", reasons);
            check_digest(new_abi_id, "cert.cutoff_layer.new_abi_id", reasons);
        }
        SemanticCutoffLayer::FullReverifyRequired { .. } => {}
    }
}

fn check_digest(value: &str, field: &str, reasons: &mut Vec<SemanticCutoffRejectReason>) {
    if !is_canonical_blake3_hex(value) {
        reasons.push(SemanticCutoffRejectReason::InvalidDigest {
            field: field.to_string(),
        });
    }
}

fn collect_forbidden_axioms(observed: &[String]) -> Vec<String> {
    let mut forbidden = BTreeSet::new();
    for raw in observed {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            forbidden.insert("<empty-axiom>".to_string());
        } else if !VERMILION_ALLOWED_AXIOMS.contains(&trimmed) {
            forbidden.insert(trimmed.to_string());
        }
    }
    forbidden.into_iter().collect()
}

fn select_primary_error_code(
    reasons: &[SemanticCutoffRejectReason],
    cert_failure_codes: &[String],
) -> String {
    // Prioritize security-critical fail-closed codes deterministically.
    for reason in reasons {
        if matches!(
            reason,
            SemanticCutoffRejectReason::TamperedCertDigest { .. }
        ) {
            return E_CERT_DIGEST_TAMPERED.to_string();
        }
    }
    for reason in reasons {
        if matches!(
            reason,
            SemanticCutoffRejectReason::UnprovedRewriteRule { .. }
        ) {
            return E_RECIPE_UNPROVED_RULE.to_string();
        }
    }
    for reason in reasons {
        if matches!(reason, SemanticCutoffRejectReason::CtGateViolation { .. }) {
            return E_CT_GATE_VIOLATION.to_string();
        }
    }
    for reason in reasons {
        if matches!(
            reason,
            SemanticCutoffRejectReason::AxiomCeilingBreach { .. }
                | SemanticCutoffRejectReason::ZeroVermilionObligations
        ) {
            return E_VERMILION_AXIOM_CEILING.to_string();
        }
    }
    for reason in reasons {
        if matches!(
            reason,
            SemanticCutoffRejectReason::MissingOctetDiffGate
                | SemanticCutoffRejectReason::OctetDiffGateFailed
        ) {
            return E_OCTET_DIFF_GATE_FAILED.to_string();
        }
    }
    if let Some(first_cert_code) = cert_failure_codes.first() {
        return first_cert_code.clone();
    }
    reasons
        .first()
        .map_or_else(|| E_CERT_REJECTED.to_string(), |r| r.error_code().to_string())
}

fn encode_cutoff_layer(
    framed: &mut Vec<u8>,
    layer: &SemanticCutoffLayer,
) -> Result<(), SemanticCutoffRejectReason> {
    match layer {
        SemanticCutoffLayer::AstAlphaIdenticalSkipAll {
            canonical_ssa_blake3,
        } => {
            push_field(framed, b"ast_alpha_identical_skip_all", "layer_tag")?;
            push_field(framed, canonical_ssa_blake3.as_bytes(), "layer_ssa")?;
        }
        SemanticCutoffLayer::ContractPreservedReuseCallers {
            contract_id,
            abi_id,
        } => {
            push_field(framed, b"contract_preserved_reuse_callers", "layer_tag")?;
            push_field(framed, contract_id.as_bytes(), "layer_contract")?;
            push_field(framed, abi_id.as_bytes(), "layer_abi")?;
        }
        SemanticCutoffLayer::ContractPreservedNewAbi {
            contract_id,
            old_abi_id,
            new_abi_id,
        } => {
            push_field(framed, b"contract_preserved_new_abi", "layer_tag")?;
            push_field(framed, contract_id.as_bytes(), "layer_contract")?;
            push_field(framed, old_abi_id.as_bytes(), "layer_old_abi")?;
            push_field(framed, new_abi_id.as_bytes(), "layer_new_abi")?;
        }
        SemanticCutoffLayer::FullReverifyRequired { reason } => {
            push_field(framed, b"full_reverify_required", "layer_tag")?;
            push_field(framed, reason.as_bytes(), "layer_reason")?;
        }
    }
    Ok(())
}

fn push_field(
    framed: &mut Vec<u8>,
    bytes: &[u8],
    label: &'static str,
) -> Result<(), SemanticCutoffRejectReason> {
    push_framed_bytes(framed, bytes, label).map_err(|_| SemanticCutoffRejectReason::EncodingFailed)
}

fn push_opt_str(
    framed: &mut Vec<u8>,
    value: Option<&str>,
    label: &'static str,
) -> Result<(), SemanticCutoffRejectReason> {
    match value {
        Some(text) => {
            push_field(framed, &[1u8], label)?;
            push_field(framed, text.as_bytes(), label)?;
        }
        None => {
            push_field(framed, &[0u8], label)?;
        }
    }
    Ok(())
}

fn push_str_slice(
    framed: &mut Vec<u8>,
    values: &[String],
    label: &'static str,
) -> Result<(), SemanticCutoffRejectReason> {
    let count =
        u32::try_from(values.len()).map_err(|_| SemanticCutoffRejectReason::EncodingFailed)?;
    push_field(framed, &count.to_be_bytes(), label)?;
    for value in values {
        push_field(framed, value.as_bytes(), label)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;
    use crate::replay_train::{DerivationStep, DerivationStepMode, ReplayTrainCandidate};

    fn h(seed: &str) -> String {
        blake3::hash(seed.as_bytes()).to_hex().to_string()
    }

    fn cid(name: &str) -> Result<CandidateId, &'static str> {
        CandidateId::new(name).map_err(|_| "valid candidate id")
    }

    fn valid_alpha_pass_cert() -> Result<SemanticCutoffCertV1, SemanticCutoffRejectReason> {
        let ssa = h("alpha-ssa-canon-v1");
        let rule = h("rule-alpha-rename");
        SemanticCutoffCertV1::issue(SemanticCutoffCertParams {
            status: SemanticCutoffProofStatus::Pass,
            candidate_tree_id: h("candidate-tree-1"),
            recipe_blake3: h("recipe-v1"),
            parent_canonical_ssa_blake3: ssa.clone(),
            expected_canonical_ssa_blake3: ssa.clone(),
            cutoff_layer: SemanticCutoffLayer::AstAlphaIdenticalSkipAll {
                canonical_ssa_blake3: ssa,
            },
            mantle_cas_output_root: Some(h("mantle-cas-root-1")),
            rule_hashes: vec![rule.clone()],
            proved_rule_hashes: vec![rule],
            ct_gate_passed: true,
            ct_violations: Vec::new(),
            vermilion_axiom_ceiling_passed: true,
            vermilion_obligation_count: 3,
            vermilion_axioms_observed: vec![
                "propext".to_string(),
                "Classical.choice".to_string(),
                "Quot.sound".to_string(),
            ],
            octet_diff_gate_passed: true,
            octet_diff_gate_blake3: Some(h("octet-gate-pass-1")),
            failure_codes: Vec::new(),
        })
    }

    #[test]
    fn valid_pass_cert_grants_early_cutoff_bypass() -> Result<(), String> {
        let cert = valid_alpha_pass_cert().map_err(|e| e.to_string())?;
        let candidate = cid("cand-wave11-alpha").map_err(str::to_string)?;
        let tree_id = h("candidate-tree-1");

        let decision = evaluate_semantic_cutoff_bypass(&candidate, &tree_id, &cert);
        match decision {
            SemanticCutoffBypassDecision::BypassEarlyCutoff {
                candidate_id,
                tree_id: decided_tree,
                mantle_cas_output_root,
                cert_digest,
                bypass_receipt_digest,
                ..
            } => {
                assert_eq!(candidate_id, candidate);
                assert_eq!(decided_tree, tree_id);
                assert_eq!(mantle_cas_output_root, h("mantle-cas-root-1"));
                assert_eq!(cert_digest, cert.cert_digest);
                assert!(is_canonical_blake3_hex(&bypass_receipt_digest));
                Ok(())
            }
            SemanticCutoffBypassDecision::RequireFullVerification { .. }
            | SemanticCutoffBypassDecision::RejectedFailClosed { .. } => {
                Err("valid PASS cert must grant BypassEarlyCutoff".to_string())
            }
        }
    }

    #[test]
    fn contract_change_or_new_abi_requires_full_verification() -> Result<(), String> {
        let mut new_abi_cert = valid_alpha_pass_cert().map_err(|e| e.to_string())?;
        new_abi_cert.cutoff_layer = SemanticCutoffLayer::ContractPreservedNewAbi {
            contract_id: h("contract-v1"),
            old_abi_id: h("abi-x86"),
            new_abi_id: h("abi-aarch64"),
        };
        new_abi_cert.cert_digest = new_abi_cert
            .compute_cert_digest()
            .map_err(|e| e.to_string())?;
        let decision = evaluate_semantic_cutoff_bypass(
            &cid("cand-abi").map_err(str::to_string)?,
            &h("candidate-tree-1"),
            &new_abi_cert,
        );
        assert!(matches!(
            decision,
            SemanticCutoffBypassDecision::RequireFullVerification { .. }
        ));

        let mut full_reverify_cert = valid_alpha_pass_cert().map_err(|e| e.to_string())?;
        full_reverify_cert.cutoff_layer = SemanticCutoffLayer::FullReverifyRequired {
            reason: "contract_id changed".to_string(),
        };
        full_reverify_cert.cert_digest = full_reverify_cert
            .compute_cert_digest()
            .map_err(|e| e.to_string())?;
        let decision2 = evaluate_semantic_cutoff_bypass(
            &cid("cand-full").map_err(str::to_string)?,
            &h("candidate-tree-1"),
            &full_reverify_cert,
        );
        assert!(matches!(
            decision2,
            SemanticCutoffBypassDecision::RequireFullVerification { .. }
        ));
        Ok(())
    }

    #[test]
    fn unproved_rewrite_rule_rejected_fail_closed() -> Result<(), String> {
        let mut cert = valid_alpha_pass_cert().map_err(|e| e.to_string())?;
        cert.rule_hashes.push(h("unproved-rule-evil"));
        cert.cert_digest = cert.compute_cert_digest().map_err(|e| e.to_string())?;
        let decision = evaluate_semantic_cutoff_bypass(
            &cid("cand-unproved").map_err(str::to_string)?,
            &h("candidate-tree-1"),
            &cert,
        );
        match decision {
            SemanticCutoffBypassDecision::RejectedFailClosed { error_code, .. } => {
                assert_eq!(error_code, E_RECIPE_UNPROVED_RULE);
                Ok(())
            }
            SemanticCutoffBypassDecision::BypassEarlyCutoff { .. }
            | SemanticCutoffBypassDecision::RequireFullVerification { .. } => {
                Err("unproved rewrite rule must be rejected fail-closed".to_string())
            }
        }
    }

    #[test]
    fn ct_gate_violation_rejected_fail_closed() -> Result<(), String> {
        let mut cert = valid_alpha_pass_cert().map_err(|e| e.to_string())?;
        cert.ct_gate_passed = false;
        cert.ct_violations.push(CtViolationRecord {
            rule_hash: Some(h("rule-secret-addr")),
            leak_kind: "secret_addr".to_string(),
            witness_summary: "secret-dependent memory address in LeakEvent.memAccess".to_string(),
        });
        cert.cert_digest = cert.compute_cert_digest().map_err(|e| e.to_string())?;
        let decision = evaluate_semantic_cutoff_bypass(
            &cid("cand-ct").map_err(str::to_string)?,
            &h("candidate-tree-1"),
            &cert,
        );
        match decision {
            SemanticCutoffBypassDecision::RejectedFailClosed { error_code, .. } => {
                assert_eq!(error_code, E_CT_GATE_VIOLATION);
                Ok(())
            }
            SemanticCutoffBypassDecision::BypassEarlyCutoff { .. }
            | SemanticCutoffBypassDecision::RequireFullVerification { .. } => {
                Err("CT violation must be rejected fail-closed".to_string())
            }
        }
    }

    #[test]
    fn axiom_ceiling_breach_rejected_fail_closed() -> Result<(), String> {
        for forbidden in [
            "sorryAx",
            "Lean.ofReduceBool",
            "Lean.trustCompiler",
            "Z3.smtOracle",
        ] {
            let mut cert = valid_alpha_pass_cert().map_err(|e| e.to_string())?;
            cert.vermilion_axioms_observed.push(forbidden.to_string());
            cert.cert_digest = cert.compute_cert_digest().map_err(|e| e.to_string())?;
            let decision = evaluate_semantic_cutoff_bypass(
                &cid("cand-axiom").map_err(str::to_string)?,
                &h("candidate-tree-1"),
                &cert,
            );
            match decision {
                SemanticCutoffBypassDecision::RejectedFailClosed { error_code, .. } => {
                    assert_eq!(error_code, E_VERMILION_AXIOM_CEILING);
                }
                SemanticCutoffBypassDecision::BypassEarlyCutoff { .. }
                | SemanticCutoffBypassDecision::RequireFullVerification { .. } => {
                    return Err(format!(
                        "forbidden axiom {forbidden} must be rejected fail-closed"
                    ));
                }
            }
        }
        Ok(())
    }

    #[test]
    fn tampered_cert_digest_rejected_fail_closed() -> Result<(), String> {
        let mut cert = valid_alpha_pass_cert().map_err(|e| e.to_string())?;
        cert.mantle_cas_output_root = Some(h("forged-cas-root-without-reseal"));
        let decision = evaluate_semantic_cutoff_bypass(
            &cid("cand-tamper").map_err(str::to_string)?,
            &h("candidate-tree-1"),
            &cert,
        );
        match decision {
            SemanticCutoffBypassDecision::RejectedFailClosed { error_code, .. } => {
                assert_eq!(error_code, E_CERT_DIGEST_TAMPERED);
                Ok(())
            }
            SemanticCutoffBypassDecision::BypassEarlyCutoff { .. }
            | SemanticCutoffBypassDecision::RequireFullVerification { .. } => {
                Err("tampered cert_digest must be rejected fail-closed".to_string())
            }
        }
    }

    #[test]
    fn merge_train_integration_dequeues_rejected_candidate() -> Result<(), String> {
        let trunk = h("trunk-tree-0");
        let cand_tree = h("candidate-tree-1");
        let mut state = ReplayTrainState::new("refs/heads/main", trunk.clone(), Vec::new())
            .map_err(|e| e.to_string())?;
        let step = DerivationStep::new(
            vec![trunk.clone()],
            cand_tree.clone(),
            DerivationStepMode::HermeticRecipe,
            h("recipe-step-1"),
            h("toolchain-1"),
            None,
        )
        .map_err(|e| e.to_string())?;
        let candidate_id = cid("cand-train-1").map_err(str::to_string)?;
        let candidate = ReplayTrainCandidate {
            candidate_id: candidate_id.clone(),
            branch_ref: "refs/heads/main".to_string(),
            base_tree_id: trunk,
            derivations: vec![step],
            pre_verified_tree_id: None,
            renames: Vec::new(),
            residual_paths: BTreeSet::new(),
        };
        state.enqueue(candidate).map_err(|e| e.to_string())?;

        let mut bad_cert = valid_alpha_pass_cert().map_err(|e| e.to_string())?;
        bad_cert.octet_diff_gate_passed = false;
        bad_cert.cert_digest = bad_cert
            .compute_cert_digest()
            .map_err(|e| e.to_string())?;
        let decision = evaluate_merge_train_semantic_cutoff(
            &mut state,
            &candidate_id,
            &cand_tree,
            &bad_cert,
            true,
        );
        assert!(decision.is_rejected());
        assert!(state.queue.is_empty());
        Ok(())
    }
}
