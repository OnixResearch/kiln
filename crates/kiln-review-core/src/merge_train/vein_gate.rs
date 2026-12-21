//! Pure `#![no_std]` + `alloc` fail-closed Vein / Octet / Kamacite / `compiler-lab`
//! proof-carrying merge-train admission gate.
//!
//! Enforces two non-bypassable invariants before a PR may land via Kiln's merge train:
//!
//! 1. **PR diff seam & weaker-drift gate** (`cargo-octet seams --diff-base <base>
//!    --fail-on-weaker-drift`): fails closed whenever the drift scan fails, is absent,
//!    or reports any high-confidence `strictly-weaker` semantic drift or concrete
//!    `full_input_witness`.
//! 2. **Proof-certificate receipt verification**: whenever a PR's changed files touch
//!    `EquivCerts.lean` or `RustNickelEquivCerts.lean` (at repo root or any subdirectory),
//!    requires a passing `kamacite.vein-proof-cert-receipt.v1` receipt chaining a passing
//!    strict 3-axiom `compiler-lab` audit (`passed == true && axiom_audit_passed == true`,
//!    zero unapproved axioms, canonical lowercase 64-hex `cert_blake3` matching the
//!    certificate envelope, canonical lowercase 64-hex `audit_blake3`, and at least one
//!    verified theorem).
//!
//! Performs zero filesystem, network, clock, or subprocess I/O.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;
use serde::{Deserialize, Serialize};

use super::ed25519_verify;
use super::error::MergeTrainError;
use super::validation::{validate_ident, validate_repo_path};

/// Domain-separation prefix for Ed25519-signed Kamacite proof-certificate receipts.
pub const KAMACITE_RECEIPT_SIGNATURE_DOMAIN_V1: &str =
    "kiln.kamacite.vein-proof-cert-receipt.sig.v1";

/// Maximum number of trusted Ed25519 verifier public keys allowed in [`ProofCertGateConfig`].
pub const MAX_TRUSTED_VERIFIER_PUBKEYS: usize = 32;

/// Canonical Kamacite receipt schema for Vein Lean equivalence proof certificates.
pub const KAMACITE_VEIN_PROOF_CERT_RECEIPT_SCHEMA_V1: &str = "kamacite.vein-proof-cert-receipt.v1";

/// Domain-separation prefix for deterministic [`VeinMergeTrainGateVerdict::gate_digest`] hashes.
pub const VEIN_MERGE_TRAIN_GATE_DOMAIN_V1: &str = "kiln.merge_train.vein_gate.v1";

/// Default git diff base passed to `cargo-octet seams --diff-base <base>`.
pub const DEFAULT_OCTET_SEAMS_DIFF_BASE: &str = "origin/main";

/// Default Lean proof certificate basenames that require a chained Kamacite + `compiler-lab` receipt.
pub const PROOF_CERT_TRIGGER_FILENAMES: [&str; 2] =
    ["EquivCerts.lean", "RustNickelEquivCerts.lean"];

/// The strict 3 standard Lean 4 axioms permitted by `compiler-lab validate vein-equiv`.
pub const STRICT_LEAN_AXIOMS: [&str; 3] = ["propext", "Classical.choice", "Quot.sound"];

/// Maximum number of trigger filenames permitted in [`ProofCertGateConfig`].
pub const MAX_PROOF_CERT_TRIGGERS: usize = 32;

/// Maximum number of changed files accepted by one gate evaluation.
pub const MAX_GATE_CHANGED_FILES: usize = 4_096;

/// Maximum number of drift findings accepted by one gate evaluation.
pub const MAX_GATE_DRIFT_FINDINGS: usize = 4_096;

/// Maximum number of proof receipts accepted by one gate evaluation.
pub const MAX_GATE_PROOF_RECEIPTS: usize = 64;

/// Returns `true` iff `value` is a canonical 64-character lowercase hexadecimal BLAKE3 digest.
#[must_use]
pub fn is_canonical_blake3_hex(value: &str) -> bool {
    kiln_types::is_hex64(value)
}

const fn default_true() -> bool {
    true
}

fn default_diff_base() -> String {
    DEFAULT_OCTET_SEAMS_DIFF_BASE.to_string()
}

fn default_trigger_filenames() -> Vec<String> {
    PROOF_CERT_TRIGGER_FILENAMES
        .iter()
        .map(|name| (*name).to_string())
        .collect()
}

/// Declarative configuration for the Vein / Octet / Kamacite merge-train gate.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProofCertGateConfig {
    /// Whether this gate is active on merge-train admission.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Git revision passed to `cargo-octet seams --diff-base <diff_base>`.
    #[serde(default = "default_diff_base")]
    pub diff_base: String,
    /// Fail closed when `cargo-octet seams` reports weaker semantic drift or a concrete witness.
    #[serde(default = "default_true")]
    pub fail_on_weaker_drift: bool,
    /// Require a chained Kamacite + `compiler-lab` receipt whenever Lean cert files are touched.
    #[serde(default = "default_true")]
    pub require_kamacite_receipt_for_lean_certs: bool,
    /// Basenames that trigger mandatory proof-certificate receipt verification.
    #[serde(default = "default_trigger_filenames")]
    pub trigger_filenames: Vec<String>,
    /// Require strict 3-axiom Lean verification (`unapproved_axioms.is_empty()`).
    #[serde(default = "default_true")]
    pub require_strict_three_axioms: bool,
    /// When `true`, [`super::state::MergeTrainState::apply`] enforces the Vein gate fail-closed
    /// even on bare `MergeTrainCommand::Enqueue` calls lacking Vein proof inputs.
    #[serde(default)]
    pub enforce_on_enqueue: bool,
    /// Canonical lowercase 64-hex Ed25519 verifying keys trusted to sign Kamacite proof receipts.
    /// When non-empty, every proof receipt MUST carry a valid Ed25519 signature from one of
    /// these keys bound to the exact normalized `cert_path`, content hash, and `head_sha`.
    #[serde(default)]
    pub trusted_verifier_pubkeys: Vec<String>,
}

impl Default for ProofCertGateConfig {
    fn default() -> Self {
        Self::default_strict()
    }
}

impl ProofCertGateConfig {
    /// Strict fail-closed default configuration matching Wave 41 merge-train policy.
    #[must_use]
    pub fn default_strict() -> Self {
        Self {
            enabled: true,
            diff_base: default_diff_base(),
            fail_on_weaker_drift: true,
            require_kamacite_receipt_for_lean_certs: true,
            trigger_filenames: default_trigger_filenames(),
            require_strict_three_axioms: true,
            enforce_on_enqueue: false,
            trusted_verifier_pubkeys: Vec::new(),
        }
    }

    /// Strict fail-closed configuration that also enforces admission inside
    /// `MergeTrainState::apply` on bare `Enqueue` commands.
    #[must_use]
    pub fn default_enforced() -> Self {
        Self {
            enforce_on_enqueue: true,
            ..Self::default_strict()
        }
    }

    /// Toggle fail-closed enforcement on bare `MergeTrainCommand::Enqueue`.
    #[must_use]
    pub const fn with_enforce_on_enqueue(mut self, enforce: bool) -> Self {
        self.enforce_on_enqueue = enforce;
        self
    }

    /// Configure canonical lowercase 64-hex Ed25519 verifier public keys required for receipts.
    #[must_use]
    pub fn with_trusted_verifier_pubkeys(mut self, pubkeys: Vec<String>) -> Self {
        self.trusted_verifier_pubkeys = pubkeys;
        self
    }

    /// Pure command-line argument specification for `cargo-octet`.
    ///
    /// Never executes any subprocess; imperative shells invoke `cargo-octet` with these args.
    #[must_use]
    pub fn octet_seams_argv(&self) -> Vec<String> {
        let mut args = vec![
            "seams".to_string(),
            "--diff-base".to_string(),
            self.diff_base.clone(),
        ];
        if self.fail_on_weaker_drift {
            args.push("--fail-on-weaker-drift".to_string());
        }
        args
    }

    /// Validates all configuration bounds and safety invariants.
    pub fn validate(&self) -> Result<(), MergeTrainError> {
        validate_ident("vein_gate.diff_base", &self.diff_base).map_err(|err| {
            MergeTrainError::InvalidPolicy {
                field: "vein_gate.diff_base".to_string(),
                reason: err.to_string(),
            }
        })?;
        if self.trigger_filenames.len() > MAX_PROOF_CERT_TRIGGERS {
            return Err(MergeTrainError::InvalidPolicy {
                field: "vein_gate.trigger_filenames".to_string(),
                reason: format!("must contain <= {MAX_PROOF_CERT_TRIGGERS} entries"),
            });
        }
        if self.require_kamacite_receipt_for_lean_certs && self.trigger_filenames.is_empty() {
            return Err(MergeTrainError::InvalidPolicy {
                field: "vein_gate.trigger_filenames".to_string(),
                reason: "at least one proof-certificate filename must be configured".to_string(),
            });
        }
        for filename in &self.trigger_filenames {
            if filename.is_empty()
                || filename.contains('/')
                || filename.contains('\\')
                || filename.contains('\0')
                || filename.chars().any(char::is_control)
                || filename == "."
                || filename == ".."
            {
                return Err(MergeTrainError::InvalidPolicy {
                    field: "vein_gate.trigger_filenames".to_string(),
                    reason: format!("invalid trigger filename '{filename}'"),
                });
            }
        }
        if self.trusted_verifier_pubkeys.len() > MAX_TRUSTED_VERIFIER_PUBKEYS {
            return Err(MergeTrainError::InvalidPolicy {
                field: "vein_gate.trusted_verifier_pubkeys".to_string(),
                reason: format!("must contain <= {MAX_TRUSTED_VERIFIER_PUBKEYS} entries"),
            });
        }
        for pubkey in &self.trusted_verifier_pubkeys {
            if !is_canonical_blake3_hex(pubkey) {
                return Err(MergeTrainError::InvalidPolicy {
                    field: "vein_gate.trusted_verifier_pubkeys".to_string(),
                    reason: format!(
                        "trusted verifier pubkey '{pubkey}' must be canonical lowercase 64-hex Ed25519"
                    ),
                });
            }
        }
        Ok(())
    }

    /// Returns `true` iff `repo_path`'s basename matches a configured proof-certificate filename.
    #[must_use]
    pub fn is_proof_cert_path(&self, repo_path: &str) -> bool {
        let base = path_basename(repo_path);
        self.trigger_filenames.iter().any(|trigger| trigger == base)
    }
}

/// Semantic drift relation reported by Vein / `cargo-octet seams`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DriftRelation {
    #[serde(alias = "strictly_weaker")]
    StrictlyWeaker,
    #[serde(alias = "strictly_stronger")]
    StrictlyStronger,
    Incomparable,
    #[serde(alias = "proven_equivalent")]
    ProvenEquivalent,
    Unknown,
}

impl DriftRelation {
    /// Canonical wire string for this relation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::StrictlyWeaker => "strictly-weaker",
            Self::StrictlyStronger => "strictly-stronger",
            Self::Incomparable => "incomparable",
            Self::ProvenEquivalent => "proven-equivalent",
            Self::Unknown => "unknown",
        }
    }
}

/// Confidence tier for a semantic drift finding.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DriftConfidence {
    High,
    Medium,
    Low,
}

impl DriftConfidence {
    /// Canonical wire string for this confidence tier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::High => "high",
            Self::Medium => "medium",
            Self::Low => "low",
        }
    }
}

/// One normalized semantic drift finding observed on a PR diff.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SemanticDriftObservation {
    pub function_name: String,
    pub file_path: String,
    pub relation: DriftRelation,
    pub confidence: DriftConfidence,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_input_witness: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counterexample: Option<String>,
}

/// Result of running `cargo-octet seams --diff-base <base> --fail-on-weaker-drift`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OctetSeamDriftReport {
    pub diff_base: String,
    pub command_passed: bool,
    pub strictly_weaker_count: usize,
    #[serde(default)]
    pub findings: Vec<SemanticDriftObservation>,
}

/// Chained `compiler-lab validate vein-equiv` audit embedded in a Kamacite receipt.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompilerLabAuditBinding {
    pub passed: bool,
    pub axiom_audit_passed: bool,
    pub cert_blake3: String,
    pub audit_blake3: String,
    pub theorem_count: u64,
    #[serde(default)]
    pub unapproved_axioms: Vec<String>,
}

/// Verified `kamacite.vein-proof-cert-receipt.v1` envelope for one Lean proof certificate.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KamaciteVeinProofCertReceiptV1 {
    pub schema: String,
    pub passed: bool,
    pub cert_path: String,
    pub cert_envelope_blake3: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compiler_lab_audit: Option<CompilerLabAuditBinding>,
}

/// Cryptographic signature and `head_sha` binding attached to a Kamacite proof receipt.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProofCertReceiptSignatureV1 {
    /// Canonical lowercase 64-hex Ed25519 verifying public key.
    pub pubkey_hex: String,
    /// Canonical lowercase 128-hex RFC 8032 Ed25519 signature over
    /// [`canonical_receipt_signing_payload`].
    pub signature_hex: String,
    /// Optional git `head_sha` bound into the signed receipt payload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_sha: Option<String>,
}

/// Cryptographic bindings supplied alongside [`VeinMergeTrainGateInput`] to bind receipts
/// to actual `.lean` certificate bytes on disk/index, `head_sha`, and Ed25519 signatures.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProofCertVerificationBindings {
    /// Exact normalized `cert_path` -> actual BLAKE3 hex digest of the `.lean` file bytes.
    #[serde(default)]
    pub cert_content_blake3: BTreeMap<String, String>,
    /// Exact normalized `cert_path` -> Ed25519 signature and optional `head_sha` binding.
    #[serde(default)]
    pub receipt_signatures: BTreeMap<String, ProofCertReceiptSignatureV1>,
}

/// Complete pure input evaluated by [`VeinMergeTrainGate`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VeinMergeTrainGateInput {
    pub pr_number: u64,
    pub head_sha: String,
    #[serde(default)]
    pub changed_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drift_report: Option<OctetSeamDriftReport>,
    #[serde(default)]
    pub proof_receipts: Vec<KamaciteVeinProofCertReceiptV1>,
}

/// Typed fail-closed rejection reason emitted by [`VeinMergeTrainGate`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum VeinGateRejectionReason {
    InvalidConfig {
        reason: String,
    },
    InputLimitExceeded {
        field: String,
        count: usize,
        max: usize,
    },
    InvalidChangedPath {
        path: String,
    },
    MissingDriftReport,
    DriftScanCommandFailed {
        diff_base: String,
    },
    WeakerSemanticDrift {
        function_name: String,
        file_path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        full_input_witness: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        counterexample: Option<String>,
    },
    ConcreteWitnessDivergence {
        function_name: String,
        file_path: String,
        relation: DriftRelation,
        full_input_witness: String,
    },
    MissingProofCertReceipt {
        cert_path: String,
    },
    InvalidProofCertReceiptSchema {
        cert_path: String,
        actual: String,
    },
    ProofCertReceiptFailed {
        cert_path: String,
    },
    MissingCompilerLabAudit {
        cert_path: String,
    },
    CompilerLabAuditFailed {
        cert_path: String,
        passed: bool,
        axiom_audit_passed: bool,
        unapproved_axioms: Vec<String>,
    },
    InvalidBlake3Digest {
        cert_path: String,
        field: String,
    },
    CertBlake3Mismatch {
        cert_path: String,
        envelope_blake3: String,
        audit_cert_blake3: String,
    },
    ZeroVerifiedTheorems {
        cert_path: String,
    },
    ActualCertContentMismatch {
        cert_path: String,
        actual_blake3: String,
        receipt_blake3: String,
    },
    ReceiptHeadShaMismatch {
        cert_path: String,
        expected_head_sha: String,
        receipt_head_sha: String,
    },
    MissingReceiptSignature {
        cert_path: String,
    },
    UntrustedReceiptVerifier {
        cert_path: String,
        pubkey_hex: String,
    },
    InvalidReceiptSignature {
        cert_path: String,
        reason: String,
    },
}

impl fmt::Display for VeinGateRejectionReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig { reason } => {
                write!(f, "invalid vein merge-train gate configuration: {reason}")
            }
            Self::InputLimitExceeded { field, count, max } => {
                write!(f, "gate input '{field}' count {count} exceeds limit {max}")
            }
            Self::InvalidChangedPath { path } => {
                write!(f, "changed path '{path}' is not a valid repo-relative path")
            }
            Self::MissingDriftReport => {
                write!(
                    f,
                    "missing cargo-octet seams drift report (fail-closed gate)"
                )
            }
            Self::DriftScanCommandFailed { diff_base } => {
                write!(
                    f,
                    "cargo-octet seams --diff-base {diff_base} --fail-on-weaker-drift failed"
                )
            }
            Self::WeakerSemanticDrift {
                function_name,
                file_path,
                full_input_witness,
                counterexample,
            } => {
                write!(
                    f,
                    "strictly-weaker semantic drift in '{function_name}' ({file_path})"
                )?;
                if let Some(witness) = full_input_witness {
                    write!(f, "; full_input_witness={witness:?}")?;
                }
                if let Some(ce) = counterexample {
                    write!(f, "; counterexample={ce}")?;
                }
                Ok(())
            }
            Self::ConcreteWitnessDivergence {
                function_name,
                file_path,
                relation,
                full_input_witness,
            } => write!(
                f,
                "semantic drift ({}) in '{function_name}' ({file_path}) with concrete witness {full_input_witness:?}",
                relation.as_str()
            ),
            Self::MissingProofCertReceipt { cert_path } => write!(
                f,
                "PR modifies '{cert_path}' without a valid {KAMACITE_VEIN_PROOF_CERT_RECEIPT_SCHEMA_V1} receipt"
            ),
            Self::InvalidProofCertReceiptSchema { cert_path, actual } => write!(
                f,
                "proof receipt for '{cert_path}' has schema '{actual}', expected '{KAMACITE_VEIN_PROOF_CERT_RECEIPT_SCHEMA_V1}'"
            ),
            Self::ProofCertReceiptFailed { cert_path } => {
                write!(
                    f,
                    "kamacite proof-certificate receipt for '{cert_path}' did not pass"
                )
            }
            Self::MissingCompilerLabAudit { cert_path } => write!(
                f,
                "kamacite proof receipt for '{cert_path}' is missing chained compiler-lab audit"
            ),
            Self::CompilerLabAuditFailed {
                cert_path,
                passed,
                axiom_audit_passed,
                unapproved_axioms,
            } => write!(
                f,
                "compiler-lab audit for '{cert_path}' failed (passed={passed}, axiom_audit_passed={axiom_audit_passed}, unapproved_axioms={unapproved_axioms:?})"
            ),
            Self::InvalidBlake3Digest { cert_path, field } => write!(
                f,
                "proof receipt for '{cert_path}' has non-canonical BLAKE3 hex in '{field}'"
            ),
            Self::CertBlake3Mismatch {
                cert_path,
                envelope_blake3,
                audit_cert_blake3,
            } => write!(
                f,
                "proof receipt for '{cert_path}' has mismatched cert_blake3 (envelope={envelope_blake3}, audit={audit_cert_blake3})"
            ),
            Self::ZeroVerifiedTheorems { cert_path } => write!(
                f,
                "compiler-lab audit for '{cert_path}' verified zero theorems"
            ),
            Self::ActualCertContentMismatch {
                cert_path,
                actual_blake3,
                receipt_blake3,
            } => write!(
                f,
                "proof receipt for '{cert_path}' does not match actual .lean content BLAKE3 (actual={actual_blake3}, receipt={receipt_blake3})"
            ),
            Self::ReceiptHeadShaMismatch {
                cert_path,
                expected_head_sha,
                receipt_head_sha,
            } => write!(
                f,
                "proof receipt for '{cert_path}' head_sha '{receipt_head_sha}' does not match expected '{expected_head_sha}'"
            ),
            Self::MissingReceiptSignature { cert_path } => write!(
                f,
                "proof receipt for '{cert_path}' is missing required Ed25519 verifier signature"
            ),
            Self::UntrustedReceiptVerifier {
                cert_path,
                pubkey_hex,
            } => write!(
                f,
                "proof receipt for '{cert_path}' was signed by untrusted verifier key '{pubkey_hex}'"
            ),
            Self::InvalidReceiptSignature { cert_path, reason } => write!(
                f,
                "proof receipt for '{cert_path}' has invalid Ed25519 signature: {reason}"
            ),
        }
    }
}

/// Deterministic verdict produced by [`VeinMergeTrainGate::evaluate`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct VeinMergeTrainGateVerdict {
    pub admitted: bool,
    pub gate_digest: String,
    pub touched_cert_files: Vec<String>,
    pub verified_cert_paths: Vec<String>,
    pub rejections: Vec<VeinGateRejectionReason>,
}

/// Pure fail-closed Vein / Octet / Kamacite merge-train gate evaluator.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct VeinMergeTrainGate {
    pub config: ProofCertGateConfig,
}

impl Default for VeinMergeTrainGate {
    fn default() -> Self {
        Self::strict_default()
    }
}

impl VeinMergeTrainGate {
    /// Creates a gate evaluator with an explicit configuration.
    #[must_use]
    pub const fn new(config: ProofCertGateConfig) -> Self {
        Self { config }
    }

    /// Creates a gate evaluator with the strict Wave 41 default configuration.
    #[must_use]
    pub fn strict_default() -> Self {
        Self {
            config: ProofCertGateConfig::default_strict(),
        }
    }

    /// Evaluates `input` fail-closed against `self.config`.
    #[must_use]
    pub fn evaluate(&self, input: &VeinMergeTrainGateInput) -> VeinMergeTrainGateVerdict {
        evaluate_vein_merge_train_gate(&self.config, input)
    }

    /// Evaluates `input` fail-closed against `self.config` with cryptographic content-hash,
    /// `head_sha`, and Ed25519 signature bindings.
    #[must_use]
    pub fn evaluate_with_bindings(
        &self,
        input: &VeinMergeTrainGateInput,
        bindings: &ProofCertVerificationBindings,
    ) -> VeinMergeTrainGateVerdict {
        evaluate_vein_merge_train_gate_with_bindings(&self.config, input, bindings)
    }
}

/// Pure fail-closed evaluation function for the Vein / Octet / Kamacite merge-train gate.
#[must_use]
pub fn evaluate_vein_merge_train_gate(
    config: &ProofCertGateConfig,
    input: &VeinMergeTrainGateInput,
) -> VeinMergeTrainGateVerdict {
    evaluate_vein_merge_train_gate_with_bindings(
        config,
        input,
        &ProofCertVerificationBindings::default(),
    )
}

/// Pure fail-closed evaluation function for the Vein / Octet / Kamacite merge-train gate
/// with cryptographic `.lean` content-hash, `head_sha`, and Ed25519 signature bindings.
#[must_use]
pub fn evaluate_vein_merge_train_gate_with_bindings(
    config: &ProofCertGateConfig,
    input: &VeinMergeTrainGateInput,
    bindings: &ProofCertVerificationBindings,
) -> VeinMergeTrainGateVerdict {
    let mut rejections = Vec::new();
    let mut touched_cert_set = BTreeSet::new();
    let mut verified_cert_paths = Vec::new();

    if let Err(err) = config.validate() {
        rejections.push(VeinGateRejectionReason::InvalidConfig {
            reason: err.to_string(),
        });
    }

    if input.changed_files.len() > MAX_GATE_CHANGED_FILES {
        rejections.push(VeinGateRejectionReason::InputLimitExceeded {
            field: "changed_files".to_string(),
            count: input.changed_files.len(),
            max: MAX_GATE_CHANGED_FILES,
        });
    }
    if input.proof_receipts.len() > MAX_GATE_PROOF_RECEIPTS {
        rejections.push(VeinGateRejectionReason::InputLimitExceeded {
            field: "proof_receipts".to_string(),
            count: input.proof_receipts.len(),
            max: MAX_GATE_PROOF_RECEIPTS,
        });
    }

    for path in &input.changed_files {
        if validate_repo_path("changed_files", path).is_err() {
            rejections.push(VeinGateRejectionReason::InvalidChangedPath { path: path.clone() });
        } else if config.is_proof_cert_path(path) {
            touched_cert_set.insert(path.clone());
        }
    }
    let touched_cert_files: Vec<String> = touched_cert_set.into_iter().collect();

    if config.enabled && rejections.is_empty() {
        if config.fail_on_weaker_drift {
            evaluate_drift_report(input.drift_report.as_ref(), &mut rejections);
        }

        if config.require_kamacite_receipt_for_lean_certs {
            for cert_path in &touched_cert_files {
                if verify_receipt_for_cert(
                    cert_path,
                    &input.head_sha,
                    &input.proof_receipts,
                    config,
                    bindings,
                    &mut rejections,
                ) {
                    verified_cert_paths.push(cert_path.clone());
                }
            }
        }
    }

    let admitted = rejections.is_empty();
    let gate_digest = compute_gate_digest(
        config,
        input,
        admitted,
        &touched_cert_files,
        &verified_cert_paths,
        &rejections,
    );

    VeinMergeTrainGateVerdict {
        admitted,
        gate_digest,
        touched_cert_files,
        verified_cert_paths,
        rejections,
    }
}

fn evaluate_drift_report(
    report: Option<&OctetSeamDriftReport>,
    rejections: &mut Vec<VeinGateRejectionReason>,
) {
    let Some(report) = report else {
        rejections.push(VeinGateRejectionReason::MissingDriftReport);
        return;
    };

    if report.findings.len() > MAX_GATE_DRIFT_FINDINGS {
        rejections.push(VeinGateRejectionReason::InputLimitExceeded {
            field: "drift_report.findings".to_string(),
            count: report.findings.len(),
            max: MAX_GATE_DRIFT_FINDINGS,
        });
        return;
    }

    let mut recorded_weaker = false;

    for finding in &report.findings {
        match finding.relation {
            // Fail closed on ALL StrictlyWeaker findings regardless of confidence tier or witness.
            DriftRelation::StrictlyWeaker => {
                recorded_weaker = true;
                rejections.push(VeinGateRejectionReason::WeakerSemanticDrift {
                    function_name: finding.function_name.clone(),
                    file_path: finding.file_path.clone(),
                    full_input_witness: finding.full_input_witness.clone(),
                    counterexample: finding.counterexample.clone(),
                });
            }
            DriftRelation::Incomparable | DriftRelation::Unknown => {
                if let Some(ref witness) = finding.full_input_witness {
                    rejections.push(VeinGateRejectionReason::ConcreteWitnessDivergence {
                        function_name: finding.function_name.clone(),
                        file_path: finding.file_path.clone(),
                        relation: finding.relation,
                        full_input_witness: witness.clone(),
                    });
                }
            }
            DriftRelation::StrictlyStronger | DriftRelation::ProvenEquivalent => {}
        }
    }

    if report.strictly_weaker_count > 0 && !recorded_weaker {
        rejections.push(VeinGateRejectionReason::WeakerSemanticDrift {
            function_name: "<unspecified>".to_string(),
            file_path: "<drift-report>".to_string(),
            full_input_witness: None,
            counterexample: Some(format!(
                "strictly_weaker_count={} reported without detailed finding",
                report.strictly_weaker_count
            )),
        });
    }

    if !report.command_passed {
        rejections.push(VeinGateRejectionReason::DriftScanCommandFailed {
            diff_base: report.diff_base.clone(),
        });
    }
}

/// Normalize a repo-relative certificate path for exact matching (strips leading `./` only).
fn normalize_cert_path(raw: &str) -> &str {
    let mut trimmed = raw.trim();
    while let Some(stripped) = trimmed.strip_prefix("./") {
        trimmed = stripped;
    }
    trimmed
}

/// Build the deterministic domain-separated byte payload signed by an Ed25519 verifier key
/// for a [`KamaciteVeinProofCertReceiptV1`].
#[must_use]
pub fn canonical_receipt_signing_payload(
    receipt: &KamaciteVeinProofCertReceiptV1,
    head_sha: Option<&str>,
) -> Vec<u8> {
    let mut out = Vec::new();
    let push_str = |buf: &mut Vec<u8>, s: &str| {
        let len = u64::try_from(s.len()).unwrap_or(u64::MAX);
        buf.extend_from_slice(&len.to_le_bytes());
        buf.extend_from_slice(s.as_bytes());
    };
    push_str(&mut out, KAMACITE_RECEIPT_SIGNATURE_DOMAIN_V1);
    push_str(&mut out, &receipt.schema);
    out.push(u8::from(receipt.passed));
    push_str(&mut out, normalize_cert_path(&receipt.cert_path));
    push_str(&mut out, &receipt.cert_envelope_blake3);
    match head_sha {
        Some(sha) => {
            out.push(1);
            push_str(&mut out, sha);
        }
        None => out.push(0),
    }
    match &receipt.compiler_lab_audit {
        Some(audit) => {
            out.push(1);
            out.push(u8::from(audit.passed));
            out.push(u8::from(audit.axiom_audit_passed));
            push_str(&mut out, &audit.cert_blake3);
            push_str(&mut out, &audit.audit_blake3);
            out.extend_from_slice(&audit.theorem_count.to_le_bytes());
            let axiom_count = u64::try_from(audit.unapproved_axioms.len()).unwrap_or(u64::MAX);
            out.extend_from_slice(&axiom_count.to_le_bytes());
            for ax in &audit.unapproved_axioms {
                push_str(&mut out, ax);
            }
        }
        None => out.push(0),
    }
    out
}

fn decode_lower_hex_fixed<const N: usize>(hex: &str) -> Option<[u8; N]> {
    if hex.len() != N * 2 {
        return None;
    }
    let bytes = hex.as_bytes();
    let mut out = [0u8; N];
    let nibble = |b: u8| -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            _ => None,
        }
    };
    for (i, slot) in out.iter_mut().enumerate() {
        let hi = nibble(bytes[i * 2])?;
        let lo = nibble(bytes[i * 2 + 1])?;
        *slot = (hi << 4) | lo;
    }
    Some(out)
}

fn verify_receipt_for_cert(
    cert_path: &str,
    expected_head_sha: &str,
    receipts: &[KamaciteVeinProofCertReceiptV1],
    config: &ProofCertGateConfig,
    bindings: &ProofCertVerificationBindings,
    rejections: &mut Vec<VeinGateRejectionReason>,
) -> bool {
    let norm_cert_path = normalize_cert_path(cert_path);
    // Strict exact normalized path match ONLY — never allow basename fallback spoofing.
    let matched = receipts
        .iter()
        .find(|receipt| normalize_cert_path(&receipt.cert_path) == norm_cert_path);

    let Some(receipt) = matched else {
        rejections.push(VeinGateRejectionReason::MissingProofCertReceipt {
            cert_path: cert_path.to_string(),
        });
        return false;
    };

    let before = rejections.len();

    if receipt.schema != KAMACITE_VEIN_PROOF_CERT_RECEIPT_SCHEMA_V1 {
        rejections.push(VeinGateRejectionReason::InvalidProofCertReceiptSchema {
            cert_path: cert_path.to_string(),
            actual: receipt.schema.clone(),
        });
    }

    if !receipt.passed {
        rejections.push(VeinGateRejectionReason::ProofCertReceiptFailed {
            cert_path: cert_path.to_string(),
        });
    }

    let envelope_valid = is_canonical_blake3_hex(&receipt.cert_envelope_blake3);
    if !envelope_valid {
        rejections.push(VeinGateRejectionReason::InvalidBlake3Digest {
            cert_path: cert_path.to_string(),
            field: "cert_envelope_blake3".to_string(),
        });
    }

    let Some(ref audit) = receipt.compiler_lab_audit else {
        rejections.push(VeinGateRejectionReason::MissingCompilerLabAudit {
            cert_path: cert_path.to_string(),
        });
        return false;
    };

    let has_unapproved = config.require_strict_three_axioms && !audit.unapproved_axioms.is_empty();
    if !audit.passed || !audit.axiom_audit_passed || has_unapproved {
        rejections.push(VeinGateRejectionReason::CompilerLabAuditFailed {
            cert_path: cert_path.to_string(),
            passed: audit.passed,
            axiom_audit_passed: audit.axiom_audit_passed,
            unapproved_axioms: audit.unapproved_axioms.clone(),
        });
    }

    let audit_cert_valid = is_canonical_blake3_hex(&audit.cert_blake3);
    if !audit_cert_valid {
        rejections.push(VeinGateRejectionReason::InvalidBlake3Digest {
            cert_path: cert_path.to_string(),
            field: "compiler_lab_audit.cert_blake3".to_string(),
        });
    }

    if !is_canonical_blake3_hex(&audit.audit_blake3) {
        rejections.push(VeinGateRejectionReason::InvalidBlake3Digest {
            cert_path: cert_path.to_string(),
            field: "compiler_lab_audit.audit_blake3".to_string(),
        });
    }

    if envelope_valid && audit_cert_valid && audit.cert_blake3 != receipt.cert_envelope_blake3 {
        rejections.push(VeinGateRejectionReason::CertBlake3Mismatch {
            cert_path: cert_path.to_string(),
            envelope_blake3: receipt.cert_envelope_blake3.clone(),
            audit_cert_blake3: audit.cert_blake3.clone(),
        });
    }

    if audit.theorem_count == 0 {
        rejections.push(VeinGateRejectionReason::ZeroVerifiedTheorems {
            cert_path: cert_path.to_string(),
        });
    }

    // Bind receipt digests to the actual `.lean` certificate bytes when supplied by caller.
    if let Some(actual_blake3) = bindings
        .cert_content_blake3
        .get(norm_cert_path)
        .or_else(|| bindings.cert_content_blake3.get(cert_path))
    {
        if !is_canonical_blake3_hex(actual_blake3) {
            rejections.push(VeinGateRejectionReason::InvalidBlake3Digest {
                cert_path: cert_path.to_string(),
                field: "actual_cert_blake3".to_string(),
            });
        } else if receipt.cert_envelope_blake3 != *actual_blake3
            || audit.cert_blake3 != *actual_blake3
        {
            rejections.push(VeinGateRejectionReason::ActualCertContentMismatch {
                cert_path: cert_path.to_string(),
                actual_blake3: actual_blake3.clone(),
                receipt_blake3: receipt.cert_envelope_blake3.clone(),
            });
        }
    }

    // Bind receipt `head_sha` and verify Ed25519 verifier signature when pubkeys or signatures exist.
    let sig_binding = bindings
        .receipt_signatures
        .get(norm_cert_path)
        .or_else(|| bindings.receipt_signatures.get(cert_path));

    let require_sig = !config.trusted_verifier_pubkeys.is_empty();
    match sig_binding {
        None => {
            if require_sig {
                rejections.push(VeinGateRejectionReason::MissingReceiptSignature {
                    cert_path: cert_path.to_string(),
                });
            }
        }
        Some(sig) => {
            if let Some(ref receipt_head_sha) = sig.head_sha {
                if !expected_head_sha.is_empty() && receipt_head_sha != expected_head_sha {
                    rejections.push(VeinGateRejectionReason::ReceiptHeadShaMismatch {
                        cert_path: cert_path.to_string(),
                        expected_head_sha: expected_head_sha.to_string(),
                        receipt_head_sha: receipt_head_sha.clone(),
                    });
                }
            } else if require_sig && !expected_head_sha.is_empty() {
                rejections.push(VeinGateRejectionReason::ReceiptHeadShaMismatch {
                    cert_path: cert_path.to_string(),
                    expected_head_sha: expected_head_sha.to_string(),
                    receipt_head_sha: "<missing>".to_string(),
                });
            }

            if require_sig
                && !config
                    .trusted_verifier_pubkeys
                    .iter()
                    .any(|pk| pk == &sig.pubkey_hex)
            {
                rejections.push(VeinGateRejectionReason::UntrustedReceiptVerifier {
                    cert_path: cert_path.to_string(),
                    pubkey_hex: sig.pubkey_hex.clone(),
                });
            } else {
                match (
                    decode_lower_hex_fixed::<32>(&sig.pubkey_hex),
                    decode_lower_hex_fixed::<64>(&sig.signature_hex),
                ) {
                    (Some(pk_bytes), Some(sig_bytes)) => {
                        let payload =
                            canonical_receipt_signing_payload(receipt, sig.head_sha.as_deref());
                        if let Err(reason) =
                            ed25519_verify::verify_strict(&pk_bytes, &payload, &sig_bytes)
                        {
                            rejections.push(VeinGateRejectionReason::InvalidReceiptSignature {
                                cert_path: cert_path.to_string(),
                                reason: reason.to_string(),
                            });
                        }
                    }
                    (None, _) => {
                        rejections.push(VeinGateRejectionReason::InvalidReceiptSignature {
                            cert_path: cert_path.to_string(),
                            reason: "verifier pubkey_hex must be canonical lowercase 64-hex"
                                .to_string(),
                        });
                    }
                    (_, None) => {
                        rejections.push(VeinGateRejectionReason::InvalidReceiptSignature {
                            cert_path: cert_path.to_string(),
                            reason: "signature_hex must be canonical lowercase 128-hex".to_string(),
                        });
                    }
                }
            }
        }
    }

    rejections.len() == before
}

/// Pure parser turning `vein --find-semantic-drift --json`, `vein --find-nickel-drift --json`,
/// `vein guard --json`, or `cargo-octet seams --json` output into an [`OctetSeamDriftReport`].
///
/// # Errors
/// Returns a diagnostic if `raw_json` is malformed JSON or missing expected structure.
pub fn parse_vein_drift_report_json(
    diff_base: &str,
    command_passed: bool,
    raw_json: &str,
) -> Result<OctetSeamDriftReport, String> {
    let value: serde_json::Value =
        serde_json::from_str(raw_json).map_err(|err| format!("invalid drift JSON: {err}"))?;
    let obj = value
        .as_object()
        .ok_or_else(|| "drift JSON root must be an object".to_string())?;

    let mut strictly_weaker_count = obj
        .get("strictly_weaker_count")
        .or_else(|| obj.get("weaker_drift_count"))
        .and_then(serde_json::Value::as_u64)
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(0);

    let root_file_path = obj
        .get("file")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("<unknown>");

    let mut findings = Vec::new();
    if let Some(arr) = obj.get("findings").and_then(serde_json::Value::as_array) {
        for item in arr {
            let kind = item
                .get("kind")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let relation = match item
                .get("relation")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("unknown")
            {
                "strictly-weaker" | "strictly_weaker" => DriftRelation::StrictlyWeaker,
                "strictly-stronger" | "strictly_stronger" => DriftRelation::StrictlyStronger,
                "incomparable" => DriftRelation::Incomparable,
                "proven-equivalent" | "proven_equivalent" => DriftRelation::ProvenEquivalent,
                _ if kind == "weaker-drift" => DriftRelation::StrictlyWeaker,
                _ => DriftRelation::Unknown,
            };

            let high_confidence = item
                .get("high_confidence")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(kind == "weaker-drift");
            let confidence = if high_confidence {
                DriftConfidence::High
            } else {
                match item.get("confidence").and_then(serde_json::Value::as_str) {
                    Some("high") => DriftConfidence::High,
                    Some("medium") => DriftConfidence::Medium,
                    _ => DriftConfidence::Low,
                }
            };

            let function_name = item
                .get("shared_names")
                .and_then(serde_json::Value::as_array)
                .and_then(|names| names.first())
                .and_then(serde_json::Value::as_str)
                .or_else(|| {
                    item.get("function_name")
                        .and_then(serde_json::Value::as_str)
                })
                .or_else(|| item.get("drift_symbol").and_then(serde_json::Value::as_str))
                .or_else(|| item.get("symbol").and_then(serde_json::Value::as_str))
                .unwrap_or("<anonymous>")
                .to_string();

            let file_path = item
                .get("drift_sites")
                .and_then(serde_json::Value::as_array)
                .and_then(|sites| sites.first())
                .and_then(|site| site.get("path"))
                .and_then(serde_json::Value::as_str)
                .or_else(|| item.get("file_path").and_then(serde_json::Value::as_str))
                .or_else(|| item.get("drift_path").and_then(serde_json::Value::as_str))
                .or_else(|| item.get("path").and_then(serde_json::Value::as_str))
                .unwrap_or(root_file_path)
                .to_string();

            let full_input_witness = item
                .get("full_input_witness")
                .and_then(serde_json::Value::as_str)
                .or_else(|| item.get("witness").and_then(serde_json::Value::as_str))
                .filter(|witness| !witness.is_empty())
                .map(ToString::to_string);
            let counterexample = item
                .get("counterexample")
                .and_then(serde_json::Value::as_str)
                .or_else(|| {
                    (kind == "weaker-drift")
                        .then(|| item.get("message").and_then(serde_json::Value::as_str))
                        .flatten()
                })
                .map(ToString::to_string);

            findings.push(SemanticDriftObservation {
                function_name,
                file_path,
                relation,
                confidence,
                full_input_witness,
                counterexample,
            });
        }
    }

    if let Some(diags) = obj.get("diagnostics").and_then(serde_json::Value::as_array) {
        for diag in diags {
            let rule_id = diag
                .get("rule_id")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let message = diag
                .get("message")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let is_weaker_diag = rule_id == "octet.seams.raw_domain_validator"
                || rule_id == "octet.seams.raw_domain_string_field"
                || (rule_id == "vein/semantic-drift"
                    && (message.contains("strictly weaker")
                        || message.contains("strictly-weaker")));
            if !is_weaker_diag {
                continue;
            }
            strictly_weaker_count = strictly_weaker_count.saturating_add(1);
            let function_name = diag
                .get("symbol")
                .and_then(serde_json::Value::as_str)
                .or_else(|| {
                    diag.get("function_name")
                        .and_then(serde_json::Value::as_str)
                })
                .unwrap_or("<anonymous>")
                .to_string();
            let file_path = diag
                .get("path")
                .and_then(serde_json::Value::as_str)
                .or_else(|| diag.get("file_path").and_then(serde_json::Value::as_str))
                .unwrap_or(root_file_path)
                .to_string();
            let full_input_witness = diag
                .get("full_input_witness")
                .and_then(serde_json::Value::as_str)
                .filter(|witness| !witness.is_empty())
                .map(ToString::to_string);
            let counterexample = if message.is_empty() {
                None
            } else {
                Some(message.to_string())
            };
            findings.push(SemanticDriftObservation {
                function_name,
                file_path,
                relation: DriftRelation::StrictlyWeaker,
                confidence: DriftConfidence::High,
                full_input_witness,
                counterexample,
            });
        }
    }

    Ok(OctetSeamDriftReport {
        diff_base: diff_base.to_string(),
        command_passed,
        strictly_weaker_count,
        findings,
    })
}

/// Pure parser turning a `kamacite-validate validate-vein-proof-cert --compiler-lab-audit`
/// JSON output envelope into a [`KamaciteVeinProofCertReceiptV1`].
///
/// Supports both the flat [`KamaciteVeinProofCertReceiptV1`] representation and the nested
/// Kamacite CLI output (`{ "passed": true, "receipt": { "schema": ..., "cert_envelope": ...,
/// "compiler_lab_audit": ... } }`).
///
/// # Errors
/// Returns a diagnostic if `raw_json` is malformed JSON or missing required envelope fields.
pub fn parse_kamacite_receipt_json(
    cert_path: &str,
    raw_json: &str,
) -> Result<KamaciteVeinProofCertReceiptV1, String> {
    if let Ok(direct) = serde_json::from_str::<KamaciteVeinProofCertReceiptV1>(raw_json) {
        return Ok(direct);
    }

    let value: serde_json::Value = serde_json::from_str(raw_json)
        .map_err(|err| format!("invalid kamacite receipt JSON: {err}"))?;
    let root = value
        .as_object()
        .ok_or_else(|| "kamacite receipt JSON root must be an object".to_string())?;

    let passed = root
        .get("passed")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);

    let receipt = root
        .get("receipt")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| "kamacite receipt JSON missing 'receipt' object".to_string())?;

    let schema = receipt
        .get("schema")
        .or_else(|| receipt.get("schema_version"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_string();

    let cert_envelope_blake3 = receipt
        .get("cert_envelope")
        .and_then(|env| env.get("source_identity"))
        .and_then(|id| id.get("hex"))
        .and_then(serde_json::Value::as_str)
        .or_else(|| {
            receipt
                .get("cert_envelope_blake3")
                .and_then(serde_json::Value::as_str)
        })
        .unwrap_or("")
        .to_string();

    let compiler_lab_audit = receipt
        .get("compiler_lab_audit")
        .and_then(serde_json::Value::as_object)
        .map(|audit| {
            let audit_passed = audit
                .get("passed")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            let axiom_audit_passed = audit
                .get("axiom_audit_passed")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            let cert_blake3 = audit
                .get("cert_blake3")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .to_string();
            let audit_blake3 = audit
                .get("audit_blake3")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .to_string();
            let theorem_count = audit
                .get("theorem_count")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            let unapproved_axioms = audit
                .get("unapproved_axioms")
                .and_then(serde_json::Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(serde_json::Value::as_str)
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default();
            CompilerLabAuditBinding {
                passed: audit_passed,
                axiom_audit_passed,
                cert_blake3,
                audit_blake3,
                theorem_count,
                unapproved_axioms,
            }
        });

    Ok(KamaciteVeinProofCertReceiptV1 {
        schema,
        passed,
        cert_path: cert_path.to_string(),
        cert_envelope_blake3,
        compiler_lab_audit,
    })
}

/// Parse both a [`KamaciteVeinProofCertReceiptV1`] and any attached Ed25519 signature /
/// `head_sha` binding (`verifier_pubkey_hex`, `signature_hex`, `head_sha`) from JSON.
///
/// # Errors
/// Returns a diagnostic if `raw_json` is malformed JSON or missing required envelope fields.
pub fn parse_kamacite_receipt_with_bindings_json(
    cert_path: &str,
    raw_json: &str,
) -> Result<
    (
        KamaciteVeinProofCertReceiptV1,
        Option<ProofCertReceiptSignatureV1>,
    ),
    String,
> {
    let receipt = parse_kamacite_receipt_json(cert_path, raw_json)?;
    let value: serde_json::Value = serde_json::from_str(raw_json)
        .map_err(|err| format!("invalid kamacite receipt JSON: {err}"))?;
    let root = value
        .as_object()
        .ok_or_else(|| "kamacite receipt JSON root must be an object".to_string())?;
    let nested = root.get("receipt").and_then(serde_json::Value::as_object);

    let lookup_str = |key: &str| -> Option<String> {
        root.get(key)
            .and_then(serde_json::Value::as_str)
            .or_else(|| {
                nested
                    .and_then(|obj| obj.get(key))
                    .and_then(serde_json::Value::as_str)
            })
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    };

    let head_sha = lookup_str("head_sha");
    let pubkey_hex = lookup_str("verifier_pubkey_hex").or_else(|| lookup_str("pubkey_hex"));
    let signature_hex = lookup_str("signature_hex").or_else(|| lookup_str("ed25519_signature_hex"));

    let sig_binding = match (pubkey_hex, signature_hex) {
        (Some(pk), Some(sig)) => Some(ProofCertReceiptSignatureV1 {
            pubkey_hex: pk,
            signature_hex: sig,
            head_sha,
        }),
        (Some(pk), None) => Some(ProofCertReceiptSignatureV1 {
            pubkey_hex: pk,
            signature_hex: String::new(),
            head_sha,
        }),
        (None, Some(sig)) => Some(ProofCertReceiptSignatureV1 {
            pubkey_hex: String::new(),
            signature_hex: sig,
            head_sha,
        }),
        (None, None) => None,
    };

    Ok((receipt, sig_binding))
}

fn path_basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn hash_str(hasher: &mut blake3::Hasher, value: &str) {
    let len = u64::try_from(value.len()).unwrap_or(u64::MAX);
    hasher.update(&len.to_le_bytes());
    hasher.update(value.as_bytes());
}

fn compute_gate_digest(
    config: &ProofCertGateConfig,
    input: &VeinMergeTrainGateInput,
    admitted: bool,
    touched_cert_files: &[String],
    verified_cert_paths: &[String],
    rejections: &[VeinGateRejectionReason],
) -> String {
    let mut hasher = blake3::Hasher::new();
    hash_str(&mut hasher, VEIN_MERGE_TRAIN_GATE_DOMAIN_V1);
    hasher.update(&input.pr_number.to_le_bytes());
    hash_str(&mut hasher, &input.head_sha);
    hash_str(&mut hasher, &config.diff_base);
    hasher.update(&[u8::from(config.enabled)]);
    hasher.update(&[u8::from(config.fail_on_weaker_drift)]);
    hasher.update(&[u8::from(config.require_kamacite_receipt_for_lean_certs)]);
    hasher.update(&[u8::from(admitted)]);
    for path in touched_cert_files {
        hash_str(&mut hasher, path);
    }
    for path in verified_cert_paths {
        hash_str(&mut hasher, path);
    }
    for rejection in rejections {
        hash_str(&mut hasher, &rejection.to_string());
    }
    hasher.finalize().to_hex().to_string()
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;

    fn hex64(ch: char) -> String {
        core::iter::repeat_n(ch, 64).collect()
    }

    fn clean_drift_report() -> OctetSeamDriftReport {
        OctetSeamDriftReport {
            diff_base: DEFAULT_OCTET_SEAMS_DIFF_BASE.to_string(),
            command_passed: true,
            strictly_weaker_count: 0,
            findings: vec![],
        }
    }

    fn valid_kamacite_receipt(cert_path: &str) -> KamaciteVeinProofCertReceiptV1 {
        let cert_hex = hex64('a');
        let audit_hex = hex64('b');
        KamaciteVeinProofCertReceiptV1 {
            schema: KAMACITE_VEIN_PROOF_CERT_RECEIPT_SCHEMA_V1.to_string(),
            passed: true,
            cert_path: cert_path.to_string(),
            cert_envelope_blake3: cert_hex.clone(),
            compiler_lab_audit: Some(CompilerLabAuditBinding {
                passed: true,
                axiom_audit_passed: true,
                cert_blake3: cert_hex,
                audit_blake3: audit_hex,
                theorem_count: 2,
                unapproved_axioms: vec![],
            }),
        }
    }

    #[test]
    fn default_strict_config_builds_expected_octet_seams_argv() {
        let cfg = ProofCertGateConfig::default_strict();
        assert!(cfg.validate().is_ok());
        assert_eq!(
            cfg.octet_seams_argv(),
            vec![
                "seams".to_string(),
                "--diff-base".to_string(),
                "origin/main".to_string(),
                "--fail-on-weaker-drift".to_string(),
            ]
        );
    }

    #[test]
    fn rejects_pr_introducing_weaker_semantic_drift_with_concrete_witness() {
        let gate = VeinMergeTrainGate::strict_default();
        let witness = "b3:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
        let input = VeinMergeTrainGateInput {
            pr_number: 41,
            head_sha: hex64('c'),
            changed_files: vec!["crates/kiln-types/src/lib.rs".to_string()],
            drift_report: Some(OctetSeamDriftReport {
                diff_base: "origin/main".to_string(),
                command_passed: false,
                strictly_weaker_count: 1,
                findings: vec![SemanticDriftObservation {
                    function_name: "is_valid_b3_digest".to_string(),
                    file_path: "crates/kiln-types/src/lib.rs".to_string(),
                    relation: DriftRelation::StrictlyWeaker,
                    confidence: DriftConfidence::High,
                    full_input_witness: Some(witness.to_string()),
                    counterexample: Some("b = 65 ('A')".to_string()),
                }],
            }),
            proof_receipts: vec![],
        };

        let verdict = gate.evaluate(&input);
        assert!(!verdict.admitted);
        assert!(verdict.rejections.iter().any(|r| matches!(
            r,
            VeinGateRejectionReason::WeakerSemanticDrift {
                function_name,
                full_input_witness: Some(w),
                ..
            } if function_name == "is_valid_b3_digest" && w == witness
        )));
        assert!(is_canonical_blake3_hex(&verdict.gate_digest));
    }

    #[test]
    fn rejects_fail_closed_when_drift_report_is_missing() {
        let gate = VeinMergeTrainGate::strict_default();
        let input = VeinMergeTrainGateInput {
            pr_number: 42,
            head_sha: hex64('d'),
            changed_files: vec!["crates/kiln-review-core/src/lib.rs".to_string()],
            drift_report: None,
            proof_receipts: vec![],
        };

        let verdict = gate.evaluate(&input);
        assert!(!verdict.admitted);
        assert_eq!(
            verdict.rejections,
            vec![VeinGateRejectionReason::MissingDriftReport]
        );
    }

    #[test]
    fn rejects_pr_touching_equiv_certs_without_chained_kamacite_receipt() {
        let gate = VeinMergeTrainGate::strict_default();
        let input = VeinMergeTrainGateInput {
            pr_number: 43,
            head_sha: hex64('e'),
            changed_files: vec!["lean/EquivCerts.lean".to_string()],
            drift_report: Some(clean_drift_report()),
            proof_receipts: vec![],
        };

        let verdict = gate.evaluate(&input);
        assert!(!verdict.admitted);
        assert_eq!(
            verdict.touched_cert_files,
            vec!["lean/EquivCerts.lean".to_string()]
        );
        assert_eq!(
            verdict.rejections,
            vec![VeinGateRejectionReason::MissingProofCertReceipt {
                cert_path: "lean/EquivCerts.lean".to_string(),
            }]
        );
    }

    #[test]
    fn admits_pr_touching_equiv_certs_with_valid_chained_kamacite_and_compiler_lab_receipt() {
        let gate = VeinMergeTrainGate::strict_default();
        let input = VeinMergeTrainGateInput {
            pr_number: 44,
            head_sha: hex64('f'),
            changed_files: vec![
                "lean/EquivCerts.lean".to_string(),
                "lean/RustNickelEquivCerts.lean".to_string(),
            ],
            drift_report: Some(clean_drift_report()),
            proof_receipts: vec![
                valid_kamacite_receipt("lean/EquivCerts.lean"),
                valid_kamacite_receipt("lean/RustNickelEquivCerts.lean"),
            ],
        };

        let verdict = gate.evaluate(&input);
        assert!(
            verdict.admitted,
            "unexpected rejections: {:?}",
            verdict.rejections
        );
        assert_eq!(verdict.verified_cert_paths.len(), 2);
        assert!(verdict.rejections.is_empty());
    }

    #[test]
    fn rejects_mismatched_cert_blake3_or_failed_axiom_audit() {
        let gate = VeinMergeTrainGate::strict_default();
        let mut bad_receipt = valid_kamacite_receipt("EquivCerts.lean");
        if let Some(ref mut audit) = bad_receipt.compiler_lab_audit {
            audit.cert_blake3 = hex64('9');
            audit.axiom_audit_passed = false;
            audit.unapproved_axioms = vec!["sorryAx".to_string()];
        }

        let input = VeinMergeTrainGateInput {
            pr_number: 45,
            head_sha: hex64('1'),
            changed_files: vec!["EquivCerts.lean".to_string()],
            drift_report: Some(clean_drift_report()),
            proof_receipts: vec![bad_receipt],
        };

        let verdict = gate.evaluate(&input);
        assert!(!verdict.admitted);
        assert!(verdict.rejections.iter().any(|r| matches!(
            r,
            VeinGateRejectionReason::CompilerLabAuditFailed {
                axiom_audit_passed: false,
                ..
            }
        )));
        assert!(
            verdict
                .rejections
                .iter()
                .any(|r| matches!(r, VeinGateRejectionReason::CertBlake3Mismatch { .. }))
        );
    }

    #[test]
    fn parses_real_vein_drift_json_and_nested_kamacite_receipt_json() -> Result<(), String> {
        let drift_json = r#"{
            "strictly_weaker_count": 1,
            "findings": [
                {
                    "shared_names": ["is_blake3_hex"],
                    "relation": "strictly-weaker",
                    "high_confidence": true,
                    "full_input_witness": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
                    "counterexample": "b = 65 ('A')",
                    "drift_sites": [{ "path": "crates/foo/src/lib.rs" }]
                }
            ]
        }"#;
        let report = parse_vein_drift_report_json("origin/main", false, drift_json)?;
        assert_eq!(report.strictly_weaker_count, 1);
        assert_eq!(report.findings.len(), 1);
        let first = report
            .findings
            .first()
            .ok_or_else(|| "expected at least one parsed drift finding".to_string())?;
        assert_eq!(first.function_name, "is_blake3_hex");
        assert_eq!(first.confidence, DriftConfidence::High);

        let cert_hex = hex64('a');
        let audit_hex = hex64('b');
        let kamacite_json = format!(
            r#"{{
                "passed": true,
                "receipt": {{
                    "schema": "{KAMACITE_VEIN_PROOF_CERT_RECEIPT_SCHEMA_V1}",
                    "cert_envelope": {{
                        "source_identity": {{ "hex": "{cert_hex}" }}
                    }},
                    "compiler_lab_audit": {{
                        "passed": true,
                        "axiom_audit_passed": true,
                        "cert_blake3": "{cert_hex}",
                        "audit_blake3": "{audit_hex}",
                        "theorem_count": 3,
                        "unapproved_axioms": []
                    }}
                }}
            }}"#
        );
        let receipt = parse_kamacite_receipt_json("lean/EquivCerts.lean", &kamacite_json)?;
        let verdict = VeinMergeTrainGate::strict_default().evaluate(&VeinMergeTrainGateInput {
            pr_number: 46,
            head_sha: hex64('2'),
            changed_files: vec!["lean/EquivCerts.lean".to_string()],
            drift_report: Some(clean_drift_report()),
            proof_receipts: vec![receipt],
        });
        assert!(
            verdict.admitted,
            "unexpected rejections: {:?}",
            verdict.rejections
        );
        Ok(())
    }

    #[test]
    fn parses_vein_guard_and_octet_seams_v1_reports() -> Result<(), String> {
        let guard_json = r#"{
            "mode": "guard",
            "schema_version": 1,
            "file": "src/bad.rs",
            "weaker_drift_count": 1,
            "findings": [
                {
                    "kind": "weaker-drift",
                    "symbol": "is_blake3_hex",
                    "full_input_witness": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
                    "message": "strictly weaker than canonical is_blake3_hex"
                }
            ]
        }"#;
        let guard_report = parse_vein_drift_report_json("HEAD", false, guard_json)?;
        assert_eq!(guard_report.strictly_weaker_count, 1);
        assert_eq!(guard_report.findings.len(), 1);
        let guard_finding = guard_report
            .findings
            .first()
            .ok_or_else(|| "expected guard finding".to_string())?;
        assert_eq!(guard_finding.function_name, "is_blake3_hex");
        assert_eq!(guard_finding.file_path, "src/bad.rs");
        assert_eq!(guard_finding.relation, DriftRelation::StrictlyWeaker);
        assert_eq!(guard_finding.confidence, DriftConfidence::High);
        assert!(guard_finding.full_input_witness.is_some());

        let octet_json = r#"{
            "schema_version": "octet-seams/v1",
            "diagnostics": [
                {
                    "rule_id": "octet.seams.raw_domain_validator",
                    "path": "src/bad.rs",
                    "symbol": "is_blake3_hex",
                    "message": "ad-hoc domain validator reimplements fleet_core::is_blake3_hex"
                }
            ]
        }"#;
        let octet_report = parse_vein_drift_report_json("HEAD", false, octet_json)?;
        assert_eq!(octet_report.strictly_weaker_count, 1);
        assert_eq!(octet_report.findings.len(), 1);
        let octet_finding = octet_report
            .findings
            .first()
            .ok_or_else(|| "expected octet raw validator finding".to_string())?;
        assert_eq!(octet_finding.function_name, "is_blake3_hex");
        assert_eq!(octet_finding.file_path, "src/bad.rs");
        assert_eq!(octet_finding.relation, DriftRelation::StrictlyWeaker);
        assert_eq!(octet_finding.confidence, DriftConfidence::High);

        let raw_domain_field_json = r#"{
            "schema_version": "octet-seams/v1",
            "diagnostics": [
                {
                    "rule_id": "octet.seams.raw_domain_string_field",
                    "path": "crates/kiln-types/src/request.rs",
                    "symbol": "DeployRequest::digest",
                    "message": "struct field 'digest: String' should use canonical Blake3Hex newtype"
                }
            ]
        }"#;
        let field_report = parse_vein_drift_report_json("HEAD", false, raw_domain_field_json)?;
        assert_eq!(field_report.strictly_weaker_count, 1);
        assert_eq!(field_report.findings.len(), 1);
        let field_finding = field_report
            .findings
            .first()
            .ok_or_else(|| "expected raw_domain_string_field finding".to_string())?;
        assert_eq!(field_finding.function_name, "DeployRequest::digest");
        assert_eq!(field_finding.file_path, "crates/kiln-types/src/request.rs");
        assert_eq!(field_finding.relation, DriftRelation::StrictlyWeaker);
        assert_eq!(field_finding.confidence, DriftConfidence::High);
        assert!(
            field_finding
                .counterexample
                .as_deref()
                .is_some_and(|msg| msg.contains("Blake3Hex"))
        );
        Ok(())
    }

    #[test]
    fn parses_vein_find_nickel_drift_json_and_blocks_gate_with_witness() -> Result<(), String> {
        let witness = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
        let nickel_drift_json = format!(
            r#"{{
                "mode": "find-nickel-drift",
                "contracts_extracted": 14,
                "pairs_compared": 2,
                "equivalent_count": 1,
                "strictly_weaker_count": 1,
                "incomparable_count": 0,
                "findings": [
                    {{
                        "canonical_repo": "kiln",
                        "canonical_path": "config/canonical.ncl",
                        "canonical_symbol": "Blake3Hex",
                        "canonical_line": 12,
                        "canonical_regex": "^[0-9a-f]{{64}}$",
                        "drift_repo": "kiln",
                        "drift_path": "config/field-contracts.ncl",
                        "drift_symbol": "HexIdentity",
                        "drift_line": 116,
                        "drift_regex": "^[0-9a-fA-F]{{64}}$",
                        "relation": "strictly-weaker",
                        "shared_stems": ["hex"],
                        "witness": "{witness}",
                        "high_confidence": true
                    }}
                ]
            }}"#
        );

        let report = parse_vein_drift_report_json("HEAD", false, &nickel_drift_json)?;
        assert_eq!(report.strictly_weaker_count, 1);
        assert_eq!(report.findings.len(), 1);
        let finding = report
            .findings
            .first()
            .ok_or_else(|| "expected nickel drift finding".to_string())?;
        assert_eq!(finding.function_name, "HexIdentity");
        assert_eq!(finding.file_path, "config/field-contracts.ncl");
        assert_eq!(finding.relation, DriftRelation::StrictlyWeaker);
        assert_eq!(finding.confidence, DriftConfidence::High);
        assert_eq!(finding.full_input_witness.as_deref(), Some(witness));

        let verdict = VeinMergeTrainGate::strict_default().evaluate(&VeinMergeTrainGateInput {
            pr_number: 47,
            head_sha: hex64('3'),
            changed_files: vec!["config/field-contracts.ncl".to_string()],
            drift_report: Some(report),
            proof_receipts: vec![],
        });
        assert!(!verdict.admitted);
        assert!(verdict.rejections.iter().any(|r| matches!(
            r,
            VeinGateRejectionReason::WeakerSemanticDrift {
                function_name,
                file_path,
                full_input_witness: Some(w),
                ..
            } if function_name == "HexIdentity"
                && file_path == "config/field-contracts.ncl"
                && w == witness
        )));
        let playbook = super::super::playbook::build_mneme_playbook_entries(&verdict);
        assert!(playbook.iter().any(|entry| {
            entry.rule == "vein.weaker_semantic_drift"
                && entry.failing_input_witness.as_deref() == Some(witness)
                && entry.affected_files == vec!["config/field-contracts.ncl".to_string()]
        }));
        Ok(())
    }

    #[test]
    fn rejects_basename_collision_wrong_actual_content_hash_and_missing_or_forged_ed25519_sig() {
        let cert_path = "crates/security/EquivCerts.lean";
        let spoofed_path = "docs/example/EquivCerts.lean";

        // 1. Basename-collision spoofing MUST be rejected (no basename fallback!).
        let basename_spoof =
            VeinMergeTrainGate::strict_default().evaluate(&VeinMergeTrainGateInput {
                pr_number: 51,
                head_sha: hex64('4'),
                changed_files: vec![cert_path.to_string()],
                drift_report: Some(clean_drift_report()),
                proof_receipts: vec![valid_kamacite_receipt(spoofed_path)],
            });
        assert!(!basename_spoof.admitted);
        assert!(basename_spoof.rejections.iter().any(|r| matches!(
            r,
            VeinGateRejectionReason::MissingProofCertReceipt { cert_path: p } if p == cert_path
        )));

        // 2. Fake JSON receipt with wrong actual .lean content BLAKE3 MUST be rejected!
        let mut wrong_content_bindings = ProofCertVerificationBindings::default();
        wrong_content_bindings
            .cert_content_blake3
            .insert(cert_path.to_string(), hex64('9'));
        let wrong_content = VeinMergeTrainGate::strict_default().evaluate_with_bindings(
            &VeinMergeTrainGateInput {
                pr_number: 52,
                head_sha: hex64('4'),
                changed_files: vec![cert_path.to_string()],
                drift_report: Some(clean_drift_report()),
                proof_receipts: vec![valid_kamacite_receipt(cert_path)],
            },
            &wrong_content_bindings,
        );
        assert!(!wrong_content.admitted);
        assert!(wrong_content.rejections.iter().any(|r| matches!(
            r,
            VeinGateRejectionReason::ActualCertContentMismatch { cert_path: p, .. } if p == cert_path
        )));

        // 3. When trusted verifier pubkeys are configured, missing or bad Ed25519 sig is rejected!
        let trusted_pk =
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a".to_string();
        let signed_cfg = ProofCertGateConfig::default_strict()
            .with_trusted_verifier_pubkeys(vec![trusted_pk.clone()]);
        let input = VeinMergeTrainGateInput {
            pr_number: 53,
            head_sha: hex64('5'),
            changed_files: vec![cert_path.to_string()],
            drift_report: Some(clean_drift_report()),
            proof_receipts: vec![valid_kamacite_receipt(cert_path)],
        };
        let missing_sig = evaluate_vein_merge_train_gate_with_bindings(
            &signed_cfg,
            &input,
            &ProofCertVerificationBindings::default(),
        );
        assert!(!missing_sig.admitted);
        assert!(missing_sig.rejections.iter().any(|r| matches!(
            r,
            VeinGateRejectionReason::MissingReceiptSignature { cert_path: p } if p == cert_path
        )));

        let mut forged_bindings = ProofCertVerificationBindings::default();
        forged_bindings.receipt_signatures.insert(
            cert_path.to_string(),
            ProofCertReceiptSignatureV1 {
                pubkey_hex: trusted_pk,
                signature_hex: "00".repeat(64),
                head_sha: Some(hex64('5')),
            },
        );
        let forged_sig =
            evaluate_vein_merge_train_gate_with_bindings(&signed_cfg, &input, &forged_bindings);
        assert!(!forged_sig.admitted);
        assert!(forged_sig.rejections.iter().any(|r| matches!(
            r,
            VeinGateRejectionReason::InvalidReceiptSignature { cert_path: p, .. } if p == cert_path
        )));

        // 4. Non-High StrictlyWeaker finding WITHOUT witness MUST STILL fail closed!
        let low_weaker = VeinMergeTrainGate::strict_default().evaluate(&VeinMergeTrainGateInput {
            pr_number: 54,
            head_sha: hex64('6'),
            changed_files: vec!["crates/foo/src/lib.rs".to_string()],
            drift_report: Some(OctetSeamDriftReport {
                diff_base: "origin/main".to_string(),
                command_passed: true,
                strictly_weaker_count: 0,
                findings: vec![SemanticDriftObservation {
                    function_name: "weak_parser".to_string(),
                    file_path: "crates/foo/src/lib.rs".to_string(),
                    relation: DriftRelation::StrictlyWeaker,
                    confidence: DriftConfidence::Low,
                    full_input_witness: None,
                    counterexample: None,
                }],
            }),
            proof_receipts: vec![],
        });
        assert!(!low_weaker.admitted);
        assert!(low_weaker.rejections.iter().any(|r| matches!(
            r,
            VeinGateRejectionReason::WeakerSemanticDrift { function_name, .. }
                if function_name == "weak_parser"
        )));
    }
}
