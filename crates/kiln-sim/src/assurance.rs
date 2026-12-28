//! Automated fail-closed negative assurance verification matrix for Kiln.
//!
//! Confirms that every assurance layer detects deliberate violations and fails
//! closed rather than passing vacuously:
//! 1. **Octet checked-Rust gate**: runs `cargo-octet guard --fail-on-findings`
//!    on both a clean checked-Rust control fixture (must exit 0, 0 findings)
//!    and a deliberate violation fixture (`#[allow(clippy::unwrap_used)]` +
//!    `.unwrap()`, must exit non-zero and report both findings), sealing the
//!    result with a canonical BLAKE3 evidence digest.
//! 2. **Differential SQLite WAL parity**: injects real on-disk SQLite row
//!    corruptions (`CorruptImplementerClaim`, `CorruptImplementerFinalizer`,
//!    `CorruptEngineRunLog`) and synthetic drift, asserting fail-closed detection.
//! 3. **Differential candidate build parity**: injects output-digest, failure-class,
//!    and candidate-revision divergence across Lattice / Hosted / LocalNix.
//! 4. **Vermilion Lean 4 correspondence**: injects constant, enum-variant, and
//!    unproved `sorry` / `axiom` drift against `verification/vermilion/*.lean`.

// r[impl kiln.eco.assurance.octet]
// r[impl kiln.eco.assurance.octet.gate]
// r[impl kiln.eco.assurance.differential.sqlite]
// r[impl kiln.eco.assurance.differential.build]
// r[impl kiln.eco.assurance.vermilion.drift]

use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};
use tempfile::TempDir;

use crate::candidate_diff::{
    BuildDivergenceFault, CandidateBuildBackend, detect_candidate_execution_divergence,
};
use crate::diff::{
    SqliteFaultInjection, detect_sqlite_state_divergence, detect_synthetic_divergence,
};
use crate::vermilion_correspondence::{default_workspace_root, verify_vermilion_sources};
use crate::world::{SIM_EPOCH_MS, SimConfig};

/// Expected schema emitted by `cargo-octet guard --output-format json`.
pub const OCTET_GUARD_SCHEMA: &str = "octet.guard.v1";
/// Stable schema for Kiln's Octet negative check evidence report.
pub const OCTET_NEGATIVE_EVIDENCE_SCHEMA: &str = "kiln.octet-negative-check.v1";
/// Rule ID expected for an unjustified lint suppression attribute.
pub const OCTET_RULE_UNJUSTIFIED_ALLOW: &str = "octet.guard.unjustified_allow";
/// Rule ID expected for an unchecked `.unwrap()` call.
pub const OCTET_RULE_NO_UNWRAP: &str = "octet.guard.no_unwrap";

const CLEAN_CONTROL_SOURCE: &str = "\
pub fn checked_increment(value: u64, delta: u64) -> Option<u64> {
    value.checked_add(delta)
}
";

const VIOLATION_FIXTURE_SOURCE: &str = concat!(
    "#[",
    "allow(clippy::",
    "unwrap_used)]\n",
    "pub fn unchecked_unwrap_violation(input: Option<u64>) -> u64 {\n",
    "    input.unwrap()\n",
    "}\n",
);

/// Single finding emitted by `cargo-octet guard --output-format json`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct OctetGuardFinding {
    pub rule_id: String,
    pub severity: String,
    pub line: usize,
    pub column: usize,
    pub message: String,
    #[serde(default)]
    pub symbol: Option<String>,
}

/// Parsed JSON report from `cargo-octet guard --output-format json`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct OctetGuardReport {
    pub schema: String,
    pub file: String,
    pub finding_count: usize,
    pub findings: Vec<OctetGuardFinding>,
}

/// Deterministic BLAKE3-pinned evidence for the Octet negative verification check.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct OctetNegativeCheckEvidence {
    pub schema: String,
    pub binary_path: String,
    pub clean_exit_zero: bool,
    pub clean_finding_count: usize,
    pub violation_failed_closed: bool,
    pub violation_finding_count: usize,
    pub violation_rule_ids: Vec<String>,
    pub canonical_blake3: String,
}

/// Summary of the full cross-layer negative assurance matrix.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct NegativeAssuranceMatrixReport {
    pub sqlite_claim_divergence_caught: bool,
    pub sqlite_finalizer_divergence_caught: bool,
    pub sqlite_run_log_divergence_caught: bool,
    pub synthetic_diff_divergence_caught: bool,
    pub build_output_divergence_caught: bool,
    pub build_failure_class_divergence_caught: bool,
    pub build_revision_divergence_caught: bool,
    pub vermilion_constant_drift_caught: bool,
    pub vermilion_variant_drift_caught: bool,
    pub vermilion_sorry_cheat_caught: bool,
    pub octet_evidence: OctetNegativeCheckEvidence,
}

/// Locate the `cargo-octet` executable via `CARGO_OCTET_BIN`, `PATH`, or
/// `$HOME/.local/bin/cargo-octet`.
fn supports_guard_subcommand(candidate: &Path) -> bool {
    Command::new(candidate)
        .arg("guard")
        .arg("--help")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

///
/// # Errors
/// Returns an error if no executable `cargo-octet` binary can be found.
pub fn resolve_cargo_octet_bin() -> Result<PathBuf, String> {
    if let Some(explicit) = std::env::var_os("CARGO_OCTET_BIN") {
        let path = PathBuf::from(explicit);
        if path.is_file() {
            return Ok(path);
        }
        return Err(format!(
            "CARGO_OCTET_BIN points to missing file: {}",
            path.display()
        ));
    }

    let mut fallback: Option<PathBuf> = None;
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join("cargo-octet");
            if candidate.is_file() {
                if supports_guard_subcommand(&candidate) {
                    return Ok(candidate);
                }
                if fallback.is_none() {
                    fallback = Some(candidate);
                }
            }
        }
    }

    if let Some(home) = std::env::var_os("HOME") {
        let local_bin = PathBuf::from(home).join(".local/bin/cargo-octet");
        if local_bin.is_file() {
            if supports_guard_subcommand(&local_bin) {
                return Ok(local_bin);
            }
            if fallback.is_none() {
                fallback = Some(local_bin);
            }
        }
    }

    if let Some(candidate) = fallback {
        return Ok(candidate);
    }

    Err(String::from(
        "cargo-octet executable not found in CARGO_OCTET_BIN, PATH, or $HOME/.local/bin",
    ))
}

fn invoke_octet_guard(bin: &Path, source_file: &Path) -> Result<(bool, OctetGuardReport), String> {
    let output = Command::new(bin)
        .arg("guard")
        .arg(source_file)
        .arg("--fail-on-findings")
        .arg("--output-format")
        .arg("json")
        .output()
        .map_err(|err| format!("failed to execute {}: {err}", bin.display()))?;

    let stdout = String::from_utf8(output.stdout)
        .map_err(|err| format!("cargo-octet guard emitted non-UTF-8 stdout: {err}"))?;
    let report: OctetGuardReport = serde_json::from_str(&stdout).map_err(|err| {
        let stderr = String::from_utf8_lossy(&output.stderr);
        format!("failed to parse cargo-octet guard JSON ({err}); stdout={stdout}; stderr={stderr}")
    })?;
    if report.schema != OCTET_GUARD_SCHEMA {
        return Err(format!(
            "unexpected cargo-octet guard schema: expected `{OCTET_GUARD_SCHEMA}`, got `{}`",
            report.schema
        ));
    }
    Ok((output.status.success(), report))
}

/// Execute the Octet checked-Rust negative verification gate against a clean
/// control fixture and a deliberate violation fixture, returning BLAKE3-pinned
/// evidence.
///
/// # Errors
/// Returns an error if `cargo-octet` cannot be executed, if the clean control
/// fixture fails, or if the deliberate violation fixture does not fail closed.
pub fn run_octet_negative_guard_check() -> Result<OctetNegativeCheckEvidence, String> {
    let bin = resolve_cargo_octet_bin()?;
    let dir = TempDir::new().map_err(|err| format!("failed to create tempdir: {err}"))?;
    let clean_path = dir.path().join("clean_control.rs");
    let bad_path = dir.path().join("deliberate_violation.rs");
    std::fs::write(&clean_path, CLEAN_CONTROL_SOURCE)
        .map_err(|err| format!("failed to write clean fixture: {err}"))?;
    std::fs::write(&bad_path, VIOLATION_FIXTURE_SOURCE)
        .map_err(|err| format!("failed to write violation fixture: {err}"))?;

    let (clean_ok, clean_report) = invoke_octet_guard(&bin, &clean_path)?;
    if !clean_ok || clean_report.finding_count != 0 {
        return Err(format!(
            "clean Octet control fixture failed unexpectedly: exit_ok={clean_ok}, findings={:?}",
            clean_report.findings
        ));
    }

    let (bad_ok, bad_report) = invoke_octet_guard(&bin, &bad_path)?;
    let mut rule_ids: Vec<String> = bad_report
        .findings
        .iter()
        .map(|finding| finding.rule_id.clone())
        .collect();
    rule_ids.sort();

    if bad_ok || bad_report.finding_count == 0 {
        return Err(format!(
            "deliberate Octet violation fixture did not fail closed: exit_ok={bad_ok}, findings={:?}",
            bad_report.findings
        ));
    }
    for required_rule in [OCTET_RULE_UNJUSTIFIED_ALLOW, OCTET_RULE_NO_UNWRAP] {
        if !rule_ids.iter().any(|id| id == required_rule) {
            return Err(format!(
                "deliberate Octet violation missing expected rule `{required_rule}`; observed={rule_ids:?}"
            ));
        }
    }

    let mut hasher = blake3::Hasher::new();
    hasher.update(b"kiln.octet.negative-check.v1\0");
    hasher.update(CLEAN_CONTROL_SOURCE.as_bytes());
    hasher.update(b"\0");
    hasher.update(VIOLATION_FIXTURE_SOURCE.as_bytes());
    hasher.update(b"\0");
    for rule_id in &rule_ids {
        hasher.update(rule_id.as_bytes());
        hasher.update(b"\0");
    }
    let canonical_blake3 = format!("b3:{}", hasher.finalize().to_hex());

    Ok(OctetNegativeCheckEvidence {
        schema: OCTET_NEGATIVE_EVIDENCE_SCHEMA.to_owned(),
        binary_path: bin.display().to_string(),
        clean_exit_zero: clean_ok,
        clean_finding_count: clean_report.finding_count,
        violation_failed_closed: !bad_ok,
        violation_finding_count: bad_report.finding_count,
        violation_rule_ids: rule_ids,
        canonical_blake3,
    })
}

fn check_vermilion_negative_drifts(workspace_root: &Path) -> Result<(bool, bool, bool), String> {
    let claims_src = std::fs::read_to_string(
        workspace_root.join("verification/vermilion/ClaimExclusivity.lean"),
    )
    .map_err(|err| format!("failed to read ClaimExclusivity.lean: {err}"))?;
    let fdb_src = std::fs::read_to_string(
        workspace_root.join("verification/vermilion/FdbAndFinalizers.lean"),
    )
    .map_err(|err| format!("failed to read FdbAndFinalizers.lean: {err}"))?;

    let drifted_const = claims_src.replace("4096", "1024");
    let constant_drift_caught = verify_vermilion_sources(&drifted_const, &fdb_src).is_err();
    let drifted_variant = fdb_src.replace("| GuestStopped", "| GuestRemoved");
    let variant_drift_caught = verify_vermilion_sources(&claims_src, &drifted_variant).is_err();
    let cheated_sorry = format!("{fdb_src}\ntheorem injected_cheat : True := by sorry\n");
    let sorry_cheat_caught = verify_vermilion_sources(&claims_src, &cheated_sorry).is_err();
    Ok((
        constant_drift_caught,
        variant_drift_caught,
        sorry_cheat_caught,
    ))
}

fn check_build_negative_divergences(build_seed: u64) -> Result<(bool, bool, bool), String> {
    let output_caught = detect_candidate_execution_divergence(
        build_seed,
        CandidateBuildBackend::Lattice,
        CandidateBuildBackend::Hosted,
        BuildDivergenceFault::CorruptOutputDigest,
    )?;
    let failure_class_caught = detect_candidate_execution_divergence(
        build_seed,
        CandidateBuildBackend::Hosted,
        CandidateBuildBackend::LocalNix,
        BuildDivergenceFault::FlipFailureClass,
    )?;
    let revision_caught = detect_candidate_execution_divergence(
        build_seed,
        CandidateBuildBackend::Lattice,
        CandidateBuildBackend::LocalNix,
        BuildDivergenceFault::CorruptCandidateRevision,
    )?;
    Ok((output_caught, failure_class_caught, revision_caught))
}

/// Run the full cross-layer negative assurance matrix (SQLite divergence,
/// candidate build divergence, Octet guard violation, and Vermilion Lean 4
/// spec drift) and verify every single leg fails closed.
///
/// # Errors
/// Returns an error if any underlying harness fails to run or fails to detect
/// an injected violation.
pub fn run_full_negative_assurance_matrix(
    workspace_root: &Path,
) -> Result<NegativeAssuranceMatrixReport, String> {
    let sim_config = SimConfig {
        seed: 0x4B49_4C4E_4E45_4702,
        steps: 80,
        hosts: vec![
            String::from("aspen1"),
            String::from("aspen2"),
            String::from("aspen3"),
            String::from("aspen4"),
        ],
        initial_time_ms: SIM_EPOCH_MS,
        max_step_advance_ms: 90_000,
        watch_ring_capacity: 32,
        fdb_max_unavailable: 1,
    };

    let sqlite_claim_divergence_caught =
        detect_sqlite_state_divergence(&sim_config, SqliteFaultInjection::CorruptImplementerClaim)?;
    let sqlite_finalizer_divergence_caught = detect_sqlite_state_divergence(
        &sim_config,
        SqliteFaultInjection::CorruptImplementerFinalizer,
    )?;
    let sqlite_run_log_divergence_caught =
        detect_sqlite_state_divergence(&sim_config, SqliteFaultInjection::CorruptEngineRunLog)?;
    let synthetic_diff_divergence_caught = detect_synthetic_divergence(&sim_config)?;

    let (
        build_output_divergence_caught,
        build_failure_class_divergence_caught,
        build_revision_divergence_caught,
    ) = check_build_negative_divergences(0x4B49_4C4E_4255_494C)?;
    let (
        vermilion_constant_drift_caught,
        vermilion_variant_drift_caught,
        vermilion_sorry_cheat_caught,
    ) = check_vermilion_negative_drifts(workspace_root)?;
    let octet_evidence = run_octet_negative_guard_check()?;

    Ok(NegativeAssuranceMatrixReport {
        sqlite_claim_divergence_caught,
        sqlite_finalizer_divergence_caught,
        sqlite_run_log_divergence_caught,
        synthetic_diff_divergence_caught,
        build_output_divergence_caught,
        build_failure_class_divergence_caught,
        build_revision_divergence_caught,
        vermilion_constant_drift_caught,
        vermilion_variant_drift_caught,
        vermilion_sorry_cheat_caught,
        octet_evidence,
    })
}

/// Convenience helper invoking [`run_full_negative_assurance_matrix`] against
/// the crate's workspace root.
///
/// # Errors
/// Propagates any error from [`run_full_negative_assurance_matrix`].
pub fn run_workspace_negative_assurance_matrix() -> Result<NegativeAssuranceMatrixReport, String> {
    run_full_negative_assurance_matrix(&default_workspace_root())
}

#[cfg(test)]
mod tests {
    use super::*;

    // r[verify kiln.eco.assurance.octet]
    // r[verify kiln.eco.assurance.octet.gate]
    #[test]
    fn octet_guard_fails_closed_on_deliberate_violation_and_passes_clean_control()
    -> Result<(), String> {
        let first = run_octet_negative_guard_check()?;
        let second = run_octet_negative_guard_check()?;

        assert_eq!(first.schema, OCTET_NEGATIVE_EVIDENCE_SCHEMA);
        assert!(first.clean_exit_zero);
        assert_eq!(first.clean_finding_count, 0);
        assert!(first.violation_failed_closed);
        assert!(first.violation_finding_count >= 2);
        assert!(
            first
                .violation_rule_ids
                .iter()
                .any(|id| id == OCTET_RULE_UNJUSTIFIED_ALLOW)
        );
        assert!(
            first
                .violation_rule_ids
                .iter()
                .any(|id| id == OCTET_RULE_NO_UNWRAP)
        );
        assert!(first.canonical_blake3.starts_with("b3:"));
        assert_eq!(
            first.canonical_blake3, second.canonical_blake3,
            "Octet negative evidence BLAKE3 digest must be deterministic"
        );
        Ok(())
    }

    // r[verify kiln.eco.assurance.differential.sqlite]
    // r[verify kiln.eco.assurance.differential.build]
    // r[verify kiln.eco.assurance.octet.gate]
    // r[verify kiln.eco.assurance.vermilion.drift]
    #[test]
    fn full_negative_assurance_matrix_fails_closed_across_all_tiers() -> Result<(), String> {
        let report = run_workspace_negative_assurance_matrix()?;

        assert!(report.sqlite_claim_divergence_caught);
        assert!(report.sqlite_finalizer_divergence_caught);
        assert!(report.sqlite_run_log_divergence_caught);
        assert!(report.synthetic_diff_divergence_caught);
        assert!(report.build_output_divergence_caught);
        assert!(report.build_failure_class_divergence_caught);
        assert!(report.build_revision_divergence_caught);
        assert!(report.vermilion_constant_drift_caught);
        assert!(report.vermilion_variant_drift_caught);
        assert!(report.vermilion_sorry_cheat_caught);
        assert!(report.octet_evidence.clean_exit_zero);
        assert!(report.octet_evidence.violation_failed_closed);
        Ok(())
    }
}
