//! End-to-end CLI tests for `kiln-fleet pre-commit-vein-gate`.

use std::path::Path;
use std::process::Command;

use kiln_fleet::cli::install_shift_left_hooks::{
    INSTALL_SHIFT_LEFT_HOOKS_SCHEMA_V1, InstallShiftLeftHooksOutput,
    SHIFT_LEFT_HOOK_BEGIN_SENTINEL, SHIFT_LEFT_HOOK_END_SENTINEL,
};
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

fn make_executable(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mut perms = std::fs::metadata(path)
            .map_err(|err| format!("metadata failed: {err}"))?
            .permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(path, perms).map_err(|err| format!("chmod failed: {err}"))?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

fn weaker_drift_json_for(function_name: &str, file_path: &str, witness: &str) -> String {
    format!(
        r#"{{
            "strictly_weaker_count": 1,
            "findings": [
                {{
                    "shared_names": ["{function_name}"],
                    "relation": "strictly-weaker",
                    "high_confidence": true,
                    "full_input_witness": "{witness}",
                    "counterexample": "b = 65 ('A')",
                    "drift_sites": [{{ "path": "{file_path}" }}]
                }}
            ]
        }}"#
    )
}

#[test]
fn ingest_mneme_creates_and_idempotently_merges_rolling_playbook_store() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|err| format!("tempdir failed: {err}"))?;
    let store_path = dir.path().join(".kiln/mneme-playbook-store.json");
    let report_a = dir.path().join("drift-a.json");
    let report_b = dir.path().join("drift-b.json");
    let mneme_log = dir.path().join("mneme-args.log");
    let fake_mneme = dir.path().join("fake-mneme.sh");

    let witness_a = "b3:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    let witness_b = "b3:BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB";
    write_text(
        &report_a,
        &weaker_drift_json_for("is_valid_b3_digest", "crates/a/src/lib.rs", witness_a),
    )?;
    write_text(
        &report_b,
        &weaker_drift_json_for("parse_claim_id", "crates/b/src/lib.rs", witness_b),
    )?;
    write_text(
        &fake_mneme,
        &format!(
            "#!/usr/bin/env sh\nprintf '%s\\n' \"$*\" >> '{}'\nexit 0\n",
            mneme_log.display()
        ),
    )?;
    make_executable(&fake_mneme)?;

    // First rejection creates the rolling store.
    let run_a = Command::new(bin_path())
        .args([
            "pre-commit-vein-gate",
            "--repo",
            &dir.path().display().to_string(),
            "--diff-base",
            "HEAD",
            "--vein-report",
            &report_a.display().to_string(),
            "--ingest-mneme",
            &store_path.display().to_string(),
            "--mneme-bin",
            &fake_mneme.display().to_string(),
            "--json",
        ])
        .output()
        .map_err(|err| format!("failed to run kiln-fleet: {err}"))?;
    assert!(!run_a.status.success());
    let out_a: PreCommitVeinGateOutput = serde_json::from_slice(&run_a.stdout)
        .map_err(|err| format!("invalid JSON output: {err}"))?;
    assert!(!out_a.passed);
    assert!(out_a.mneme_ingested);
    assert_eq!(
        out_a.playbook_store_path.as_deref(),
        Some(store_path.display().to_string().as_str())
    );
    let store_after_a: MnemePlaybookPayloadV1 = serde_json::from_str(
        &std::fs::read_to_string(&store_path)
            .map_err(|err| format!("failed to read store: {err}"))?,
    )
    .map_err(|err| format!("invalid store JSON: {err}"))?;
    assert_eq!(store_after_a.schema, MNEME_PLAYBOOK_ENTRY_SCHEMA_V1);
    assert_eq!(store_after_a.entry_count, store_after_a.entries.len());
    assert!(
        store_after_a
            .entries
            .iter()
            .any(|e| e.failing_input_witness.as_deref() == Some(witness_a))
    );

    // Re-running the exact same rejection deduplicates idempotently.
    let run_a_dup = Command::new(bin_path())
        .args([
            "pre-commit-vein-gate",
            "--repo",
            &dir.path().display().to_string(),
            "--diff-base",
            "HEAD",
            "--vein-report",
            &report_a.display().to_string(),
            "--ingest-mneme",
            &store_path.display().to_string(),
            "--json",
        ])
        .output()
        .map_err(|err| format!("failed to run kiln-fleet: {err}"))?;
    assert!(!run_a_dup.status.success());
    let store_after_dup: MnemePlaybookPayloadV1 = serde_json::from_str(
        &std::fs::read_to_string(&store_path)
            .map_err(|err| format!("failed to read store: {err}"))?,
    )
    .map_err(|err| format!("invalid store JSON: {err}"))?;
    assert_eq!(store_after_dup.entries, store_after_a.entries);

    // Second distinct rejection merges without losing the first entry.
    let run_b = Command::new(bin_path())
        .args([
            "pre-commit-vein-gate",
            "--repo",
            &dir.path().display().to_string(),
            "--diff-base",
            "HEAD",
            "--vein-report",
            &report_b.display().to_string(),
            "--ingest-mneme",
            &store_path.display().to_string(),
            "--json",
        ])
        .output()
        .map_err(|err| format!("failed to run kiln-fleet: {err}"))?;
    assert!(!run_b.status.success());
    let store_after_b: MnemePlaybookPayloadV1 = serde_json::from_str(
        &std::fs::read_to_string(&store_path)
            .map_err(|err| format!("failed to read store: {err}"))?,
    )
    .map_err(|err| format!("invalid store JSON: {err}"))?;
    assert!(store_after_b.entries.len() > store_after_a.entries.len());
    assert!(store_after_b.entries.iter().any(|e| {
        e.failing_input_witness.as_deref() == Some(witness_a)
            && e.affected_files == vec!["crates/a/src/lib.rs".to_owned()]
    }));
    assert!(store_after_b.entries.iter().any(|e| {
        e.failing_input_witness.as_deref() == Some(witness_b)
            && e.affected_files == vec!["crates/b/src/lib.rs".to_owned()]
    }));

    let logged = std::fs::read_to_string(&mneme_log)
        .map_err(|err| format!("failed to read mneme log: {err}"))?;
    assert!(logged.contains("playbook ingest --input"));
    Ok(())
}

#[test]
fn install_shift_left_hooks_preserves_user_hook_is_idempotent_and_executes_live()
-> Result<(), String> {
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

    // Pre-existing user pre-commit hook that records its execution.
    let user_marker = dir.path().join("user-hook-ran");
    let pre_commit_path = repo_dir.join(".git/hooks/pre-commit");
    let post_edit_path = repo_dir.join(".kiln/post-edit-vein-guard.sh");
    let user_hook_body = format!(
        "#!/usr/bin/env sh\necho user-ok > '{}'\n",
        user_marker.display()
    );
    write_text(&pre_commit_path, &user_hook_body)?;
    make_executable(&pre_commit_path)?;

    // Fake vein binary supporting both `--find-semantic-drift` and `guard`.
    let mode_file = dir.path().join("vein-mode");
    let guard_args_log = dir.path().join("guard-args.log");
    let fake_vein = dir.path().join("fake-vein.sh");
    let witness = "b3:CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC";
    let drift_payload = weaker_drift_json_for("is_blake3_hex", "lib.rs", witness);
    write_text(
        &fake_vein,
        &format!(
            "#!/usr/bin/env sh\n\
if [ \"$1\" = \"guard\" ]; then\n\
  printf '%s\\n' \"$*\" >> '{}'\n\
  printf '{{\"mode\":\"guard\",\"weaker_drift_count\":0,\"findings\":[]}}\\n'\n\
  exit 0\n\
fi\n\
MODE=\"$(cat '{}' 2>/dev/null || echo clean)\"\n\
if [ \"$MODE\" = \"fail\" ]; then\n\
  cat <<'EOF'\n\
{drift_payload}\n\
EOF\n\
  exit 1\n\
fi\n\
printf '{{\"strictly_weaker_count\":0,\"findings\":[]}}\\n'\n\
exit 0\n",
            guard_args_log.display(),
            mode_file.display()
        ),
    )?;
    make_executable(&fake_vein)?;

    let fleet_index = dir.path().join("fleet-index.bin");
    let store_path = repo_dir.join(".kiln/rolling-playbook.json");

    // 1. --dry-run guarantees zero writes.
    let dry_run = Command::new(bin_path())
        .args([
            "install-shift-left-hooks",
            "--repo",
            &repo_dir.display().to_string(),
            "--fleet-index",
            &fleet_index.display().to_string(),
            "--playbook-store",
            &store_path.display().to_string(),
            "--vein-bin",
            &fake_vein.display().to_string(),
            "--kiln-bin",
            bin_path(),
            "--dry-run",
            "--json",
        ])
        .output()
        .map_err(|err| format!("failed to run dry-run: {err}"))?;
    assert!(
        dry_run.status.success(),
        "dry-run failed: {}",
        String::from_utf8_lossy(&dry_run.stderr)
    );
    let dry_out: InstallShiftLeftHooksOutput = serde_json::from_slice(&dry_run.stdout)
        .map_err(|err| format!("invalid dry-run JSON: {err}"))?;
    assert_eq!(dry_out.schema, INSTALL_SHIFT_LEFT_HOOKS_SCHEMA_V1);
    assert!(dry_out.dry_run);
    assert!(dry_out.changed);
    assert!(
        !post_edit_path.exists(),
        "--dry-run must not write post-edit hook"
    );
    let pre_after_dry = std::fs::read_to_string(&pre_commit_path)
        .map_err(|err| format!("failed to read pre-commit: {err}"))?;
    assert_eq!(
        pre_after_dry, user_hook_body,
        "--dry-run must not modify pre-commit"
    );

    // 2. Real install writes both hooks with 0o755 and preserves existing user hook.
    let install_1 = Command::new(bin_path())
        .args([
            "install-shift-left-hooks",
            "--repo",
            &repo_dir.display().to_string(),
            "--fleet-index",
            &fleet_index.display().to_string(),
            "--playbook-store",
            &store_path.display().to_string(),
            "--vein-bin",
            &fake_vein.display().to_string(),
            "--kiln-bin",
            bin_path(),
            "--json",
        ])
        .output()
        .map_err(|err| format!("failed to run install: {err}"))?;
    assert!(
        install_1.status.success(),
        "install failed: {}",
        String::from_utf8_lossy(&install_1.stderr)
    );
    let out_1: InstallShiftLeftHooksOutput = serde_json::from_slice(&install_1.stdout)
        .map_err(|err| format!("invalid install JSON: {err}"))?;
    assert_eq!(out_1.schema, INSTALL_SHIFT_LEFT_HOOKS_SCHEMA_V1);
    assert!(!out_1.dry_run);
    assert!(out_1.changed);

    let pre_content_1 = std::fs::read_to_string(&pre_commit_path)
        .map_err(|err| format!("failed to read pre-commit: {err}"))?;
    let post_content_1 = std::fs::read_to_string(&post_edit_path)
        .map_err(|err| format!("failed to read post-edit: {err}"))?;
    assert!(pre_content_1.contains("echo user-ok"));
    assert_eq!(
        pre_content_1
            .matches(SHIFT_LEFT_HOOK_BEGIN_SENTINEL)
            .count(),
        1
    );
    assert_eq!(
        pre_content_1.matches(SHIFT_LEFT_HOOK_END_SENTINEL).count(),
        1
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let pre_mode = std::fs::metadata(&pre_commit_path)
            .map_err(|err| format!("metadata failed: {err}"))?
            .permissions()
            .mode()
            & 0o777;
        let post_mode = std::fs::metadata(&post_edit_path)
            .map_err(|err| format!("metadata failed: {err}"))?
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(pre_mode, 0o755);
        assert_eq!(post_mode, 0o755);
    }

    // 3. Re-running install is 100% idempotent (changed=false, byte-identical).
    let install_2 = Command::new(bin_path())
        .args([
            "install-shift-left-hooks",
            "--repo",
            &repo_dir.display().to_string(),
            "--fleet-index",
            &fleet_index.display().to_string(),
            "--playbook-store",
            &store_path.display().to_string(),
            "--vein-bin",
            &fake_vein.display().to_string(),
            "--kiln-bin",
            bin_path(),
            "--json",
        ])
        .output()
        .map_err(|err| format!("failed to re-run install: {err}"))?;
    assert!(install_2.status.success());
    let out_2: InstallShiftLeftHooksOutput = serde_json::from_slice(&install_2.stdout)
        .map_err(|err| format!("invalid re-run JSON: {err}"))?;
    assert!(
        !out_2.changed,
        "re-running install must report changed=false"
    );
    assert_eq!(
        std::fs::read_to_string(&pre_commit_path).map_err(|err| format!("read failed: {err}"))?,
        pre_content_1
    );
    assert_eq!(
        std::fs::read_to_string(&post_edit_path).map_err(|err| format!("read failed: {err}"))?,
        post_content_1
    );

    // 4. Live execution of installed `.git/hooks/pre-commit`:
    //    - failing drift blocks commit AND populates rolling playbook store;
    //    - clean drift exits 0 and ran the preserved user hook.
    write_text(&mode_file, "fail")?;
    let hook_fail = Command::new(&pre_commit_path)
        .current_dir(&repo_dir)
        .output()
        .map_err(|err| format!("failed to execute pre-commit hook: {err}"))?;
    assert!(
        !hook_fail.status.success(),
        "pre-commit hook must fail closed on weaker drift"
    );
    assert!(
        user_marker.exists(),
        "preserved user pre-commit hook must run"
    );
    assert!(
        store_path.exists(),
        "failing pre-commit hook must persist rolling Mneme playbook store"
    );
    let persisted_store: MnemePlaybookPayloadV1 = serde_json::from_str(
        &std::fs::read_to_string(&store_path)
            .map_err(|err| format!("failed to read rolling store: {err}"))?,
    )
    .map_err(|err| format!("invalid rolling store JSON: {err}"))?;
    assert!(
        persisted_store
            .entries
            .iter()
            .any(|e| e.failing_input_witness.as_deref() == Some(witness))
    );

    write_text(&mode_file, "clean")?;
    let hook_pass = Command::new(&pre_commit_path)
        .current_dir(&repo_dir)
        .output()
        .map_err(|err| format!("failed to execute pre-commit hook: {err}"))?;
    assert!(
        hook_pass.status.success(),
        "pre-commit hook must pass on clean drift; stderr={}",
        String::from_utf8_lossy(&hook_pass.stderr)
    );

    // 5. Live execution of `.kiln/post-edit-vein-guard.sh`.
    let guard_run = Command::new(&post_edit_path)
        .arg(repo_dir.join("lib.rs"))
        .current_dir(&repo_dir)
        .output()
        .map_err(|err| format!("failed to execute post-edit hook: {err}"))?;
    assert!(
        guard_run.status.success(),
        "post-edit hook failed: {}",
        String::from_utf8_lossy(&guard_run.stderr)
    );
    let logged_guard_args = std::fs::read_to_string(&guard_args_log)
        .map_err(|err| format!("failed to read guard args log: {err}"))?;
    assert!(logged_guard_args.contains("--fleet-index"));
    assert!(logged_guard_args.contains(&fleet_index.display().to_string()));
    assert!(logged_guard_args.contains("--fail-on-weaker-drift --json"));
    Ok(())
}
