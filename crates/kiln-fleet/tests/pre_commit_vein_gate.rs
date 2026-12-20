//! End-to-end CLI tests for `kiln-fleet pre-commit-vein-gate`.

use std::path::Path;
use std::process::Command;

use kiln_fleet::cli::pre_commit_vein_gate::{
    MnemePlaybookPayloadV1, PRE_COMMIT_VEIN_GATE_SCHEMA_V1, PreCommitVeinGateOutput,
};
use kiln_review_core::{
    KAMACITE_VEIN_PROOF_CERT_RECEIPT_SCHEMA_V1, MNEME_PLAYBOOK_ENTRY_SCHEMA_V1, PlaybookSeverity,
};

fn bin_path() -> &'static str {
    env!("CARGO_BIN_EXE_kiln-fleet")
}

fn hex64(ch: char) -> String {
    std::iter::repeat_n(ch, 64).collect()
}

fn write_text(path: &Path, content: &str) -> Result<(), String> {
    std::fs::write(path, content)
        .map_err(|err| format!("failed to write {}: {err}", path.display()))
}

fn clean_drift_json() -> &'static str {
    r#"{
        "strictly_weaker_count": 0,
        "findings": []
    }"#
}

fn weaker_drift_json(witness: &str) -> String {
    format!(
        r#"{{
            "strictly_weaker_count": 1,
            "findings": [
                {{
                    "shared_names": ["is_valid_b3_digest"],
                    "relation": "strictly-weaker",
                    "high_confidence": true,
                    "full_input_witness": "{witness}",
                    "counterexample": "b = 65 ('A')",
                    "drift_sites": [{{ "path": "crates/kiln-types/src/lib.rs" }}]
                }}
            ]
        }}"#
    )
}

fn valid_kamacite_receipt_json(cert_path: &str) -> String {
    let cert_hex = hex64('a');
    let audit_hex = hex64('b');
    format!(
        r#"{{
            "passed": true,
            "receipt": {{
                "schema": "{KAMACITE_VEIN_PROOF_CERT_RECEIPT_SCHEMA_V1}",
                "cert_path": "{cert_path}",
                "cert_envelope": {{
                    "source_identity": {{ "hex": "{cert_hex}" }}
                }},
                "compiler_lab_audit": {{
                    "passed": true,
                    "axiom_audit_passed": true,
                    "cert_blake3": "{cert_hex}",
                    "audit_blake3": "{audit_hex}",
                    "theorem_count": 2,
                    "unapproved_axioms": []
                }}
            }}
        }}"#
    )
}

fn invalid_kamacite_receipt_json(cert_path: &str) -> String {
    let cert_hex = hex64('a');
    let wrong_hex = hex64('9');
    let audit_hex = hex64('b');
    format!(
        r#"{{
            "passed": false,
            "receipt": {{
                "schema": "{KAMACITE_VEIN_PROOF_CERT_RECEIPT_SCHEMA_V1}",
                "cert_path": "{cert_path}",
                "cert_envelope": {{
                    "source_identity": {{ "hex": "{cert_hex}" }}
                }},
                "compiler_lab_audit": {{
                    "passed": false,
                    "axiom_audit_passed": false,
                    "cert_blake3": "{wrong_hex}",
                    "audit_blake3": "{audit_hex}",
                    "theorem_count": 0,
                    "unapproved_axioms": ["sorryAx"]
                }}
            }}
        }}"#
    )
}

#[test]
fn pass_case_admits_clean_drift_and_valid_kamacite_receipt() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|err| format!("tempdir failed: {err}"))?;
    let report_path = dir.path().join("vein-report.json");
    let receipt_path = dir.path().join("kamacite-receipt.json");
    let playbook_path = dir.path().join("playbook.json");

    write_text(&report_path, clean_drift_json())?;
    write_text(
        &receipt_path,
        &valid_kamacite_receipt_json("lean/EquivCerts.lean"),
    )?;

    let output = Command::new(bin_path())
        .args([
            "pre-commit-vein-gate",
            "--repo",
            &dir.path().display().to_string(),
            "--diff-base",
            "HEAD",
            "--changed-files",
            "crates/kiln-types/src/lib.rs",
            "lean/EquivCerts.lean",
            "--vein-report",
            &report_path.display().to_string(),
            "--kamacite-receipt",
            &receipt_path.display().to_string(),
            "--emit-playbook",
            &playbook_path.display().to_string(),
            "--json",
        ])
        .output()
        .map_err(|err| format!("failed to run kiln-fleet: {err}"))?;

    assert!(
        output.status.success(),
        "expected exit 0, got {:?}; stderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !playbook_path.exists(),
        "passing gate must not emit a failure playbook file"
    );

    let parsed: PreCommitVeinGateOutput = serde_json::from_slice(&output.stdout)
        .map_err(|err| format!("invalid JSON output: {err}"))?;
    assert_eq!(parsed.schema, PRE_COMMIT_VEIN_GATE_SCHEMA_V1);
    assert!(parsed.passed);
    assert!(parsed.violations.is_empty());
    assert!(parsed.playbook_entries.is_empty());
    assert_eq!(
        parsed.verified_cert_paths,
        vec!["lean/EquivCerts.lean".to_owned()]
    );
    assert!(
        parsed.elapsed_ms < 1_000,
        "expected <1s local execution, got {}ms",
        parsed.elapsed_ms
    );
    Ok(())
}

#[test]
fn fail_fast_weaker_drift_emits_deterministic_playbook_and_stable_json() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|err| format!("tempdir failed: {err}"))?;
    let witness = "b3:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    let report_path = dir.path().join("octet-report.json");
    let playbook_a = dir.path().join("out/playbook-a.json");
    let playbook_b = dir.path().join("out/playbook-b.json");

    write_text(&report_path, &weaker_drift_json(witness))?;

    let run_once = |playbook_out: &Path| -> Result<(PreCommitVeinGateOutput, String), String> {
        let output = Command::new(bin_path())
            .args([
                "pre-commit-vein-gate",
                "--repo",
                &dir.path().display().to_string(),
                "--diff-base",
                "HEAD",
                "--octet-report",
                &report_path.display().to_string(),
                "--emit-playbook",
                &playbook_out.display().to_string(),
                "--json",
            ])
            .output()
            .map_err(|err| format!("failed to run kiln-fleet: {err}"))?;

        assert!(
            !output.status.success(),
            "expected non-zero exit on weaker semantic drift"
        );
        let parsed: PreCommitVeinGateOutput = serde_json::from_slice(&output.stdout)
            .map_err(|err| format!("invalid JSON output: {err}"))?;
        let raw_playbook = std::fs::read_to_string(playbook_out)
            .map_err(|err| format!("failed to read emitted playbook: {err}"))?;
        Ok((parsed, raw_playbook))
    };

    let (mut verdict_a, raw_playbook_a) = run_once(&playbook_a)?;
    let (mut verdict_b, raw_playbook_b) = run_once(&playbook_b)?;

    assert!(!verdict_a.passed);
    assert!(
        verdict_a.elapsed_ms < 1_000,
        "expected <1s fail-fast, got {}ms",
        verdict_a.elapsed_ms
    );
    assert_eq!(raw_playbook_a, raw_playbook_b);

    let payload: MnemePlaybookPayloadV1 = serde_json::from_str(&raw_playbook_a)
        .map_err(|err| format!("invalid playbook JSON: {err}"))?;
    assert_eq!(payload.schema, MNEME_PLAYBOOK_ENTRY_SCHEMA_V1);
    assert_eq!(payload.entry_count, payload.entries.len());
    assert_eq!(payload.gate_digest, verdict_a.gate_digest);

    let drift_entry = payload
        .entries
        .iter()
        .find(|entry| entry.rule == "vein.weaker_semantic_drift")
        .ok_or_else(|| "expected vein.weaker_semantic_drift entry".to_owned())?;
    assert_eq!(drift_entry.schema, MNEME_PLAYBOOK_ENTRY_SCHEMA_V1);
    assert_eq!(drift_entry.severity, PlaybookSeverity::Critical);
    assert_eq!(drift_entry.failing_input_witness.as_deref(), Some(witness));
    assert_eq!(
        drift_entry.affected_files,
        vec!["crates/kiln-types/src/lib.rs".to_owned()]
    );

    // Normalize timing & output path fields to verify deterministic JSON stability.
    verdict_a.elapsed_ms = 0;
    verdict_b.elapsed_ms = 0;
    verdict_a.playbook_written_to = None;
    verdict_b.playbook_written_to = None;
    assert_eq!(verdict_a, verdict_b);
    Ok(())
}

#[test]
fn invalid_kamacite_receipt_renders_human_diagnostics_with_rule_file_and_fix() -> Result<(), String>
{
    let dir = tempfile::tempdir().map_err(|err| format!("tempdir failed: {err}"))?;
    let report_path = dir.path().join("vein-report.json");
    let receipt_path = dir.path().join("bad-receipt.json");

    write_text(&report_path, clean_drift_json())?;
    write_text(
        &receipt_path,
        &invalid_kamacite_receipt_json("lean/EquivCerts.lean"),
    )?;

    let output = Command::new(bin_path())
        .args([
            "pre-commit-vein-gate",
            "--repo",
            &dir.path().display().to_string(),
            "--changed-files",
            "lean/EquivCerts.lean",
            "--vein-report",
            &report_path.display().to_string(),
            "--kamacite-receipt",
            &receipt_path.display().to_string(),
        ])
        .output()
        .map_err(|err| format!("failed to run kiln-fleet: {err}"))?;

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("pre-commit-vein-gate: FAIL"),
        "missing fail header: {stderr}"
    );
    assert!(
        stderr.contains("vein.compiler_lab_audit_failed"),
        "missing axiom audit rule: {stderr}"
    );
    assert!(
        stderr.contains("lean/EquivCerts.lean"),
        "missing affected file: {stderr}"
    );
    assert!(stderr.contains("fix:"), "missing fix hint: {stderr}");
    Ok(())
}

#[test]
fn local_vein_bin_and_git_diff_derivation_work_offline() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|err| format!("tempdir failed: {err}"))?;
    let repo_dir = dir.path().join("repo");
    std::fs::create_dir_all(&repo_dir).map_err(|err| format!("mkdir failed: {err}"))?;

    let run_git = |args: &[&str]| -> Result<(), String> {
        let status = Command::new("git")
            .args(args)
            .current_dir(&repo_dir)
            .status()
            .map_err(|err| format!("git {args:?} failed: {err}"))?;
        if !status.success() {
            return Err(format!("git {args:?} exited with {status}"));
        }
        Ok(())
    };

    run_git(&["init", "-q"])?;
    run_git(&["config", "user.email", "test@onix.local"])?;
    run_git(&["config", "user.name", "Onix Test"])?;
    write_text(&repo_dir.join("lib.rs"), "pub fn f() -> u8 { 1 }\n")?;
    run_git(&["add", "lib.rs"])?;
    run_git(&["commit", "-q", "-m", "init"])?;
    write_text(&repo_dir.join("lib.rs"), "pub fn f() -> u8 { 2 }\n")?;

    let fake_vein = dir.path().join("fake-vein.sh");
    write_text(
        &fake_vein,
        "#!/usr/bin/env sh\nprintf '{\"strictly_weaker_count\":0,\"findings\":[]}\\n'\n",
    )?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mut perms = std::fs::metadata(&fake_vein)
            .map_err(|err| format!("metadata failed: {err}"))?
            .permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&fake_vein, perms)
            .map_err(|err| format!("chmod failed: {err}"))?;
    }

    let output = Command::new(bin_path())
        .args([
            "pre-commit-vein-gate",
            "--repo",
            &repo_dir.display().to_string(),
            "--diff-base",
            "HEAD",
            "--vein-bin",
            &fake_vein.display().to_string(),
            "--json",
        ])
        .output()
        .map_err(|err| format!("failed to run kiln-fleet: {err}"))?;

    assert!(
        output.status.success(),
        "expected exit 0, stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    let parsed: PreCommitVeinGateOutput = serde_json::from_slice(&output.stdout)
        .map_err(|err| format!("invalid JSON output: {err}"))?;
    assert!(parsed.passed);
    assert_eq!(parsed.changed_files, vec!["lib.rs".to_owned()]);
    assert!(parsed.elapsed_ms < 1_000);
    Ok(())
}
