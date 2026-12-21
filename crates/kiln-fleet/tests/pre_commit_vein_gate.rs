//! End-to-end CLI tests for `kiln-fleet pre-commit-vein-gate`.

use std::path::Path;
use std::process::Command;

use kiln_fleet::cli::install_shift_left_hooks::{
    BatchRepoStatus, INSTALL_GIT_TEMPLATE_SCHEMA_V1, INSTALL_SHIFT_LEFT_HOOKS_BATCH_SCHEMA_V1,
    INSTALL_SHIFT_LEFT_HOOKS_SCHEMA_V1, InstallGitTemplateOutput, InstallShiftLeftHooksBatchOutput,
    InstallShiftLeftHooksOutput, SHIFT_LEFT_HOOK_BEGIN_SENTINEL, SHIFT_LEFT_HOOK_END_SENTINEL,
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
    run_git(&["add", "lib.rs"])?;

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
    write_text(&repo_dir.join("lib.rs"), "pub fn f() -> u8 { 2 }\n")?;
    run_git(&["add", "lib.rs"])?;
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

fn init_temp_git_repo(repo_dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(repo_dir)
        .map_err(|err| format!("mkdir {} failed: {err}", repo_dir.display()))?;
    for args in [
        &["init", "-q"][..],
        &["config", "user.email", "test@onix.local"][..],
        &["config", "user.name", "Onix Test"][..],
    ] {
        let status = Command::new("git")
            .args(args)
            .current_dir(repo_dir)
            .status()
            .map_err(|err| format!("git {args:?} failed: {err}"))?;
        if !status.success() {
            return Err(format!("git {args:?} exited with {status}"));
        }
    }
    write_text(&repo_dir.join("lib.rs"), "pub fn f() -> u8 { 1 }\n")?;
    for args in [&["add", "lib.rs"][..], &["commit", "-q", "-m", "init"][..]] {
        let status = Command::new("git")
            .args(args)
            .current_dir(repo_dir)
            .status()
            .map_err(|err| format!("git {args:?} failed: {err}"))?;
        if !status.success() {
            return Err(format!("git {args:?} exited with {status}"));
        }
    }
    Ok(())
}

#[test]
fn install_shift_left_hooks_workspace_root_batch_rollout_respects_only_clean_dry_run_and_idempotency()
-> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|err| format!("tempdir failed: {err}"))?;
    let ws_root = dir.path().join("workspace");
    std::fs::create_dir_all(&ws_root).map_err(|err| format!("mkdir ws failed: {err}"))?;

    let alpha = ws_root.join("alpha-clean");
    let beta = ws_root.join("beta-dirty");
    let gamma = ws_root.join("gamma-clean");
    let hidden = ws_root.join(".hidden-repo");
    let not_git = ws_root.join("not-a-repo");

    init_temp_git_repo(&alpha)?;
    init_temp_git_repo(&beta)?;
    init_temp_git_repo(&gamma)?;
    init_temp_git_repo(&hidden)?;
    std::fs::create_dir_all(&not_git).map_err(|err| format!("mkdir not_git failed: {err}"))?;

    // Make beta-dirty have in-flight WIP.
    write_text(&beta.join("lib.rs"), "pub fn f() -> u8 { 2 }\n")?;

    // Add a symlinked directory pointing at alpha-clean; batch discovery must skip symlinks.
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&alpha, ws_root.join("symlink-repo"))
            .map_err(|err| format!("symlink failed: {err}"))?;
    }

    // 0. Mutual exclusivity: --repo and --workspace-root cannot be combined.
    let conflict = Command::new(bin_path())
        .args([
            "install-shift-left-hooks",
            "--repo",
            &alpha.display().to_string(),
            "--workspace-root",
            &ws_root.display().to_string(),
        ])
        .output()
        .map_err(|err| format!("failed to run conflict check: {err}"))?;
    assert!(
        !conflict.status.success(),
        "--repo and --workspace-root must be mutually exclusive"
    );

    // 1. --dry-run --only-clean: zero writes, sorted deterministic order, dirty repo skipped.
    let dry_run = Command::new(bin_path())
        .args([
            "install-shift-left-hooks",
            "--workspace-root",
            &ws_root.display().to_string(),
            "--only-clean",
            "--dry-run",
            "--json",
        ])
        .output()
        .map_err(|err| format!("failed to run batch dry-run: {err}"))?;
    assert!(
        dry_run.status.success(),
        "batch dry-run failed: {}",
        String::from_utf8_lossy(&dry_run.stderr)
    );
    let dry_out: InstallShiftLeftHooksBatchOutput = serde_json::from_slice(&dry_run.stdout)
        .map_err(|err| format!("invalid batch dry-run JSON: {err}"))?;
    assert_eq!(dry_out.schema, INSTALL_SHIFT_LEFT_HOOKS_BATCH_SCHEMA_V1);
    assert!(dry_out.dry_run);
    assert!(dry_out.only_clean);
    assert_eq!(dry_out.total_repos, 3);
    assert_eq!(dry_out.installed_count, 2);
    assert_eq!(dry_out.unchanged_count, 0);
    assert_eq!(dry_out.skipped_count, 1);
    assert_eq!(dry_out.error_count, 0);
    let names: Vec<&str> = dry_out.repos.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, vec!["alpha-clean", "beta-dirty", "gamma-clean"]);
    let dry_statuses: Vec<BatchRepoStatus> = dry_out.repos.iter().map(|r| r.status).collect();
    assert_eq!(
        dry_statuses,
        vec![
            BatchRepoStatus::Installed,
            BatchRepoStatus::SkippedDirty,
            BatchRepoStatus::Installed,
        ]
    );
    assert!(!alpha.join(".kiln/post-edit-vein-guard.sh").exists());
    assert!(!beta.join(".kiln/post-edit-vein-guard.sh").exists());
    assert!(!gamma.join(".kiln/post-edit-vein-guard.sh").exists());

    // 2. Real batch install with --only-clean installs alpha & gamma, skips beta.
    let pass_1 = Command::new(bin_path())
        .args([
            "install-shift-left-hooks",
            "--workspace-root",
            &ws_root.display().to_string(),
            "--only-clean",
            "--json",
        ])
        .output()
        .map_err(|err| format!("failed to run batch install pass 1: {err}"))?;
    assert!(
        pass_1.status.success(),
        "batch pass 1 failed: {}",
        String::from_utf8_lossy(&pass_1.stderr)
    );
    let out_1: InstallShiftLeftHooksBatchOutput = serde_json::from_slice(&pass_1.stdout)
        .map_err(|err| format!("invalid batch pass 1 JSON: {err}"))?;
    assert_eq!(out_1.schema, INSTALL_SHIFT_LEFT_HOOKS_BATCH_SCHEMA_V1);
    assert!(!out_1.dry_run);
    assert!(out_1.only_clean);
    assert_eq!(out_1.total_repos, 3);
    assert_eq!(out_1.installed_count, 2);
    assert_eq!(out_1.unchanged_count, 0);
    assert_eq!(out_1.skipped_count, 1);
    assert_eq!(out_1.error_count, 0);
    assert!(alpha.join(".git/hooks/pre-commit").exists());
    assert!(alpha.join(".kiln/post-edit-vein-guard.sh").exists());
    assert!(gamma.join(".git/hooks/pre-commit").exists());
    assert!(gamma.join(".kiln/post-edit-vein-guard.sh").exists());
    assert!(!beta.join(".git/hooks/pre-commit").exists());
    assert!(!beta.join(".kiln/post-edit-vein-guard.sh").exists());
    assert!(!hidden.join(".kiln/post-edit-vein-guard.sh").exists());

    // 3. Idempotent second pass reports installed_count=0, unchanged_count=2, skipped_count=1.
    let pass_2 = Command::new(bin_path())
        .args([
            "install-shift-left-hooks",
            "--workspace-root",
            &ws_root.display().to_string(),
            "--only-clean",
            "--json",
        ])
        .output()
        .map_err(|err| format!("failed to run batch install pass 2: {err}"))?;
    assert!(
        pass_2.status.success(),
        "batch pass 2 failed: {}",
        String::from_utf8_lossy(&pass_2.stderr)
    );
    let out_2: InstallShiftLeftHooksBatchOutput = serde_json::from_slice(&pass_2.stdout)
        .map_err(|err| format!("invalid batch pass 2 JSON: {err}"))?;
    assert_eq!(out_2.total_repos, 3);
    assert_eq!(out_2.installed_count, 0);
    assert_eq!(out_2.unchanged_count, 2);
    assert_eq!(out_2.skipped_count, 1);
    assert_eq!(out_2.error_count, 0);
    let pass2_statuses: Vec<BatchRepoStatus> = out_2.repos.iter().map(|r| r.status).collect();
    assert_eq!(
        pass2_statuses,
        vec![
            BatchRepoStatus::Unchanged,
            BatchRepoStatus::SkippedDirty,
            BatchRepoStatus::Unchanged,
        ]
    );

    // 4. Human table summary renders cleanly.
    let human = Command::new(bin_path())
        .args([
            "install-shift-left-hooks",
            "--workspace-root",
            &ws_root.display().to_string(),
            "--only-clean",
        ])
        .output()
        .map_err(|err| format!("failed to run batch human summary: {err}"))?;
    assert!(human.status.success());
    let human_stdout = String::from_utf8_lossy(&human.stdout);
    assert!(human_stdout.contains("install-shift-left-hooks (batch"));
    assert!(human_stdout.contains("summary: total=3 installed=0 unchanged=2 skipped=1 errors=0"));
    assert!(human_stdout.contains("alpha-clean"));
    assert!(human_stdout.contains("UNCHANGED"));
    assert!(human_stdout.contains("beta-dirty"));
    assert!(human_stdout.contains("SKIPPED-DIRTY"));
    Ok(())
}

#[test]
fn four_gate_pre_commit_catches_nickel_drift_and_octet_raw_domain_string_and_emits_playbook()
-> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|err| format!("tempdir failed: {err}"))?;
    let repo_dir = dir.path().join("repo");
    init_temp_git_repo(&repo_dir)?;

    let config_dir = repo_dir.join("config");
    let src_dir = repo_dir.join("src");
    std::fs::create_dir_all(&config_dir).map_err(|err| format!("mkdir config failed: {err}"))?;
    std::fs::create_dir_all(&src_dir).map_err(|err| format!("mkdir src failed: {err}"))?;
    write_text(
        &config_dir.join("contracts.ncl"),
        "{ Hex = fun x => true }\n",
    )?;
    write_text(
        &src_dir.join("model.rs"),
        "pub struct DeployRequest { pub digest: String }\n",
    )?;

    for args in [
        &["add", "config/contracts.ncl", "src/model.rs"][..],
        &["commit", "-q", "-m", "add contracts and model"][..],
    ] {
        let status = Command::new("git")
            .args(args)
            .current_dir(&repo_dir)
            .status()
            .map_err(|err| format!("git {args:?} failed: {err}"))?;
        if !status.success() {
            return Err(format!("git {args:?} exited with {status}"));
        }
    }

    let vein_log = dir.path().join("vein.log");
    let octet_log = dir.path().join("octet.log");
    let fleet_index = dir.path().join("fleet-index.bin");
    let octet_cache = dir.path().join("octet-cache");
    let playbook_path = dir.path().join("four-gate-playbook.json");
    let witness = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

    let fake_vein = dir.path().join("fake-vein-4gate.sh");
    write_text(
        &fake_vein,
        &format!(
            "#!/usr/bin/env sh\n\
printf '%s\\n' \"$*\" >> '{}'\n\
if [ \"$1\" = \"guard\" ]; then\n\
  printf '{{\"mode\":\"guard\",\"file\":\"%s\",\"weaker_drift_count\":0,\"findings\":[]}}\\n' \"$2\"\n\
  exit 0\n\
fi\n\
if [ \"$1\" = \"--find-nickel-drift\" ]; then\n\
  cat <<'EOF'\n\
{{\n\
  \"mode\": \"find-nickel-drift\",\n\
  \"strictly_weaker_count\": 2,\n\
  \"findings\": [\n\
    {{\n\
      \"drift_path\": \"config/contracts.ncl\",\n\
      \"drift_symbol\": \"HexIdentity\",\n\
      \"relation\": \"strictly-weaker\",\n\
      \"high_confidence\": true,\n\
      \"witness\": \"{witness}\"\n\
    }},\n\
    {{\n\
      \"drift_path\": \"config/unchanged.ncl\",\n\
      \"drift_symbol\": \"IgnoredUnchanged\",\n\
      \"relation\": \"strictly-weaker\",\n\
      \"high_confidence\": true,\n\
      \"witness\": \"BBBB\"\n\
    }}\n\
  ]\n\
}}\n\
EOF\n\
  exit 0\n\
fi\n\
printf '{{\"strictly_weaker_count\":0,\"findings\":[]}}\\n'\n\
exit 0\n",
            vein_log.display()
        ),
    )?;
    make_executable(&fake_vein)?;

    let fake_octet = dir.path().join("fake-octet-4gate.sh");
    write_text(
        &fake_octet,
        &format!(
            "#!/usr/bin/env sh\n\
printf '%s\\n' \"$*\" >> '{}'\n\
cat <<'EOF'\n\
{{\n\
  \"schema_version\": \"octet-seams/v1\",\n\
  \"diagnostics\": [\n\
    {{\n\
      \"rule_id\": \"octet.seams.raw_domain_string_field\",\n\
      \"path\": \"src/model.rs\",\n\
      \"symbol\": \"DeployRequest::digest\",\n\
      \"message\": \"struct field 'digest: String' should use canonical Blake3Hex newtype\"\n\
    }}\n\
  ]\n\
}}\n\
EOF\n\
exit 1\n",
            octet_log.display()
        ),
    )?;
    make_executable(&fake_octet)?;

    // 1. Clean repo (no changed files) passes fast without invoking heavy scans.
    let clean_out = Command::new(bin_path())
        .args([
            "pre-commit-vein-gate",
            "--repo",
            &repo_dir.display().to_string(),
            "--diff-base",
            "HEAD",
            "--vein-bin",
            &fake_vein.display().to_string(),
            "--fleet-index",
            &fleet_index.display().to_string(),
            "--octet-bin",
            &fake_octet.display().to_string(),
            "--octet-cache-dir",
            &octet_cache.display().to_string(),
            "--json",
        ])
        .output()
        .map_err(|err| format!("failed to run clean 4-gate check: {err}"))?;
    assert!(
        clean_out.status.success(),
        "empty diff should pass cleanly; stderr={}",
        String::from_utf8_lossy(&clean_out.stderr)
    );
    let clean_parsed: PreCommitVeinGateOutput = serde_json::from_slice(&clean_out.stdout)
        .map_err(|err| format!("invalid clean JSON: {err}"))?;
    assert!(clean_parsed.passed);
    assert!(clean_parsed.changed_files.is_empty());
    assert!(!vein_log.exists(), "empty diff must not invoke vein");
    assert!(!octet_log.exists(), "empty diff must not invoke octet");

    // 2. Modify and stage both a `.ncl` file and a `.rs` file -> all 4 gates fire and merge diagnostics.
    write_text(
        &config_dir.join("contracts.ncl"),
        "{ HexIdentity = std.contract.from_predicate (fun v => std.string.is_match \"^[0-9a-fA-F]{64}$\" v) }\n",
    )?;
    write_text(
        &src_dir.join("model.rs"),
        "pub struct DeployRequest { pub digest: String, pub tag: u8 }\n",
    )?;
    let stage_status = Command::new("git")
        .args(["add", "config/contracts.ncl", "src/model.rs"])
        .current_dir(&repo_dir)
        .status()
        .map_err(|err| format!("git add failed: {err}"))?;
    if !stage_status.success() {
        return Err(format!("git add exited with {stage_status}"));
    }

    let fail_out = Command::new(bin_path())
        .args([
            "pre-commit-vein-gate",
            "--repo",
            &repo_dir.display().to_string(),
            "--diff-base",
            "HEAD",
            "--vein-bin",
            &fake_vein.display().to_string(),
            "--fleet-index",
            &fleet_index.display().to_string(),
            "--octet-bin",
            &fake_octet.display().to_string(),
            "--octet-cache-dir",
            &octet_cache.display().to_string(),
            "--emit-playbook",
            &playbook_path.display().to_string(),
            "--json",
        ])
        .output()
        .map_err(|err| format!("failed to run 4-gate check: {err}"))?;
    assert!(
        !fail_out.status.success(),
        "4-gate check must fail closed on .ncl drift + raw_domain_string_field"
    );

    let parsed: PreCommitVeinGateOutput = serde_json::from_slice(&fail_out.stdout)
        .map_err(|err| format!("invalid 4-gate JSON: {err}"))?;
    assert!(!parsed.passed);
    assert!(
        parsed.elapsed_ms < 1_000,
        "expected <1s local 4-gate execution, got {}ms",
        parsed.elapsed_ms
    );

    let vein_invocations = std::fs::read_to_string(&vein_log)
        .map_err(|err| format!("failed to read vein log: {err}"))?;
    assert!(vein_invocations.contains("guard"));
    assert!(vein_invocations.contains("--fleet-index"));
    assert!(vein_invocations.contains("--find-nickel-drift --json"));
    assert!(vein_invocations.contains("--find-semantic-drift --diff-base HEAD --json"));

    let octet_invocations = std::fs::read_to_string(&octet_log)
        .map_err(|err| format!("failed to read octet log: {err}"))?;
    assert!(octet_invocations.contains("seams --diff-base HEAD --changed-only"));
    assert!(octet_invocations.contains("--ban-raw-domain-validators --ban-raw-domain-strings"));
    assert!(octet_invocations.contains("--output-format json"));
    assert!(octet_invocations.contains("--cache-dir"));

    let playbook: MnemePlaybookPayloadV1 = serde_json::from_str(
        &std::fs::read_to_string(&playbook_path)
            .map_err(|err| format!("failed to read playbook: {err}"))?,
    )
    .map_err(|err| format!("invalid playbook JSON: {err}"))?;
    assert_eq!(playbook.schema, MNEME_PLAYBOOK_ENTRY_SCHEMA_V1);
    assert!(playbook.entries.iter().any(|entry| {
        entry.affected_files == vec!["config/contracts.ncl".to_owned()]
            && entry.failing_input_witness.as_deref() == Some(witness)
    }));
    assert!(playbook.entries.iter().any(|entry| {
        entry.affected_files == vec!["src/model.rs".to_owned()]
            && entry.summary.contains("DeployRequest::digest")
    }));
    assert!(
        !playbook.entries.iter().any(|entry| entry
            .affected_files
            .iter()
            .any(|f| f.contains("unchanged.ncl"))),
        "nickel drift findings on unchanged files must be filtered out"
    );
    Ok(())
}

#[test]
fn install_git_template_creates_executable_hook_is_idempotent_and_respects_dry_run()
-> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|err| format!("tempdir failed: {err}"))?;
    let template_dir = dir.path().join("kiln-git-template");
    let hook_path = template_dir.join("hooks/pre-commit");
    let fleet_index = dir.path().join("fleet-index.bin");
    let vein_bin = dir.path().join("vein");
    let octet_bin = dir.path().join("cargo-octet");
    let octet_cache = dir.path().join("octet-cache");

    // 1. --dry-run guarantees zero writes and never updates global git config.
    let dry_run = Command::new(bin_path())
        .args([
            "install-shift-left-hooks",
            "--install-git-template",
            "--template-dir",
            &template_dir.display().to_string(),
            "--fleet-index",
            &fleet_index.display().to_string(),
            "--vein-bin",
            &vein_bin.display().to_string(),
            "--octet-bin",
            &octet_bin.display().to_string(),
            "--octet-cache-dir",
            &octet_cache.display().to_string(),
            "--set-global-config",
            "--dry-run",
            "--json",
        ])
        .output()
        .map_err(|err| format!("failed to run template dry-run: {err}"))?;
    assert!(
        dry_run.status.success(),
        "template dry-run failed: {}",
        String::from_utf8_lossy(&dry_run.stderr)
    );
    let dry_out: InstallGitTemplateOutput = serde_json::from_slice(&dry_run.stdout)
        .map_err(|err| format!("invalid template dry-run JSON: {err}"))?;
    assert_eq!(dry_out.schema, INSTALL_GIT_TEMPLATE_SCHEMA_V1);
    assert_eq!(dry_out.template_dir, template_dir.display().to_string());
    assert_eq!(dry_out.pre_commit_hook, hook_path.display().to_string());
    assert!(dry_out.dry_run);
    assert!(dry_out.changed);
    assert!(!dry_out.global_config_updated);
    assert!(
        !hook_path.exists(),
        "--dry-run must not write template hook"
    );

    // 2. Real install (without --set-global-config) creates 0o755 hooks/pre-commit with managed sentinel block.
    let install_1 = Command::new(bin_path())
        .args([
            "install-shift-left-hooks",
            "--install-git-template",
            "--template-dir",
            &template_dir.display().to_string(),
            "--fleet-index",
            &fleet_index.display().to_string(),
            "--vein-bin",
            &vein_bin.display().to_string(),
            "--octet-bin",
            &octet_bin.display().to_string(),
            "--octet-cache-dir",
            &octet_cache.display().to_string(),
            "--json",
        ])
        .output()
        .map_err(|err| format!("failed to run template install: {err}"))?;
    assert!(
        install_1.status.success(),
        "template install failed: {}",
        String::from_utf8_lossy(&install_1.stderr)
    );
    let out_1: InstallGitTemplateOutput = serde_json::from_slice(&install_1.stdout)
        .map_err(|err| format!("invalid template install JSON: {err}"))?;
    assert_eq!(out_1.schema, INSTALL_GIT_TEMPLATE_SCHEMA_V1);
    assert!(!out_1.dry_run);
    assert!(out_1.changed);
    assert!(!out_1.global_config_updated);
    assert!(hook_path.exists());

    let content_1 = std::fs::read_to_string(&hook_path)
        .map_err(|err| format!("failed to read template hook: {err}"))?;
    assert_eq!(content_1.matches(SHIFT_LEFT_HOOK_BEGIN_SENTINEL).count(), 1);
    assert_eq!(content_1.matches(SHIFT_LEFT_HOOK_END_SENTINEL).count(), 1);
    assert!(content_1.contains("--fleet-index"));
    assert!(content_1.contains("--vein-bin"));
    assert!(content_1.contains("--octet-bin"));
    assert!(content_1.contains("--octet-cache-dir"));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&hook_path)
            .map_err(|err| format!("metadata failed: {err}"))?
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o755);
    }

    // 3. Re-running is 100% idempotent (changed=false, byte-identical).
    let install_2 = Command::new(bin_path())
        .args([
            "install-shift-left-hooks",
            "--install-git-template",
            "--template-dir",
            &template_dir.display().to_string(),
            "--fleet-index",
            &fleet_index.display().to_string(),
            "--vein-bin",
            &vein_bin.display().to_string(),
            "--octet-bin",
            &octet_bin.display().to_string(),
            "--octet-cache-dir",
            &octet_cache.display().to_string(),
            "--json",
        ])
        .output()
        .map_err(|err| format!("failed to re-run template install: {err}"))?;
    assert!(install_2.status.success());
    let out_2: InstallGitTemplateOutput = serde_json::from_slice(&install_2.stdout)
        .map_err(|err| format!("invalid template re-run JSON: {err}"))?;
    assert!(!out_2.changed);
    assert!(!out_2.global_config_updated);
    assert_eq!(
        std::fs::read_to_string(&hook_path).map_err(|err| format!("read failed: {err}"))?,
        content_1
    );
    Ok(())
}

#[test]
fn pre_commit_gate_drains_large_stdout_without_deadlock_refuses_over_32_files_and_path_traversal()
-> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|err| format!("tempdir failed: {err}"))?;
    let repo_dir = dir.path().join("repo");
    init_temp_git_repo(&repo_dir)?;

    // 1. >64 KiB stdout from local vein binary MUST NOT deadlock pipes.
    let big_vein = dir.path().join("big-vein.sh");
    let big_pad = "x".repeat(96 * 1024);
    write_text(
        &big_vein,
        &format!(
            "#!/usr/bin/env sh\nprintf '{{\"strictly_weaker_count\":0,\"findings\":[],\"pad\":\"{big_pad}\"}}\\n'\n"
        ),
    )?;
    make_executable(&big_vein)?;

    write_text(&repo_dir.join("lib.rs"), "pub fn f() -> u8 { 9 }\n")?;
    let add_status = Command::new("git")
        .args(["add", "lib.rs"])
        .current_dir(&repo_dir)
        .status()
        .map_err(|err| format!("git add failed: {err}"))?;
    assert!(add_status.success());

    let big_out = Command::new(bin_path())
        .args([
            "pre-commit-vein-gate",
            "--repo",
            &repo_dir.display().to_string(),
            "--vein-bin",
            &big_vein.display().to_string(),
            "--json",
        ])
        .output()
        .map_err(|err| format!("failed to run big stdout test: {err}"))?;
    assert!(
        big_out.status.success(),
        ">64 KiB stdout must not deadlock; stderr={}",
        String::from_utf8_lossy(&big_out.stderr)
    );

    // 2. >32 changed `.rs` files MUST fail closed with TooManyChangedFiles (never silently truncate!).
    let mut many_args = vec![
        "pre-commit-vein-gate".to_owned(),
        "--repo".to_owned(),
        repo_dir.display().to_string(),
        "--vein-bin".to_owned(),
        big_vein.display().to_string(),
        "--changed-files".to_owned(),
    ];
    for idx in 0..33 {
        let rel = format!("src/file_{idx}.rs");
        let full = repo_dir.join(&rel);
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
        }
        write_text(&full, "pub fn ok() {}\n")?;
        many_args.push(rel);
    }
    let over_cap = Command::new(bin_path())
        .args(&many_args)
        .output()
        .map_err(|err| format!("failed to run >32 files test: {err}"))?;
    assert!(
        !over_cap.status.success(),
        ">32 changed files must fail closed instead of silently skipping file #33"
    );
    let over_cap_stderr = String::from_utf8_lossy(&over_cap.stderr);
    assert!(
        over_cap_stderr.contains("TooManyChangedFiles"),
        "expected TooManyChangedFiles diagnostic, got: {over_cap_stderr}"
    );

    // 3. `../../outside.rs` path traversal MUST be rejected fail-closed!
    let traversal = Command::new(bin_path())
        .args([
            "pre-commit-vein-gate",
            "--repo",
            &repo_dir.display().to_string(),
            "--vein-bin",
            &big_vein.display().to_string(),
            "--changed-files",
            "../../outside.rs",
        ])
        .output()
        .map_err(|err| format!("failed to run traversal test: {err}"))?;
    assert!(
        !traversal.status.success(),
        "../../outside.rs traversal must fail closed"
    );

    // 4. Non-High StrictlyWeaker finding WITHOUT witness MUST fail closed!
    let low_weaker_report = dir.path().join("low-weaker.json");
    write_text(
        &low_weaker_report,
        r#"{
            "strictly_weaker_count": 0,
            "findings": [
                {
                    "function_name": "weak_check",
                    "file_path": "lib.rs",
                    "relation": "strictly-weaker",
                    "confidence": "low"
                }
            ]
        }"#,
    )?;
    let low_weaker_out = Command::new(bin_path())
        .args([
            "pre-commit-vein-gate",
            "--repo",
            &repo_dir.display().to_string(),
            "--changed-files",
            "lib.rs",
            "--vein-report",
            &low_weaker_report.display().to_string(),
            "--json",
        ])
        .output()
        .map_err(|err| format!("failed to run low-confidence weaker test: {err}"))?;
    assert!(
        !low_weaker_out.status.success(),
        "non-High StrictlyWeaker finding without witness must fail closed"
    );
    Ok(())
}

#[test]
fn pre_commit_gate_binds_lean_cert_content_hash_and_verifies_ed25519_receipt_signatures()
-> Result<(), String> {
    use ed25519_dalek::{Signer as _, SigningKey};
    use kiln_review_core::merge_train::{
        CompilerLabAuditBinding, KamaciteVeinProofCertReceiptV1, canonical_receipt_signing_payload,
    };

    let dir = tempfile::tempdir().map_err(|err| format!("tempdir failed: {err}"))?;
    let repo_dir = dir.path().join("repo");
    init_temp_git_repo(&repo_dir)?;

    let lean_dir = repo_dir.join("lean");
    std::fs::create_dir_all(&lean_dir).map_err(|err| err.to_string())?;
    let cert_bytes = b"theorem equiv_ok : True := trivial\n";
    let cert_path_disk = lean_dir.join("EquivCerts.lean");
    std::fs::write(&cert_path_disk, cert_bytes).map_err(|err| err.to_string())?;
    let add_status = Command::new("git")
        .args(["add", "lean/EquivCerts.lean"])
        .current_dir(&repo_dir)
        .status()
        .map_err(|err| err.to_string())?;
    assert!(add_status.success());

    let head_sha_out = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(&repo_dir)
        .output()
        .map_err(|err| err.to_string())?;
    let head_sha = String::from_utf8_lossy(&head_sha_out.stdout)
        .trim()
        .to_owned();

    let report_path = dir.path().join("clean-report.json");
    write_text(&report_path, clean_drift_json())?;

    // 1. Fake receipt with WRONG .lean content hash MUST be rejected fail-closed!
    let fake_receipt_path = dir.path().join("fake-receipt.json");
    write_text(
        &fake_receipt_path,
        &valid_kamacite_receipt_json("lean/EquivCerts.lean"),
    )?;
    let fake_out = Command::new(bin_path())
        .args([
            "pre-commit-vein-gate",
            "--repo",
            &repo_dir.display().to_string(),
            "--vein-report",
            &report_path.display().to_string(),
            "--kamacite-receipt",
            &fake_receipt_path.display().to_string(),
            "--json",
        ])
        .output()
        .map_err(|err| err.to_string())?;
    assert!(
        !fake_out.status.success(),
        "fake JSON receipt with wrong .lean content hash must fail closed"
    );

    // 2. Real receipt matching actual .lean bytes + signed with Ed25519 verifier key PASSES!
    let actual_cert_b3 = blake3::hash(cert_bytes).to_hex().to_string();
    let audit_b3 = hex64('b');
    let signing_key = SigningKey::from_bytes(&[0x42u8; 32]);
    let pubkey_hex: String = signing_key
        .verifying_key()
        .to_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let receipt_struct = KamaciteVeinProofCertReceiptV1 {
        schema: KAMACITE_VEIN_PROOF_CERT_RECEIPT_SCHEMA_V1.to_owned(),
        passed: true,
        cert_path: "lean/EquivCerts.lean".to_owned(),
        cert_envelope_blake3: actual_cert_b3.clone(),
        compiler_lab_audit: Some(CompilerLabAuditBinding {
            passed: true,
            axiom_audit_passed: true,
            cert_blake3: actual_cert_b3.clone(),
            audit_blake3: audit_b3.clone(),
            theorem_count: 1,
            unapproved_axioms: Vec::new(),
        }),
    };
    let payload = canonical_receipt_signing_payload(&receipt_struct, Some(&head_sha));
    let signature = signing_key.sign(&payload);
    let sig_hex: String = signature
        .to_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();

    let signed_receipt_path = dir.path().join("signed-receipt.json");
    write_text(
        &signed_receipt_path,
        &format!(
            r#"{{
                "passed": true,
                "head_sha": "{head_sha}",
                "verifier_pubkey_hex": "{pubkey_hex}",
                "signature_hex": "{sig_hex}",
                "receipt": {{
                    "schema": "{KAMACITE_VEIN_PROOF_CERT_RECEIPT_SCHEMA_V1}",
                    "cert_path": "lean/EquivCerts.lean",
                    "cert_envelope": {{
                        "source_identity": {{ "hex": "{actual_cert_b3}" }}
                    }},
                    "compiler_lab_audit": {{
                        "passed": true,
                        "axiom_audit_passed": true,
                        "cert_blake3": "{actual_cert_b3}",
                        "audit_blake3": "{audit_b3}",
                        "theorem_count": 1,
                        "unapproved_axioms": []
                    }}
                }}
            }}"#
        ),
    )?;

    let signed_ok = Command::new(bin_path())
        .args([
            "pre-commit-vein-gate",
            "--repo",
            &repo_dir.display().to_string(),
            "--vein-report",
            &report_path.display().to_string(),
            "--kamacite-receipt",
            &signed_receipt_path.display().to_string(),
            "--verifier-pubkey",
            &pubkey_hex,
            "--json",
        ])
        .output()
        .map_err(|err| err.to_string())?;
    assert!(
        signed_ok.status.success(),
        "valid Ed25519-signed receipt bound to actual .lean bytes and head_sha must pass; stderr={}",
        String::from_utf8_lossy(&signed_ok.stderr)
    );

    // 3. Same receipt checked against a DIFFERENT trusted verifier key MUST fail closed!
    let other_key = SigningKey::from_bytes(&[0x99u8; 32]);
    let other_pk_hex: String = other_key
        .verifying_key()
        .to_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let untrusted_out = Command::new(bin_path())
        .args([
            "pre-commit-vein-gate",
            "--repo",
            &repo_dir.display().to_string(),
            "--vein-report",
            &report_path.display().to_string(),
            "--kamacite-receipt",
            &signed_receipt_path.display().to_string(),
            "--verifier-pubkey",
            &other_pk_hex,
            "--json",
        ])
        .output()
        .map_err(|err| err.to_string())?;
    assert!(
        !untrusted_out.status.success(),
        "receipt signed by untrusted verifier key must fail closed"
    );
    Ok(())
}

#[test]
fn pre_commit_vein_gate_invalid_custom_diff_base_fails_closed() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|err| format!("tempdir failed: {err}"))?;
    let repo_dir = dir.path().join("repo");
    init_temp_git_repo(&repo_dir)?;

    let out = Command::new(bin_path())
        .args([
            "pre-commit-vein-gate",
            "--repo",
            &repo_dir.display().to_string(),
            "--diff-base",
            "refs/heads/does-not-exist-9999",
            "--json",
        ])
        .output()
        .map_err(|err| format!("failed to run pre-commit-vein-gate: {err}"))?;
    assert!(
        !out.status.success(),
        "invalid custom --diff-base must fail closed instead of being treated as unborn HEAD; stdout={}",
        String::from_utf8_lossy(&out.stdout)
    );
    Ok(())
}
