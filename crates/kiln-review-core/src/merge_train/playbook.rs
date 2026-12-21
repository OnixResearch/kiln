//! Pure `#![no_std]` + `alloc` Mneme playbook failure-entry builder for
//! [`super::vein_gate::VeinMergeTrainGate`] rejections.
//!
//! Converts fail-closed Vein / Octet / Kamacite / `compiler-lab` gate rejections
//! into deterministic, actionable `kiln.mneme-playbook-entry.v1` entries that
//! `mneme playbook` can record to prevent recurring anti-patterns across agent
//! sessions.
//!
//! Performs zero filesystem, network, clock, or subprocess I/O.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

use super::mneme_guards::{
    ExecutableGuardRule, IncidentOrigin, hash_executable_guard, hash_incident_origin,
};
use super::vein_gate::{
    KAMACITE_VEIN_PROOF_CERT_RECEIPT_SCHEMA_V1, STRICT_LEAN_AXIOMS, VeinGateRejectionReason,
    VeinMergeTrainGateVerdict,
};

/// Canonical schema identifier for Mneme playbook failure entries generated from
/// [`super::vein_gate::VeinMergeTrainGate`] rejections.
pub const MNEME_PLAYBOOK_ENTRY_SCHEMA_V1: &str = "kiln.mneme-playbook-entry.v1";

/// Domain-separation prefix for deterministic [`MnemePlaybookFailureEntry::entry_digest`] hashes.
pub const MNEME_PLAYBOOK_ENTRY_DOMAIN_V1: &str = "kiln.merge_train.mneme_playbook_entry.v1";

/// Safe upper bound on entries retained in a rolling Mneme playbook store by
/// [`merge_playbook_entries`].
pub const MAX_ROLLING_PLAYBOOK_ENTRIES: usize = 256;

/// Severity tier for a Mneme playbook failure entry.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaybookSeverity {
    Critical,
    High,
    Medium,
}

impl PlaybookSeverity {
    /// Canonical wire string for this severity tier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Critical => "critical",
            Self::High => "high",
            Self::Medium => "medium",
        }
    }
}

/// Deterministic, actionable Mneme playbook entry derived from a
/// [`VeinGateRejectionReason`] or failing [`VeinMergeTrainGateVerdict`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MnemePlaybookFailureEntry {
    /// Always [`MNEME_PLAYBOOK_ENTRY_SCHEMA_V1`] (`"kiln.mneme-playbook-entry.v1"`).
    pub schema: String,
    /// Deterministic BLAKE3 digest over the entry's canonical fields for deduplication.
    pub entry_digest: String,
    /// Machine-readable rule identifier (e.g. `"vein.weaker_semantic_drift"`).
    pub rule: String,
    /// High-level playbook category (e.g. `"semantic_drift"`, `"proof_certificate"`, `"gate_hygiene"`).
    pub category: String,
    /// Severity level of the anti-pattern.
    pub severity: PlaybookSeverity,
    /// Concise, deterministic human-readable title.
    pub title: String,
    /// Actionable summary of what failed and why.
    pub summary: String,
    /// Concrete remediation / lesson for future agent sessions (`mneme playbook`).
    pub remediation: String,
    /// Sorted, deduplicated list of affected repository-relative file paths.
    ///
    /// Always populated from concrete source/certificate paths (filtering out
    /// synthetic `<...>` placeholders) so downstream consumers such as
    /// `cairn change create --mneme-playbook` and `vein_preflight` can scope
    /// guidance to the exact files involved.
    pub affected_files: Vec<String>,
    /// Optional concrete failing input witness (preferring `full_input_witness`,
    /// falling back to `counterexample` when absent or empty) so future agent
    /// sessions see the exact rejected input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failing_input_witness: Option<String>,
    /// Optional receipt or gate BLAKE3 digest for provenance linkage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt_digest: Option<String>,
    /// Sorted, deduplicated classification tags for Mneme playbook indexing.
    pub tags: Vec<String>,
    /// Optional compiled-ready executable guard rule synthesized from this incident.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executable_guard: Option<ExecutableGuardRule>,
    /// Optional provenance describing which verification surface produced this incident.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub incident_origin: Option<IncidentOrigin>,
}

struct EntryDraft {
    rule: &'static str,
    category: &'static str,
    severity: PlaybookSeverity,
    title: String,
    summary: String,
    remediation: String,
    affected_files: Vec<String>,
    failing_input_witness: Option<String>,
    receipt_digest: Option<String>,
    extra_tags: Vec<&'static str>,
}

/// Pure builder converting a single [`VeinGateRejectionReason`] into a deterministic,
/// actionable [`MnemePlaybookFailureEntry`].
#[must_use]
pub fn build_mneme_playbook_entry(
    rejection: &VeinGateRejectionReason,
    receipt_digest: Option<&str>,
) -> MnemePlaybookFailureEntry {
    let default_digest = receipt_digest
        .filter(|value| !value.is_empty())
        .map(ToString::to_string);

    let draft = match rejection {
        VeinGateRejectionReason::InvalidConfig { reason } => EntryDraft {
            rule: "vein.invalid_config",
            category: "gate_config",
            severity: PlaybookSeverity::High,
            title: "Invalid Vein merge-train gate configuration".to_string(),
            summary: format!("Vein merge-train gate configuration failed validation: {reason}."),
            remediation: "Fix ProofCertGateConfig fields (valid diff_base identifier and non-empty trigger_filenames without path separators) before committing.".to_string(),
            affected_files: Vec::new(),
            failing_input_witness: None,
            receipt_digest: default_digest,
            extra_tags: vec!["config"],
        },
        VeinGateRejectionReason::InputLimitExceeded { field, count, max } => EntryDraft {
            rule: "vein.input_limit_exceeded",
            category: "gate_hygiene",
            severity: PlaybookSeverity::Medium,
            title: format!("Gate input limit exceeded for '{field}'"),
            summary: format!(
                "Vein gate input '{field}' contained {count} items, exceeding the bounded limit of {max}."
            ),
            remediation: format!(
                "Split oversized changes or scope '{field}' to <= {max} entries so local and merge-train verification stay bounded."
            ),
            affected_files: Vec::new(),
            failing_input_witness: None,
            receipt_digest: default_digest,
            extra_tags: vec!["bounds"],
        },
        VeinGateRejectionReason::InvalidChangedPath { path } => EntryDraft {
            rule: "vein.invalid_changed_path",
            category: "gate_hygiene",
            severity: PlaybookSeverity::Medium,
            title: "Invalid repository-relative changed file path".to_string(),
            summary: format!(
                "Changed path '{path}' is not a valid normalized repository-relative path."
            ),
            remediation: "Normalize changed file paths to clean repo-relative paths without leading '/', '..', or control characters.".to_string(),
            affected_files: vec![path.clone()],
            failing_input_witness: None,
            receipt_digest: default_digest,
            extra_tags: vec!["path-validation"],
        },
        VeinGateRejectionReason::MissingDriftReport => EntryDraft {
            rule: "vein.missing_drift_report",
            category: "semantic_drift",
            severity: PlaybookSeverity::High,
            title: "Missing Vein/Octet semantic drift report (fail-closed)".to_string(),
            summary: "Vein gate requires an offline or live Vein/Octet semantic drift report and fails closed when absent.".to_string(),
            remediation: "Run `cargo-octet seams --diff-base <base> --fail-on-weaker-drift` or pass `--vein-report` / `--octet-report` / `--vein-bin` before committing.".to_string(),
            affected_files: Vec::new(),
            failing_input_witness: None,
            receipt_digest: default_digest,
            extra_tags: vec!["fail-closed", "missing-artifact"],
        },
        VeinGateRejectionReason::DriftScanCommandFailed { diff_base } => EntryDraft {
            rule: "vein.drift_scan_command_failed",
            category: "semantic_drift",
            severity: PlaybookSeverity::High,
            title: format!("Semantic drift scan command failed against '{diff_base}'"),
            summary: format!(
                "The Vein/Octet semantic drift scan failed against diff base '{diff_base}'."
            ),
            remediation: format!(
                "Re-run `cargo-octet seams --diff-base {diff_base} --fail-on-weaker-drift` locally, inspect reported divergences, and ensure the scan exits 0."
            ),
            affected_files: Vec::new(),
            failing_input_witness: None,
            receipt_digest: default_digest,
            extra_tags: vec!["drift-scan"],
        },
        VeinGateRejectionReason::WeakerSemanticDrift {
            function_name,
            file_path,
            full_input_witness,
            counterexample,
        } => {
            let mut summary = format!(
                "Function '{function_name}' in '{file_path}' introduced strictly-weaker semantic drift."
            );
            if let Some(ce) = counterexample {
                summary.push_str(&format!(" Counterexample: {ce}."));
            }
            let witness = full_input_witness
                .as_deref()
                .filter(|value| !value.is_empty())
                .or_else(|| counterexample.as_deref().filter(|value| !value.is_empty()))
                .map(ToString::to_string);
            EntryDraft {
                rule: "vein.weaker_semantic_drift",
                category: "semantic_drift",
                severity: PlaybookSeverity::Critical,
                title: format!("Strictly-weaker semantic drift in '{function_name}'"),
                summary,
                remediation: format!(
                    "Tighten '{function_name}' in '{file_path}' so it rejects the concrete failing input witness (e.g. enforce canonical validation/invariants) and re-run Vein/Octet drift checks."
                ),
                affected_files: collect_real_file(file_path),
                failing_input_witness: witness,
                receipt_digest: default_digest,
                extra_tags: vec!["strictly-weaker", "witness"],
            }
        }
        VeinGateRejectionReason::ConcreteWitnessDivergence {
            function_name,
            file_path,
            relation,
            full_input_witness,
        } => EntryDraft {
            rule: "vein.concrete_witness_divergence",
            category: "semantic_drift",
            severity: PlaybookSeverity::Critical,
            title: format!(
                "Concrete semantic divergence ({}) in '{function_name}'",
                relation.as_str()
            ),
            summary: format!(
                "Function '{function_name}' in '{file_path}' has {} semantic drift backed by a concrete failing input witness.",
                relation.as_str()
            ),
            remediation: format!(
                "Inspect '{function_name}' in '{file_path}' on the concrete witness input and align implementations or prove equivalence before committing."
            ),
            affected_files: collect_real_file(file_path),
            failing_input_witness: Some(full_input_witness.clone()),
            receipt_digest: default_digest,
            extra_tags: vec!["concrete-witness", "divergence"],
        },
        VeinGateRejectionReason::MissingProofCertReceipt { cert_path } => EntryDraft {
            rule: "vein.missing_proof_cert_receipt",
            category: "proof_certificate",
            severity: PlaybookSeverity::Critical,
            title: format!("Missing Kamacite proof-certificate receipt for '{cert_path}'"),
            summary: format!(
                "Change modifies Lean proof certificate '{cert_path}' without a chained {KAMACITE_VEIN_PROOF_CERT_RECEIPT_SCHEMA_V1} receipt."
            ),
            remediation: format!(
                "Generate a passing `{KAMACITE_VEIN_PROOF_CERT_RECEIPT_SCHEMA_V1}` receipt for '{cert_path}' via `kamacite-validate validate-vein-proof-cert --compiler-lab-audit` and pass it with `--kamacite-receipt`."
            ),
            affected_files: collect_real_file(cert_path),
            failing_input_witness: None,
            receipt_digest: default_digest,
            extra_tags: vec!["kamacite", "lean-cert", "missing-artifact"],
        },
        VeinGateRejectionReason::InvalidProofCertReceiptSchema { cert_path, actual } => EntryDraft {
            rule: "vein.invalid_proof_cert_receipt_schema",
            category: "proof_certificate",
            severity: PlaybookSeverity::High,
            title: format!("Invalid Kamacite receipt schema for '{cert_path}'"),
            summary: format!(
                "Proof receipt for '{cert_path}' declared schema '{actual}', expected '{KAMACITE_VEIN_PROOF_CERT_RECEIPT_SCHEMA_V1}'."
            ),
            remediation: format!(
                "Regenerate the receipt for '{cert_path}' with schema '{KAMACITE_VEIN_PROOF_CERT_RECEIPT_SCHEMA_V1}' using the current `kamacite-validate` toolchain."
            ),
            affected_files: collect_real_file(cert_path),
            failing_input_witness: None,
            receipt_digest: default_digest,
            extra_tags: vec!["kamacite", "schema-mismatch"],
        },
        VeinGateRejectionReason::ProofCertReceiptFailed { cert_path } => EntryDraft {
            rule: "vein.proof_cert_receipt_failed",
            category: "proof_certificate",
            severity: PlaybookSeverity::Critical,
            title: format!("Kamacite proof-certificate receipt failed for '{cert_path}'"),
            summary: format!(
                "Kamacite proof-certificate verification reported `passed = false` for '{cert_path}'."
            ),
            remediation: format!(
                "Fix the failing Lean proof certificate '{cert_path}', re-run `kamacite-validate validate-vein-proof-cert --compiler-lab-audit`, and attach the passing receipt."
            ),
            affected_files: collect_real_file(cert_path),
            failing_input_witness: None,
            receipt_digest: default_digest,
            extra_tags: vec!["kamacite", "lean-cert"],
        },
        VeinGateRejectionReason::MissingCompilerLabAudit { cert_path } => EntryDraft {
            rule: "vein.missing_compiler_lab_audit",
            category: "proof_certificate",
            severity: PlaybookSeverity::Critical,
            title: format!("Missing chained compiler-lab audit for '{cert_path}'"),
            summary: format!(
                "Kamacite receipt for '{cert_path}' omitted the required chained `compiler-lab` axiom and theorem audit."
            ),
            remediation: format!(
                "Re-run `kamacite-validate validate-vein-proof-cert --compiler-lab-audit` on '{cert_path}' so the receipt embeds a verified `compiler_lab_audit` binding."
            ),
            affected_files: collect_real_file(cert_path),
            failing_input_witness: None,
            receipt_digest: default_digest,
            extra_tags: vec!["compiler-lab", "kamacite", "missing-artifact"],
        },
        VeinGateRejectionReason::CompilerLabAuditFailed {
            cert_path,
            passed,
            axiom_audit_passed,
            unapproved_axioms,
        } => {
            let axioms_note = if unapproved_axioms.is_empty() {
                String::new()
            } else {
                let mut sorted_axioms: Vec<&str> =
                    unapproved_axioms.iter().map(String::as_str).collect();
                sorted_axioms.sort_unstable();
                sorted_axioms.dedup();
                format!(" Unapproved axioms: {}.", sorted_axioms.join(", "))
            };
            let allowed = STRICT_LEAN_AXIOMS.join(", ");
            EntryDraft {
                rule: "vein.compiler_lab_audit_failed",
                category: "proof_certificate",
                severity: PlaybookSeverity::Critical,
                title: format!("Strict 3-axiom compiler-lab audit failed for '{cert_path}'"),
                summary: format!(
                    "compiler-lab audit for '{cert_path}' failed (passed={passed}, axiom_audit_passed={axiom_audit_passed}).{axioms_note}"
                ),
                remediation: format!(
                    "Eliminate `sorryAx` and any non-standard axioms from '{cert_path}' so proofs rely only on [{allowed}], then re-run `compiler-lab validate vein-equiv`."
                ),
                affected_files: collect_real_file(cert_path),
                failing_input_witness: None,
                receipt_digest: default_digest,
                extra_tags: vec!["axiom-audit", "compiler-lab", "lean-cert"],
            }
        }
        VeinGateRejectionReason::InvalidBlake3Digest { cert_path, field } => EntryDraft {
            rule: "vein.invalid_blake3_digest",
            category: "proof_certificate",
            severity: PlaybookSeverity::High,
            title: format!("Non-canonical BLAKE3 hex in '{field}' for '{cert_path}'"),
            summary: format!(
                "Proof receipt for '{cert_path}' has a non-canonical BLAKE3 digest in '{field}' (must be 64 lowercase hex characters)."
            ),
            remediation: format!(
                "Ensure '{field}' is formatted as canonical 64-character lowercase hex (`is_hex64`) and regenerate the Kamacite receipt for '{cert_path}'."
            ),
            affected_files: collect_real_file(cert_path),
            failing_input_witness: None,
            receipt_digest: default_digest,
            extra_tags: vec!["blake3", "canonical-hex", "kamacite"],
        },
        VeinGateRejectionReason::CertBlake3Mismatch {
            cert_path,
            envelope_blake3,
            audit_cert_blake3,
        } => EntryDraft {
            rule: "vein.cert_blake3_mismatch",
            category: "proof_certificate",
            severity: PlaybookSeverity::Critical,
            title: format!("Certificate BLAKE3 digest mismatch for '{cert_path}'"),
            summary: format!(
                "Kamacite envelope digest ({envelope_blake3}) does not match compiler-lab audit cert_blake3 ({audit_cert_blake3}) for '{cert_path}'."
            ),
            remediation: format!(
                "Regenerate both the Kamacite receipt and chained compiler-lab audit against the exact committed bytes of '{cert_path}'."
            ),
            affected_files: collect_real_file(cert_path),
            failing_input_witness: None,
            receipt_digest: default_digest.or_else(|| Some(envelope_blake3.clone())),
            extra_tags: vec!["blake3", "digest-mismatch", "kamacite"],
        },
        VeinGateRejectionReason::ZeroVerifiedTheorems { cert_path } => EntryDraft {
            rule: "vein.zero_verified_theorems",
            category: "proof_certificate",
            severity: PlaybookSeverity::Critical,
            title: format!("Zero verified theorems in '{cert_path}'"),
            summary: format!(
                "compiler-lab audit for '{cert_path}' reported 0 verified theorems."
            ),
            remediation: format!(
                "Ensure '{cert_path}' exports at least one proven Lean equivalence theorem checked by `compiler-lab validate vein-equiv`."
            ),
            affected_files: collect_real_file(cert_path),
            failing_input_witness: None,
            receipt_digest: default_digest,
            extra_tags: vec!["compiler-lab", "lean-cert"],
        },
        VeinGateRejectionReason::ActualCertContentMismatch {
            cert_path,
            actual_blake3,
            receipt_blake3,
        } => EntryDraft {
            rule: "vein.actual_cert_content_mismatch",
            category: "proof_certificate",
            severity: PlaybookSeverity::Critical,
            title: format!("Proof receipt does not match actual '{cert_path}' bytes"),
            summary: format!(
                "Actual BLAKE3 of '{cert_path}' ({actual_blake3}) does not match receipt digest ({receipt_blake3})."
            ),
            remediation: format!(
                "Re-run `kamacite-validate validate-vein-proof-cert --compiler-lab-audit` against the exact staged bytes of '{cert_path}'."
            ),
            affected_files: collect_real_file(cert_path),
            failing_input_witness: None,
            receipt_digest: default_digest.or_else(|| Some(receipt_blake3.clone())),
            extra_tags: vec!["blake3", "content-binding", "kamacite"],
        },
        VeinGateRejectionReason::ReceiptHeadShaMismatch {
            cert_path,
            expected_head_sha,
            receipt_head_sha,
        } => EntryDraft {
            rule: "vein.receipt_head_sha_mismatch",
            category: "proof_certificate",
            severity: PlaybookSeverity::Critical,
            title: format!("Proof receipt head_sha mismatch for '{cert_path}'"),
            summary: format!(
                "Proof receipt for '{cert_path}' is bound to head_sha '{receipt_head_sha}', expected '{expected_head_sha}'."
            ),
            remediation: format!(
                "Regenerate and sign the Kamacite receipt for '{cert_path}' against the current commit head_sha '{expected_head_sha}'."
            ),
            affected_files: collect_real_file(cert_path),
            failing_input_witness: None,
            receipt_digest: default_digest,
            extra_tags: vec!["head-sha", "replay-protection", "kamacite"],
        },
        VeinGateRejectionReason::MissingReceiptSignature { cert_path } => EntryDraft {
            rule: "vein.missing_receipt_signature",
            category: "proof_certificate",
            severity: PlaybookSeverity::Critical,
            title: format!("Missing Ed25519 verifier signature for '{cert_path}'"),
            summary: format!(
                "Trusted verifier keys are configured, but the proof receipt for '{cert_path}' lacks an Ed25519 signature."
            ),
            remediation: format!(
                "Sign the canonical Kamacite receipt payload for '{cert_path}' using a trusted verifier Ed25519 key."
            ),
            affected_files: collect_real_file(cert_path),
            failing_input_witness: None,
            receipt_digest: default_digest,
            extra_tags: vec!["ed25519", "signature", "kamacite"],
        },
        VeinGateRejectionReason::UntrustedReceiptVerifier {
            cert_path,
            pubkey_hex,
        } => EntryDraft {
            rule: "vein.untrusted_receipt_verifier",
            category: "proof_certificate",
            severity: PlaybookSeverity::Critical,
            title: format!("Untrusted verifier key on proof receipt for '{cert_path}'"),
            summary: format!(
                "Proof receipt for '{cert_path}' was signed by '{pubkey_hex}', which is not in trusted_verifier_pubkeys."
            ),
            remediation: format!(
                "Have a configured trusted verifier sign the Kamacite receipt for '{cert_path}'."
            ),
            affected_files: collect_real_file(cert_path),
            failing_input_witness: None,
            receipt_digest: default_digest,
            extra_tags: vec!["ed25519", "trust-anchor", "kamacite"],
        },
        VeinGateRejectionReason::InvalidReceiptSignature { cert_path, reason } => EntryDraft {
            rule: "vein.invalid_receipt_signature",
            category: "proof_certificate",
            severity: PlaybookSeverity::Critical,
            title: format!("Invalid Ed25519 signature on proof receipt for '{cert_path}'"),
            summary: format!(
                "Ed25519 signature verification failed for '{cert_path}': {reason}."
            ),
            remediation: format!(
                "Re-sign the unmodified canonical receipt payload for '{cert_path}' using a trusted verifier key."
            ),
            affected_files: collect_real_file(cert_path),
            failing_input_witness: None,
            receipt_digest: default_digest,
            extra_tags: vec!["ed25519", "signature", "tamper"],
        },
    };

    finalize_entry(draft)
}

/// Pure builder converting a [`VeinMergeTrainGateVerdict`] into a deterministic,
/// deduplicated list of [`MnemePlaybookFailureEntry`] records.
///
/// Returns an empty vector when `verdict.admitted` is `true` (or there are no rejections).
#[must_use]
pub fn build_mneme_playbook_entries(
    verdict: &VeinMergeTrainGateVerdict,
) -> Vec<MnemePlaybookFailureEntry> {
    if verdict.admitted || verdict.rejections.is_empty() {
        return Vec::new();
    }

    let gate_digest = (!verdict.gate_digest.is_empty()).then_some(verdict.gate_digest.as_str());
    let mut by_digest: BTreeMap<String, MnemePlaybookFailureEntry> = BTreeMap::new();
    for rejection in &verdict.rejections {
        let entry = build_mneme_playbook_entry(rejection, gate_digest);
        by_digest.entry(entry.entry_digest.clone()).or_insert(entry);
    }

    let mut entries: Vec<MnemePlaybookFailureEntry> = by_digest.into_values().collect();
    sort_playbook_entries(&mut entries);
    entries
}

/// Pure rolling-store merge combining `existing` and `incoming` Mneme playbook
/// entries into a deterministic, deduplicated, bounded list.
///
/// Entries are deduplicated by [`MnemePlaybookFailureEntry::entry_digest`]
/// (with `incoming` taking precedence on digest match), sorted deterministically
/// by severity, rule, affected files, witness, and digest, and truncated to
/// [`MAX_ROLLING_PLAYBOOK_ENTRIES`] so local rolling stores stay bounded while
/// retaining the highest-severity entries.
#[must_use]
pub fn merge_playbook_entries(
    existing: &[MnemePlaybookFailureEntry],
    incoming: &[MnemePlaybookFailureEntry],
) -> Vec<MnemePlaybookFailureEntry> {
    let mut by_digest: BTreeMap<String, MnemePlaybookFailureEntry> = BTreeMap::new();
    for entry in existing {
        by_digest.insert(entry.entry_digest.clone(), entry.clone());
    }
    for entry in incoming {
        let mut merged_entry = entry.clone();
        if let Some(previous) = by_digest.get(&merged_entry.entry_digest) {
            if merged_entry.executable_guard.is_none() {
                merged_entry.executable_guard = previous.executable_guard.clone();
            }
            if merged_entry.incident_origin.is_none() {
                merged_entry.incident_origin = previous.incident_origin.clone();
            }
        }
        by_digest.insert(merged_entry.entry_digest.clone(), merged_entry);
    }

    let mut merged: Vec<MnemePlaybookFailureEntry> = by_digest.into_values().collect();
    sort_playbook_entries(&mut merged);
    merged.truncate(MAX_ROLLING_PLAYBOOK_ENTRIES);
    merged
}

fn sort_playbook_entries(entries: &mut [MnemePlaybookFailureEntry]) {
    entries.sort_by(|left, right| {
        (
            left.severity,
            left.executable_guard.is_none(),
            left.rule.as_str(),
            &left.affected_files,
            left.failing_input_witness.as_deref(),
            left.entry_digest.as_str(),
        )
            .cmp(&(
                right.severity,
                right.executable_guard.is_none(),
                right.rule.as_str(),
                &right.affected_files,
                right.failing_input_witness.as_deref(),
                right.entry_digest.as_str(),
            ))
    });
}

fn collect_real_file(path: &str) -> Vec<String> {
    if path.is_empty() || (path.starts_with('<') && path.ends_with('>')) {
        Vec::new()
    } else {
        vec![path.to_string()]
    }
}

fn finalize_entry(draft: EntryDraft) -> MnemePlaybookFailureEntry {
    let affected_files: Vec<String> = draft
        .affected_files
        .into_iter()
        .filter(|path| !path.is_empty())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    let mut tag_set = BTreeSet::new();
    tag_set.insert("kiln".to_string());
    tag_set.insert("merge-train".to_string());
    tag_set.insert("pre-commit".to_string());
    tag_set.insert("vein-gate".to_string());
    tag_set.insert(draft.category.to_string());
    tag_set.insert(draft.rule.to_string());
    for tag in draft.extra_tags {
        tag_set.insert(tag.to_string());
    }
    let tags: Vec<String> = tag_set.into_iter().collect();

    let entry_digest = compute_entry_digest(&EntryDigestInput {
        rule: draft.rule,
        category: draft.category,
        severity: draft.severity,
        title: &draft.title,
        summary: &draft.summary,
        remediation: &draft.remediation,
        affected_files: &affected_files,
        failing_input_witness: draft.failing_input_witness.as_deref(),
        receipt_digest: draft.receipt_digest.as_deref(),
        tags: &tags,
        executable_guard: None,
        incident_origin: None,
    });

    MnemePlaybookFailureEntry {
        schema: MNEME_PLAYBOOK_ENTRY_SCHEMA_V1.to_string(),
        entry_digest,
        rule: draft.rule.to_string(),
        category: draft.category.to_string(),
        severity: draft.severity,
        title: draft.title,
        summary: draft.summary,
        remediation: draft.remediation,
        affected_files,
        failing_input_witness: draft.failing_input_witness,
        receipt_digest: draft.receipt_digest,
        tags,
        executable_guard: None,
        incident_origin: None,
    }
}

pub(crate) struct EntryDigestInput<'a> {
    pub(crate) rule: &'a str,
    pub(crate) category: &'a str,
    pub(crate) severity: PlaybookSeverity,
    pub(crate) title: &'a str,
    pub(crate) summary: &'a str,
    pub(crate) remediation: &'a str,
    pub(crate) affected_files: &'a [String],
    pub(crate) failing_input_witness: Option<&'a str>,
    pub(crate) receipt_digest: Option<&'a str>,
    pub(crate) tags: &'a [String],
    pub(crate) executable_guard: Option<&'a ExecutableGuardRule>,
    pub(crate) incident_origin: Option<&'a IncidentOrigin>,
}

fn hash_str(hasher: &mut blake3::Hasher, value: &str) {
    let len = u64::try_from(value.len()).unwrap_or(u64::MAX);
    hasher.update(&len.to_le_bytes());
    hasher.update(value.as_bytes());
}

fn hash_opt_str(hasher: &mut blake3::Hasher, value: Option<&str>) {
    match value {
        Some(text) => {
            hasher.update(&[1u8]);
            hash_str(hasher, text);
        }
        None => {
            hasher.update(&[0u8]);
        }
    }
}

pub(crate) fn compute_entry_digest(input: &EntryDigestInput<'_>) -> String {
    let mut hasher = blake3::Hasher::new();
    hash_str(&mut hasher, MNEME_PLAYBOOK_ENTRY_DOMAIN_V1);
    hash_str(&mut hasher, MNEME_PLAYBOOK_ENTRY_SCHEMA_V1);
    hash_str(&mut hasher, input.rule);
    hash_str(&mut hasher, input.category);
    hash_str(&mut hasher, input.severity.as_str());
    hash_str(&mut hasher, input.title);
    hash_str(&mut hasher, input.summary);
    hash_str(&mut hasher, input.remediation);
    let files_len = u64::try_from(input.affected_files.len()).unwrap_or(u64::MAX);
    hasher.update(&files_len.to_le_bytes());
    for file in input.affected_files {
        hash_str(&mut hasher, file);
    }
    hash_opt_str(&mut hasher, input.failing_input_witness);
    hash_opt_str(&mut hasher, input.receipt_digest);
    let tags_len = u64::try_from(input.tags.len()).unwrap_or(u64::MAX);
    hasher.update(&tags_len.to_le_bytes());
    for tag in input.tags {
        hash_str(&mut hasher, tag);
    }
    // Preserve exact legacy digest bytes when both new fields are absent;
    // incorporate domain-tagged executable guard and origin when present.
    if let Some(guard) = input.executable_guard {
        hasher.update(&[1u8]);
        hash_executable_guard(&mut hasher, guard);
    }
    if let Some(origin) = input.incident_origin {
        hasher.update(&[2u8]);
        hash_incident_origin(&mut hasher, origin);
    }
    hasher.finalize().to_hex().to_string()
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;
    use crate::merge_train::vein_gate::{
        CompilerLabAuditBinding, DEFAULT_OCTET_SEAMS_DIFF_BASE, DriftConfidence, DriftRelation,
        KamaciteVeinProofCertReceiptV1, OctetSeamDriftReport, SemanticDriftObservation,
        VeinMergeTrainGate, VeinMergeTrainGateInput, is_canonical_blake3_hex,
    };

    fn hex64(ch: char) -> String {
        core::iter::repeat_n(ch, 64).collect()
    }

    #[test]
    fn admitted_verdict_produces_no_playbook_entries() {
        let gate = VeinMergeTrainGate::strict_default();
        let input = VeinMergeTrainGateInput {
            pr_number: 1,
            head_sha: hex64('a'),
            changed_files: vec!["crates/kiln-types/src/lib.rs".to_string()],
            drift_report: Some(OctetSeamDriftReport {
                diff_base: DEFAULT_OCTET_SEAMS_DIFF_BASE.to_string(),
                command_passed: true,
                strictly_weaker_count: 0,
                findings: vec![],
            }),
            proof_receipts: vec![],
        };
        let verdict = gate.evaluate(&input);
        assert!(verdict.admitted);
        assert!(build_mneme_playbook_entries(&verdict).is_empty());
    }

    #[test]
    fn weaker_drift_rejection_preserves_witness_and_serializes_deterministically()
    -> Result<(), String> {
        let witness = "b3:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
        let gate = VeinMergeTrainGate::strict_default();
        let input = VeinMergeTrainGateInput {
            pr_number: 42,
            head_sha: hex64('b'),
            changed_files: vec!["crates/kiln-types/src/lib.rs".to_string()],
            drift_report: Some(OctetSeamDriftReport {
                diff_base: "HEAD".to_string(),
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

        let entries_a = build_mneme_playbook_entries(&verdict);
        let entries_b = build_mneme_playbook_entries(&verdict);
        assert_eq!(entries_a, entries_b);
        assert_eq!(entries_a.len(), 2);

        let drift_entry = entries_a
            .first()
            .ok_or_else(|| "expected drift entry".to_string())?;
        assert_eq!(drift_entry.schema, MNEME_PLAYBOOK_ENTRY_SCHEMA_V1);
        assert_eq!(drift_entry.rule, "vein.weaker_semantic_drift");
        assert_eq!(drift_entry.category, "semantic_drift");
        assert_eq!(drift_entry.severity, PlaybookSeverity::Critical);
        assert_eq!(
            drift_entry.affected_files,
            vec!["crates/kiln-types/src/lib.rs".to_string()]
        );
        assert_eq!(drift_entry.failing_input_witness.as_deref(), Some(witness));
        assert_eq!(
            drift_entry.receipt_digest.as_deref(),
            Some(verdict.gate_digest.as_str())
        );
        assert!(is_canonical_blake3_hex(&drift_entry.entry_digest));
        assert!(
            drift_entry
                .tags
                .windows(2)
                .all(|pair| matches!(pair, [left, right] if left < right))
        );

        let json_a =
            serde_json::to_string(&entries_a).map_err(|err| format!("serialize failed: {err}"))?;
        let roundtrip: Vec<MnemePlaybookFailureEntry> =
            serde_json::from_str(&json_a).map_err(|err| format!("deserialize failed: {err}"))?;
        assert_eq!(roundtrip, entries_a);
        Ok(())
    }

    #[test]
    fn proof_cert_failures_map_to_actionable_playbook_entries() -> Result<(), String> {
        let gate = VeinMergeTrainGate::strict_default();
        let bad_receipt = KamaciteVeinProofCertReceiptV1 {
            schema: KAMACITE_VEIN_PROOF_CERT_RECEIPT_SCHEMA_V1.to_string(),
            passed: false,
            cert_path: "lean/EquivCerts.lean".to_string(),
            cert_envelope_blake3: hex64('a'),
            compiler_lab_audit: Some(CompilerLabAuditBinding {
                passed: false,
                axiom_audit_passed: false,
                cert_blake3: hex64('9'),
                audit_blake3: hex64('c'),
                theorem_count: 0,
                unapproved_axioms: vec!["sorryAx".to_string(), "Lean.ofReduceBool".to_string()],
            }),
        };
        let input = VeinMergeTrainGateInput {
            pr_number: 43,
            head_sha: hex64('d'),
            changed_files: vec!["lean/EquivCerts.lean".to_string()],
            drift_report: Some(OctetSeamDriftReport {
                diff_base: "HEAD".to_string(),
                command_passed: true,
                strictly_weaker_count: 0,
                findings: vec![],
            }),
            proof_receipts: vec![bad_receipt],
        };

        let verdict = gate.evaluate(&input);
        assert!(!verdict.admitted);

        let entries = build_mneme_playbook_entries(&verdict);
        assert_eq!(entries.len(), 4);
        let rules: Vec<&str> = entries.iter().map(|entry| entry.rule.as_str()).collect();
        assert_eq!(
            rules,
            vec![
                "vein.cert_blake3_mismatch",
                "vein.compiler_lab_audit_failed",
                "vein.proof_cert_receipt_failed",
                "vein.zero_verified_theorems",
            ]
        );
        for entry in &entries {
            assert_eq!(entry.schema, MNEME_PLAYBOOK_ENTRY_SCHEMA_V1);
            assert_eq!(
                entry.affected_files,
                vec!["lean/EquivCerts.lean".to_string()]
            );
            assert!(is_canonical_blake3_hex(&entry.entry_digest));
        }

        let axiom_entry = entries
            .get(1)
            .ok_or_else(|| "expected axiom audit entry".to_string())?;
        assert!(axiom_entry.summary.contains("Lean.ofReduceBool, sorryAx"));
        Ok(())
    }

    #[test]
    fn cert_blake3_mismatch_uses_envelope_digest_when_no_receipt_digest_passed() {
        let envelope = hex64('a');
        let audit = hex64('b');
        let entry = build_mneme_playbook_entry(
            &VeinGateRejectionReason::CertBlake3Mismatch {
                cert_path: "lean/EquivCerts.lean".to_string(),
                envelope_blake3: envelope.clone(),
                audit_cert_blake3: audit,
            },
            None,
        );
        assert_eq!(entry.receipt_digest.as_deref(), Some(envelope.as_str()));
        assert_eq!(entry.rule, "vein.cert_blake3_mismatch");
    }

    #[test]
    fn weaker_drift_falls_back_to_counterexample_when_full_witness_absent_or_empty() {
        let with_none = build_mneme_playbook_entry(
            &VeinGateRejectionReason::WeakerSemanticDrift {
                function_name: "check_hex".to_string(),
                file_path: "crates/a/src/lib.rs".to_string(),
                full_input_witness: None,
                counterexample: Some("x = 'G'".to_string()),
            },
            None,
        );
        assert_eq!(with_none.failing_input_witness.as_deref(), Some("x = 'G'"));
        assert_eq!(
            with_none.affected_files,
            vec!["crates/a/src/lib.rs".to_string()]
        );

        let with_empty = build_mneme_playbook_entry(
            &VeinGateRejectionReason::WeakerSemanticDrift {
                function_name: "check_hex".to_string(),
                file_path: "crates/a/src/lib.rs".to_string(),
                full_input_witness: Some(String::new()),
                counterexample: Some("x = 'G'".to_string()),
            },
            None,
        );
        assert_eq!(with_empty.failing_input_witness.as_deref(), Some("x = 'G'"));
    }

    #[test]
    fn merge_playbook_entries_deduplicates_and_orders_deterministically() {
        let critical_a = build_mneme_playbook_entry(
            &VeinGateRejectionReason::WeakerSemanticDrift {
                function_name: "fn_a".to_string(),
                file_path: "crates/a/src/lib.rs".to_string(),
                full_input_witness: Some("witness_a".to_string()),
                counterexample: None,
            },
            None,
        );
        let critical_b = build_mneme_playbook_entry(
            &VeinGateRejectionReason::WeakerSemanticDrift {
                function_name: "fn_b".to_string(),
                file_path: "crates/b/src/lib.rs".to_string(),
                full_input_witness: Some("witness_b".to_string()),
                counterexample: None,
            },
            None,
        );
        let medium = build_mneme_playbook_entry(
            &VeinGateRejectionReason::InvalidChangedPath {
                path: "../bad".to_string(),
            },
            None,
        );

        let merged_ab = merge_playbook_entries(
            &[medium.clone(), critical_b.clone()],
            &[critical_a.clone(), critical_b.clone()],
        );
        let merged_ba = merge_playbook_entries(
            core::slice::from_ref(&critical_a),
            &[medium.clone(), critical_b.clone(), critical_a.clone()],
        );
        assert_eq!(merged_ab, merged_ba);
        assert_eq!(merged_ab.len(), 3);
        assert_eq!(merged_ab.first(), Some(&critical_a));
        assert_eq!(merged_ab.get(1), Some(&critical_b));
        assert_eq!(merged_ab.get(2), Some(&medium));
    }

    #[test]
    fn merge_playbook_entries_enforces_bounded_cap_preserving_highest_severity() {
        let mut existing = Vec::new();
        for idx in 0..MAX_ROLLING_PLAYBOOK_ENTRIES {
            existing.push(build_mneme_playbook_entry(
                &VeinGateRejectionReason::InvalidChangedPath {
                    path: format!("../bad-{idx:04}"),
                },
                None,
            ));
        }
        let critical = build_mneme_playbook_entry(
            &VeinGateRejectionReason::WeakerSemanticDrift {
                function_name: "is_valid_digest".to_string(),
                file_path: "crates/core/src/lib.rs".to_string(),
                full_input_witness: Some("b3:UPPER".to_string()),
                counterexample: None,
            },
            None,
        );

        let merged = merge_playbook_entries(&existing, core::slice::from_ref(&critical));
        assert_eq!(merged.len(), MAX_ROLLING_PLAYBOOK_ENTRIES);
        assert_eq!(merged.first(), Some(&critical));
    }
}
