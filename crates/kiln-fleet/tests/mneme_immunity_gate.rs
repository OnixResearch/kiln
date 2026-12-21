//! End-to-end CLI tests for Wave 47 closed-loop bug immunity:
//! `kiln-fleet mneme-record-incident`, `kiln-fleet mneme-compile-guards`,
//! and Gate #5 (`mneme_compiled_guards`) in `kiln-fleet pre-commit-vein-gate`.

use std::path::Path;
use std::process::Command;

use kiln_fleet::cli::mneme_guards::{
    MNEME_RECORD_INCIDENT_SCHEMA_V1, MnemeCompileGuardsOutput, MnemeRecordIncidentOutput,
};
use kiln_fleet::cli::pre_commit_vein_gate::{
    MnemePlaybookPayloadV1, PRE_COMMIT_VEIN_GATE_SCHEMA_V1, PreCommitVeinGateOutput,
};
use kiln_review_core::{
    CompiledMnemeGuardPack, IncidentOrigin, MNEME_COMPILED_GUARDS_SCHEMA_V1,
    MNEME_PLAYBOOK_ENTRY_SCHEMA_V1, PlaybookSeverity,
};

fn bin_path() -> &'static str {
    env!("CARGO_BIN_EXE_kiln-fleet")
}

fn write_text(path: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|err| format!("failed to mkdir {}: {err}", parent.display()))?;
    }
    std::fs::write(path, content)
        .map_err(|err| format!("failed to write {}: {err}", path.display()))
}

fn clean_drift_json() -> &'static str {
    r#"{"strictly_weaker_count": 0, "findings": []}"#
}

fn init_git_repo(repo_dir: &Path) -> Result<(), String> {
    let run_git = |args: &[&str]| -> Result<(), String> {
        let status = Command::new("git")
            .args(args)
            .current_dir(repo_dir)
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
    Ok(())
}

#[test]
fn chaoscontrol_incident_compiles_and_blocks_pre_commit_until_replaced() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|err| format!("tempdir failed: {err}"))?;
    let repo_dir = dir.path().join("repo");
    std::fs::create_dir_all(&repo_dir).map_err(|err| format!("mkdir failed: {err}"))?;
    init_git_repo(&repo_dir)?;

    let report_path = dir.path().join("chaoscontrol-counterexample.json");
    let store_path = dir.path().join("playbook/mneme-playbook-store.json");
    let compiled_path = dir.path().join("guards/mneme-compiled-guards.json");
    let drift_report_path = dir.path().join("clean-drift.json");

    write_text(
        &report_path,
        r#"{
            "seed": 470001,
            "invariant": "no_unbounded_process_spawn",
            "offending_symbol": "std::process::Command::new",
            "scope_glob": "crates/**/src/**/*.rs",
            "replacement_hint": "bounded_exec::BoundedCommand::new",
            "file_path": "crates/worker/src/exec.rs",
            "witness": "seed=470001 child process hung without bounded_exec deadline"
        }"#,
    )?;
    write_text(&drift_report_path, clean_drift_json())?;

    // 1. Record chaoscontrol incident and compile guards atomically.
    let record_out = Command::new(bin_path())
        .args([
            "mneme-record-incident",
            "--store",
            &store_path.display().to_string(),
            "--from-chaoscontrol",
            &report_path.display().to_string(),
            "--compile-out",
            &compiled_path.display().to_string(),
            "--json",
        ])
        .output()
        .map_err(|err| format!("mneme-record-incident failed: {err}"))?;
    assert!(
        record_out.status.success(),
        "mneme-record-incident failed: {}",
        String::from_utf8_lossy(&record_out.stderr)
    );

    let recorded: MnemeRecordIncidentOutput = serde_json::from_slice(&record_out.stdout)
        .map_err(|err| format!("invalid record JSON: {err}"))?;
    assert_eq!(recorded.schema, MNEME_RECORD_INCIDENT_SCHEMA_V1);
    assert_eq!(recorded.total_store_entries, 1);
    assert_eq!(recorded.compiled_rule_count, Some(1));
    assert_eq!(
        recorded.entry.incident_origin,
        Some(IncidentOrigin::ChaosControlCounterexample {
            seed: 470001,
            invariant: "no_unbounded_process_spawn".to_owned(),
        })
    );
    let guard = recorded
        .entry
        .executable_guard
        .as_ref()
        .ok_or_else(|| "expected executable_guard".to_owned())?;
    assert_eq!(guard.rule_blake3.len(), 64);

    let compiled_pack: CompiledMnemeGuardPack = serde_json::from_str(
        &std::fs::read_to_string(&compiled_path)
            .map_err(|err| format!("read compiled pack failed: {err}"))?,
    )
    .map_err(|err| format!("parse compiled pack failed: {err}"))?;
    assert_eq!(compiled_pack.schema, MNEME_COMPILED_GUARDS_SCHEMA_V1);
    assert_eq!(compiled_pack.rules.len(), 1);
    assert_eq!(
        compiled_pack.compiled_blake3.as_str(),
        recorded.compiled_blake3.as_deref().unwrap_or_default()
    );

    // 2. Commit initial clean file, then stage a change re-introducing the forbidden pattern.
    let target_file = repo_dir.join("crates/worker/src/exec.rs");
    write_text(&target_file, "pub fn init() {}\n")?;
    let add_status = Command::new("git")
        .args(["add", "."])
        .current_dir(&repo_dir)
        .status()
        .map_err(|err| format!("git add failed: {err}"))?;
    assert!(add_status.success());
    let commit_status = Command::new("git")
        .args(["commit", "-q", "-m", "init"])
        .current_dir(&repo_dir)
        .status()
        .map_err(|err| format!("git commit failed: {err}"))?;
    assert!(commit_status.success());

    write_text(
        &target_file,
        "pub fn run_job() {\n    let _ = std::process::Command::new(\"sh\");\n}\n",
    )?;
    let stage_bad_status = Command::new("git")
        .args(["add", "crates/worker/src/exec.rs"])
        .current_dir(&repo_dir)
        .status()
        .map_err(|err| format!("git add bad change failed: {err}"))?;
    assert!(stage_bad_status.success());

    // 3. pre-commit-vein-gate MUST block the commit via Gate #5 (JSON and human).
    let blocked_json_out = Command::new(bin_path())
        .args([
            "pre-commit-vein-gate",
            "--repo",
            &repo_dir.display().to_string(),
            "--diff-base",
            "HEAD",
            "--vein-report",
            &drift_report_path.display().to_string(),
            "--mneme-guards",
            &compiled_path.display().to_string(),
            "--json",
        ])
        .output()
        .map_err(|err| format!("pre-commit-vein-gate failed: {err}"))?;
    assert!(
        !blocked_json_out.status.success(),
        "expected Gate #5 to block forbidden pattern"
    );
    let blocked: PreCommitVeinGateOutput = serde_json::from_slice(&blocked_json_out.stdout)
        .map_err(|err| format!("invalid gate JSON: {err}"))?;
    assert_eq!(blocked.schema, PRE_COMMIT_VEIN_GATE_SCHEMA_V1);
    assert!(!blocked.passed);
    assert_eq!(blocked.mneme_guard_violations.len(), 1);
    let violation = blocked
        .mneme_guard_violations
        .first()
        .ok_or_else(|| "expected violation".to_owned())?;
    assert_eq!(violation.file_path, "crates/worker/src/exec.rs");
    assert_eq!(violation.line, 2);
    assert_eq!(violation.matched_pattern, "std::process::Command::new");
    assert_eq!(
        violation.replacement_hint.as_deref(),
        Some("bounded_exec::BoundedCommand::new")
    );
    assert_eq!(violation.severity, "error");

    // Verify human output names rule, file:line, pattern, and fix hint.
    let blocked_human = Command::new(bin_path())
        .args([
            "pre-commit-vein-gate",
            "--repo",
            &repo_dir.display().to_string(),
            "--diff-base",
            "HEAD",
            "--vein-report",
            &drift_report_path.display().to_string(),
            "--mneme-guards",
            &compiled_path.display().to_string(),
        ])
        .output()
        .map_err(|err| format!("pre-commit-vein-gate human failed: {err}"))?;
    assert!(!blocked_human.status.success());
    let human_stderr = String::from_utf8_lossy(&blocked_human.stderr);
    assert!(human_stderr.contains("mneme_compiled_guards::"));
    assert!(human_stderr.contains("crates/worker/src/exec.rs:2"));
    assert!(human_stderr.contains("bounded_exec::BoundedCommand::new"));

    // 4. Replace forbidden pattern with the hint -> Gate #5 PASSES!
    write_text(
        &target_file,
        "pub fn run_job() {\n    let _ = bounded_exec::BoundedCommand::new(\"sh\");\n}\n",
    )?;
    let stage_fix_status = Command::new("git")
        .args(["add", "crates/worker/src/exec.rs"])
        .current_dir(&repo_dir)
        .status()
        .map_err(|err| format!("git add fixed change failed: {err}"))?;
    assert!(stage_fix_status.success());
    let pass_out = Command::new(bin_path())
        .args([
            "pre-commit-vein-gate",
            "--repo",
            &repo_dir.display().to_string(),
            "--diff-base",
            "HEAD",
            "--vein-report",
            &drift_report_path.display().to_string(),
            "--mneme-guards",
            &compiled_path.display().to_string(),
            "--json",
        ])
        .output()
        .map_err(|err| format!("pre-commit-vein-gate pass failed: {err}"))?;
    assert!(
        pass_out.status.success(),
        "expected Gate #5 to pass after applying fix hint; stderr={}",
        String::from_utf8_lossy(&pass_out.stderr)
    );
    let passed: PreCommitVeinGateOutput = serde_json::from_slice(&pass_out.stdout)
        .map_err(|err| format!("invalid pass JSON: {err}"))?;
    assert!(passed.passed);
    assert!(passed.mneme_guard_violations.is_empty());
    Ok(())
}

#[test]
fn mneme_compile_guards_is_deterministic_atomic_and_backward_compatible_with_legacy_store()
-> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|err| format!("tempdir failed: {err}"))?;
    let store_path = dir.path().join("mneme-playbook-store.json");
    let out_a = dir.path().join("compiled-a/guards.json");
    let out_b = dir.path().join("compiled-b/guards.json");

    // Seed a legacy store lacking `executable_guard` and `incident_origin`.
    let legacy_digest = "a".repeat(64);
    let legacy_store = format!(
        r#"{{
            "schema": "{MNEME_PLAYBOOK_ENTRY_SCHEMA_V1}",
            "gate_digest": "{legacy_digest}",
            "diff_base": "HEAD",
            "entry_count": 1,
            "entries": [
                {{
                    "schema": "{MNEME_PLAYBOOK_ENTRY_SCHEMA_V1}",
                    "entry_digest": "{legacy_digest}",
                    "rule": "vein.weaker_semantic_drift",
                    "category": "semantic_drift",
                    "severity": "critical",
                    "title": "Legacy entry without executable_guard",
                    "summary": "Old entry from Wave 44 store",
                    "remediation": "Tighten validator",
                    "affected_files": ["crates/kiln-types/src/lib.rs"],
                    "tags": ["kiln", "vein-gate"]
                }}
            ]
        }}"#
    );
    write_text(&store_path, &legacy_store)?;

    // Record two manual incidents into the legacy store (in reverse alphabetical rule_id order).
    let rec_z = Command::new(bin_path())
        .args([
            "mneme-record-incident",
            "--store",
            &store_path.display().to_string(),
            "--rule-id",
            "z-no-todo",
            "--pattern",
            "todo!(",
            "--rationale",
            "Never ship todo! macros",
            "--scope",
            "**/*.rs",
            "--replacement",
            "return Err(...)",
            "--seed",
            "77",
            "--json",
        ])
        .output()
        .map_err(|err| format!("record z failed: {err}"))?;
    assert!(rec_z.status.success());

    let rec_a = Command::new(bin_path())
        .args([
            "mneme-record-incident",
            "--store",
            &store_path.display().to_string(),
            "--rule-id",
            "a-no-sleep",
            "--pattern",
            "std::thread::sleep",
            "--rationale",
            "Avoid wall-clock sleep in deterministic simulation",
            "--scope",
            "crates/**/src/**/*.rs",
            "--replacement",
            "sim_clock.advance(...)",
            "--severity",
            "warning",
            "--json",
        ])
        .output()
        .map_err(|err| format!("record a failed: {err}"))?;
    assert!(rec_a.status.success());

    // Confirm legacy entry is still preserved alongside both new guarded entries.
    let updated_store: MnemePlaybookPayloadV1 = serde_json::from_str(
        &std::fs::read_to_string(&store_path).map_err(|err| format!("read store failed: {err}"))?,
    )
    .map_err(|err| format!("parse store failed: {err}"))?;
    assert_eq!(updated_store.entries.len(), 3);
    assert!(
        updated_store
            .entries
            .iter()
            .any(|entry| entry.entry_digest == legacy_digest
                && entry.severity == PlaybookSeverity::Critical)
    );

    // Compile twice to separate paths and assert byte-for-byte determinism and clean atomic dir.
    let compile_a = Command::new(bin_path())
        .args([
            "mneme-compile-guards",
            "--store",
            &store_path.display().to_string(),
            "--out",
            &out_a.display().to_string(),
            "--json",
        ])
        .output()
        .map_err(|err| format!("compile a failed: {err}"))?;
    assert!(compile_a.status.success());

    let compile_b = Command::new(bin_path())
        .args([
            "mneme-compile-guards",
            "--store",
            &store_path.display().to_string(),
            "--out",
            &out_b.display().to_string(),
            "--json",
        ])
        .output()
        .map_err(|err| format!("compile b failed: {err}"))?;
    assert!(compile_b.status.success());

    let bytes_a = std::fs::read(&out_a).map_err(|err| format!("read out_a failed: {err}"))?;
    let bytes_b = std::fs::read(&out_b).map_err(|err| format!("read out_b failed: {err}"))?;
    assert_eq!(
        bytes_a, bytes_b,
        "compiled guard pack must be byte-deterministic"
    );

    let parsed_a: MnemeCompileGuardsOutput = serde_json::from_slice(&compile_a.stdout)
        .map_err(|err| format!("parse compile_a stdout failed: {err}"))?;
    assert_eq!(parsed_a.schema, MNEME_COMPILED_GUARDS_SCHEMA_V1);
    assert_eq!(parsed_a.source_playbook_entries, 3);
    assert_eq!(parsed_a.rule_count, 2);
    // Rules must be deterministically sorted by rule_id (`a-no-sleep` before `z-no-todo`).
    let rule_ids: Vec<&str> = parsed_a.rules.iter().map(|r| r.rule_id.as_str()).collect();
    assert_eq!(rule_ids, vec!["a-no-sleep", "z-no-todo"]);

    // Verify no leftover staging temp files exist next to the atomic target.
    let parent_dir = out_a
        .parent()
        .ok_or_else(|| "missing parent dir".to_owned())?;
    let entries: Vec<String> = std::fs::read_dir(parent_dir)
        .map_err(|err| format!("read_dir failed: {err}"))?
        .filter_map(|res| res.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries, vec!["guards.json".to_owned()]);
    Ok(())
}

#[test]
fn pre_commit_vein_gate_auto_discovers_default_cache_and_handles_warning_severity()
-> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|err| format!("tempdir failed: {err}"))?;
    let fake_home = dir.path().join("home");
    let repo_dir = dir.path().join("repo");
    std::fs::create_dir_all(&repo_dir).map_err(|err| format!("mkdir failed: {err}"))?;

    let store_path = dir.path().join("store.json");
    let default_guards_path = fake_home.join(".cache/vein/mneme-compiled-guards.json");
    let drift_report_path = dir.path().join("clean-drift.json");
    write_text(&drift_report_path, clean_drift_json())?;

    // Record a warning-only rule and compile it into $HOME/.cache/vein/mneme-compiled-guards.json.
    let rec = Command::new(bin_path())
        .args([
            "mneme-record-incident",
            "--store",
            &store_path.display().to_string(),
            "--rule-id",
            "warn-raw-sleep",
            "--pattern",
            "std::thread::sleep",
            "--rationale",
            "Prefer deterministic timer",
            "--severity",
            "warning",
            "--compile-out",
            &default_guards_path.display().to_string(),
        ])
        .output()
        .map_err(|err| format!("record warning failed: {err}"))?;
    assert!(rec.status.success());

    let src_file = repo_dir.join("crates/sim/src/lib.rs");
    write_text(
        &src_file,
        "pub fn wait_a_bit() { std::thread::sleep(std::time::Duration::from_millis(1)); }\n",
    )?;

    // Run pre-commit-vein-gate WITHOUT --mneme-guards, pointing HOME at fake_home.
    let out = Command::new(bin_path())
        .env("HOME", &fake_home)
        .args([
            "pre-commit-vein-gate",
            "--repo",
            &repo_dir.display().to_string(),
            "--changed-files",
            "crates/sim/src/lib.rs",
            "--vein-report",
            &drift_report_path.display().to_string(),
            "--json",
        ])
        .output()
        .map_err(|err| format!("pre-commit-vein-gate failed: {err}"))?;

    // Warning severity must NOT block the commit, but MUST be surfaced in JSON output.
    assert!(
        out.status.success(),
        "warning-level mneme guard should not block commit; stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let parsed: PreCommitVeinGateOutput =
        serde_json::from_slice(&out.stdout).map_err(|err| format!("invalid JSON: {err}"))?;
    assert!(parsed.passed);
    assert_eq!(parsed.mneme_guard_violations.len(), 1);
    assert_eq!(
        parsed
            .mneme_guard_violations
            .first()
            .map(|v| v.severity.as_str()),
        Some("warning")
    );
    Ok(())
}

#[test]
fn gate5_enforces_kamacite_nickel_tightening_and_vein_weaker_drift_rules_end_to_end()
-> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|err| format!("tempdir failed: {err}"))?;
    let repo_dir = dir.path().join("repo");
    std::fs::create_dir_all(&repo_dir).map_err(|err| format!("mkdir failed: {err}"))?;

    let store_path = dir.path().join("store.json");
    let compiled_path = dir.path().join("compiled-guards.json");
    let drift_report_path = dir.path().join("clean-drift.json");
    let ncl_report_path = dir.path().join("kamacite-ncl-incident.json");
    let vein_report_path = dir.path().join("vein-drift-incident.json");
    write_text(&drift_report_path, clean_drift_json())?;

    write_text(
        &ncl_report_path,
        r#"{
            "seed": 8801,
            "kind": "kamacite_contract_tightening",
            "rule_id": "ncl-blake3-tight",
            "invariant": "blake3_hex_64_lower",
            "contract_name": "Blake3Hex",
            "min_len": 64,
            "max_len": 64,
            "required_substring": "^[0-9a-f]{64}$"
        }"#,
    )?;
    write_text(
        &vein_report_path,
        r#"{
            "seed": 8802,
            "backend": "rustc-mir",
            "kind": "vein_weaker_drift_rule",
            "rule_id": "rs-hex-guard",
            "invariant": "is_hex64_requires_lowercase_check",
            "canonical_fn": "is_hex64",
            "required_guard_tokens": ["is_ascii_lowercase", "64"]
        }"#,
    )?;

    for report in [&ncl_report_path, &vein_report_path] {
        let status = Command::new(bin_path())
            .args([
                "mneme-record-incident",
                "--store",
                &store_path.display().to_string(),
                "--from-chaoscontrol",
                &report.display().to_string(),
                "--compile-out",
                &compiled_path.display().to_string(),
            ])
            .status()
            .map_err(|err| format!("record failed: {err}"))?;
        assert!(status.success());
    }

    let ncl_file = repo_dir.join("config/contracts.ncl");
    let rs_file = repo_dir.join("crates/types/src/lib.rs");
    write_text(
        &ncl_file,
        "let Blake3Hex = std.contract.from_predicate (fun s => std.string.length s >= 16) in { Blake3Hex }\n",
    )?;
    write_text(
        &rs_file,
        "pub fn is_hex64(s: &str) -> bool { s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()) }\n",
    )?;

    // Weakened files must both be caught and block Gate #5.
    let fail_out = Command::new(bin_path())
        .args([
            "pre-commit-vein-gate",
            "--repo",
            &repo_dir.display().to_string(),
            "--changed-files",
            "config/contracts.ncl",
            "crates/types/src/lib.rs",
            "--vein-report",
            &drift_report_path.display().to_string(),
            "--mneme-guards",
            &compiled_path.display().to_string(),
            "--json",
        ])
        .output()
        .map_err(|err| format!("gate fail run failed: {err}"))?;
    assert!(!fail_out.status.success());
    let fail_parsed: PreCommitVeinGateOutput = serde_json::from_slice(&fail_out.stdout)
        .map_err(|err| format!("parse fail JSON failed: {err}"))?;
    assert!(!fail_parsed.passed);
    let ids: Vec<&str> = fail_parsed
        .mneme_guard_violations
        .iter()
        .map(|v| v.rule_id.as_str())
        .collect();
    assert_eq!(ids, vec!["ncl-blake3-tight", "rs-hex-guard"]);

    // Tighten both files -> Gate #5 passes.
    write_text(
        &ncl_file,
        "let Blake3Hex = std.contract.from_predicate (fun s => std.string.length s == 64 && std.string.is_match \"^[0-9a-f]{64}$\" s) in { Blake3Hex }\n",
    )?;
    write_text(
        &rs_file,
        "pub fn is_hex64(s: &str) -> bool { s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b.is_ascii_hexdigit() && b.is_ascii_lowercase())) }\n",
    )?;
    let pass_out = Command::new(bin_path())
        .args([
            "pre-commit-vein-gate",
            "--repo",
            &repo_dir.display().to_string(),
            "--changed-files",
            "config/contracts.ncl",
            "crates/types/src/lib.rs",
            "--vein-report",
            &drift_report_path.display().to_string(),
            "--mneme-guards",
            &compiled_path.display().to_string(),
            "--json",
        ])
        .output()
        .map_err(|err| format!("gate pass run failed: {err}"))?;
    assert!(
        pass_out.status.success(),
        "expected Gate #5 pass after tightening; stderr={}",
        String::from_utf8_lossy(&pass_out.stderr)
    );
    let pass_parsed: PreCommitVeinGateOutput = serde_json::from_slice(&pass_out.stdout)
        .map_err(|err| format!("parse pass JSON failed: {err}"))?;
    assert!(pass_parsed.passed);
    assert!(pass_parsed.mneme_guard_violations.is_empty());
    Ok(())
}

#[test]
fn legacy_structured_playbook_entries_auto_promote_skip_noise_and_respect_no_promote_flag()
-> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|err| format!("tempdir failed: {err}"))?;
    let repo_dir = dir.path().join("repo");
    std::fs::create_dir_all(&repo_dir).map_err(|err| format!("mkdir failed: {err}"))?;
    let store_path = dir.path().join("legacy-store.json");
    let compiled_default = dir.path().join("compiled-default.json");
    let compiled_no_promote = dir.path().join("compiled-no-promote.json");
    let drift_report_path = dir.path().join("clean-drift.json");
    write_text(&drift_report_path, clean_drift_json())?;

    // Seed a realistic mixed legacy store mirroring live fleet entries:
    // - 2 noisy `<anonymous>` entries with 1-char witnesses (`_`, `E`) -> must be skipped
    // - 1 `vein.drift_scan_command_failed` entry against `'HEAD'` -> must be skipped
    // - 2 duplicate `SpeculativeWorkTicket::commit_sha` entries (different receipt_digest) -> deduplicate to 1 warning rule
    // - 1 `SpeculativeWorkAdmissionBridge::ticket_key::commit_sha` entry -> 1 warning rule
    // - 1 `Aarch64CompileReport::blake3_hex` entry -> 1 warning rule
    let legacy_store = format!(
        r#"{{
            "schema": "{MNEME_PLAYBOOK_ENTRY_SCHEMA_V1}",
            "gate_digest": "d26a0522d9f7dd00fb51e25922d1ed5757950e107d97449eddbce18a0c8aeaed",
            "diff_base": "HEAD",
            "entry_count": 7,
            "entries": [
                {{
                    "schema": "{MNEME_PLAYBOOK_ENTRY_SCHEMA_V1}",
                    "entry_digest": "fdce1fff0742a19b72e1517ca05fd95cff2695c4851622b4bae9b42d3f15fce9",
                    "rule": "vein.concrete_witness_divergence",
                    "category": "semantic_drift",
                    "severity": "critical",
                    "title": "Concrete semantic divergence (incomparable) in '<anonymous>'",
                    "summary": "Function '<anonymous>' in 'crates/kiln-review-core/src/merge_train/mneme_guards.rs' has incomparable semantic drift backed by a concrete failing input witness.",
                    "remediation": "Inspect '<anonymous>' before committing.",
                    "affected_files": ["crates/kiln-review-core/src/merge_train/mneme_guards.rs"],
                    "failing_input_witness": "_",
                    "tags": ["semantic_drift"]
                }},
                {{
                    "schema": "{MNEME_PLAYBOOK_ENTRY_SCHEMA_V1}",
                    "entry_digest": "44d9c1fdf8567095cb97ce81d2d859816432c91dcd688e7521b83d0e7433c381",
                    "rule": "vein.concrete_witness_divergence",
                    "category": "semantic_drift",
                    "severity": "critical",
                    "title": "Concrete semantic divergence (incomparable) in '<anonymous>'",
                    "summary": "Function '<anonymous>' in 'tools/noble-pcc-self/src/nld1_cic.rs' has incomparable semantic drift backed by a concrete failing input witness.",
                    "remediation": "Inspect '<anonymous>' before committing.",
                    "affected_files": ["tools/noble-pcc-self/src/nld1_cic.rs"],
                    "failing_input_witness": "E",
                    "tags": ["semantic_drift"]
                }},
                {{
                    "schema": "{MNEME_PLAYBOOK_ENTRY_SCHEMA_V1}",
                    "entry_digest": "36517f2554317e2bc92664fad18290b7ba8783e5da115a547d9e470889f4556a",
                    "rule": "vein.drift_scan_command_failed",
                    "category": "semantic_drift",
                    "severity": "high",
                    "title": "Semantic drift scan command failed against 'HEAD'",
                    "summary": "The Vein/Octet semantic drift scan failed against diff base 'HEAD'.",
                    "remediation": "Re-run cargo-octet seams locally.",
                    "affected_files": [],
                    "tags": ["semantic_drift"]
                }},
                {{
                    "schema": "{MNEME_PLAYBOOK_ENTRY_SCHEMA_V1}",
                    "entry_digest": "dfd9ca06e62633d92690029d7374d62d23edad276128132423cd1937a98a0de5",
                    "rule": "vein.weaker_semantic_drift",
                    "category": "semantic_drift",
                    "severity": "critical",
                    "title": "Strictly-weaker semantic drift in 'SpeculativeWorkAdmissionBridge::ticket_key::commit_sha'",
                    "summary": "Function 'SpeculativeWorkAdmissionBridge::ticket_key::commit_sha' in 'crates/kiln-fleet/src/orchestrate/runner/cycle/rollout_loop.rs' introduced strictly-weaker semantic drift.",
                    "remediation": "Tighten 'SpeculativeWorkAdmissionBridge::ticket_key::commit_sha'.",
                    "affected_files": ["crates/kiln-fleet/src/orchestrate/runner/cycle/rollout_loop.rs"],
                    "failing_input_witness": "public function parameter `SpeculativeWorkAdmissionBridge::ticket_key::commit_sha` uses raw string type `&str` for registered domain boundary `GitRevision`; parse at the boundary using `&GitRevision` (`use content_identity_core::GitRevision;`)",
                    "receipt_digest": "ce38cc5d570ca97973534e50c865ecd29e303d2c8c699bf62244119938ed8828",
                    "tags": ["semantic_drift"]
                }},
                {{
                    "schema": "{MNEME_PLAYBOOK_ENTRY_SCHEMA_V1}",
                    "entry_digest": "0e61045c3b3c2511cfdba55a3d41800e19277dee3b3e310505a9096a63265293",
                    "rule": "vein.weaker_semantic_drift",
                    "category": "semantic_drift",
                    "severity": "critical",
                    "title": "Strictly-weaker semantic drift in 'SpeculativeWorkTicket::commit_sha'",
                    "summary": "Function 'SpeculativeWorkTicket::commit_sha' in 'crates/kiln-fleet/src/orchestrate/runner/cycle/rollout_loop.rs' introduced strictly-weaker semantic drift.",
                    "remediation": "Tighten 'SpeculativeWorkTicket::commit_sha'.",
                    "affected_files": ["crates/kiln-fleet/src/orchestrate/runner/cycle/rollout_loop.rs"],
                    "failing_input_witness": "public struct field `SpeculativeWorkTicket::commit_sha` uses raw string type `String` for registered domain boundary `GitRevision`; parse at the boundary using `GitRevision` (`use content_identity_core::GitRevision;`)",
                    "receipt_digest": "ce38cc5d570ca97973534e50c865ecd29e303d2c8c699bf62244119938ed8828",
                    "tags": ["semantic_drift"]
                }},
                {{
                    "schema": "{MNEME_PLAYBOOK_ENTRY_SCHEMA_V1}",
                    "entry_digest": "4eaa80462ca1ead1067f1a94d7899a19d2b4e14ae6fd86fbc276f1ba60f6fe19",
                    "rule": "vein.weaker_semantic_drift",
                    "category": "semantic_drift",
                    "severity": "critical",
                    "title": "Strictly-weaker semantic drift in 'SpeculativeWorkTicket::commit_sha'",
                    "summary": "Function 'SpeculativeWorkTicket::commit_sha' in 'crates/kiln-fleet/src/orchestrate/runner/cycle/rollout_loop.rs' introduced strictly-weaker semantic drift.",
                    "remediation": "Tighten 'SpeculativeWorkTicket::commit_sha'.",
                    "affected_files": ["crates/kiln-fleet/src/orchestrate/runner/cycle/rollout_loop.rs"],
                    "failing_input_witness": "public struct field `SpeculativeWorkTicket::commit_sha` uses raw string type `String` for registered domain boundary `GitRevision`; parse at the boundary using `GitRevision` (`use content_identity_core::GitRevision;`)",
                    "receipt_digest": "d26a0522d9f7dd00fb51e25922d1ed5757950e107d97449eddbce18a0c8aeaed",
                    "tags": ["semantic_drift"]
                }},
                {{
                    "schema": "{MNEME_PLAYBOOK_ENTRY_SCHEMA_V1}",
                    "entry_digest": "bf9f88f040263176e3e15f5c58b33e6a06c585cc8b516288ddd0d3c425c60038",
                    "rule": "vein.weaker_semantic_drift",
                    "category": "semantic_drift",
                    "severity": "critical",
                    "title": "Strictly-weaker semantic drift in 'Aarch64CompileReport::blake3_hex'",
                    "summary": "Function 'Aarch64CompileReport::blake3_hex' in 'crates/noble-lower/src/aarch64_lower.rs' introduced strictly-weaker semantic drift.",
                    "remediation": "Tighten 'Aarch64CompileReport::blake3_hex'.",
                    "affected_files": ["crates/noble-lower/src/aarch64_lower.rs"],
                    "failing_input_witness": "public struct field `Aarch64CompileReport::blake3_hex` uses raw string type `String` for registered domain boundary `Blake3Hex`; parse at the boundary using `Blake3Hex` (`use content_identity_core::Blake3Hex;`)",
                    "receipt_digest": "d7deae275eaa3c33b55e0b937b5f1c59e1b4768c2ea31ea0b1db63dc22d168d9",
                    "tags": ["semantic_drift"]
                }}
            ]
        }}"#
    );
    write_text(&store_path, &legacy_store)?;

    // Also record one explicit `error`-severity incident alongside the legacy entries.
    let rec_explicit = Command::new(bin_path())
        .args([
            "mneme-record-incident",
            "--store",
            &store_path.display().to_string(),
            "--rule-id",
            "explicit-no-panic",
            "--pattern",
            "panic!(",
            "--rationale",
            "Do not panic in production fleet code",
            "--scope",
            "crates/**/src/**/*.rs",
            "--severity",
            "error",
            "--json",
        ])
        .output()
        .map_err(|err| format!("mneme-record-incident failed: {err}"))?;
    assert!(rec_explicit.status.success());

    // 1. Default compile auto-promotes concrete legacy entries as `warning` while
    //    keeping explicit rules as `error` and skipping noisy `<anonymous>`/`_`/`E`/`HEAD`.
    let compile_default_out = Command::new(bin_path())
        .args([
            "mneme-compile-guards",
            "--store",
            &store_path.display().to_string(),
            "--out",
            &compiled_default.display().to_string(),
            "--json",
        ])
        .output()
        .map_err(|err| format!("mneme-compile-guards default failed: {err}"))?;
    assert!(
        compile_default_out.status.success(),
        "compile failed: {}",
        String::from_utf8_lossy(&compile_default_out.stderr)
    );
    let default_parsed: MnemeCompileGuardsOutput =
        serde_json::from_slice(&compile_default_out.stdout)
            .map_err(|err| format!("parse default compile JSON failed: {err}"))?;
    assert_eq!(default_parsed.source_playbook_entries, 8);
    assert_eq!(default_parsed.rule_count, 4);

    let rule_ids: Vec<&str> = default_parsed
        .rules
        .iter()
        .map(|r| r.rule_id.as_str())
        .collect();
    assert_eq!(
        rule_ids,
        vec![
            "explicit-no-panic",
            "legacy.semantic_drift.aarch64compilereport_blake3_hex",
            "legacy.semantic_drift.speculativeworkadmissionbridge_ticket_key_commit_sha",
            "legacy.semantic_drift.speculativeworkticket_commit_sha",
        ]
    );
    assert_eq!(
        default_parsed
            .rules
            .iter()
            .find(|r| r.rule_id == "explicit-no-panic")
            .map(|r| r.severity.as_str()),
        Some("error")
    );
    assert!(
        default_parsed
            .rules
            .iter()
            .filter(|r| r.rule_id.starts_with("legacy."))
            .all(|r| r.severity == "warning")
    );
    assert!(
        default_parsed
            .rules
            .iter()
            .all(|r| !r.match_pattern.contains("anonymous")
                && r.match_pattern != "_"
                && r.match_pattern != "E"
                && r.match_pattern != "HEAD")
    );

    // 2. `--no-promote-legacy` compiles ONLY explicit `executable_guard` rules.
    let compile_no_promote_out = Command::new(bin_path())
        .args([
            "mneme-compile-guards",
            "--store",
            &store_path.display().to_string(),
            "--out",
            &compiled_no_promote.display().to_string(),
            "--no-promote-legacy",
            "--json",
        ])
        .output()
        .map_err(|err| format!("mneme-compile-guards --no-promote-legacy failed: {err}"))?;
    assert!(compile_no_promote_out.status.success());
    let no_promote_parsed: MnemeCompileGuardsOutput =
        serde_json::from_slice(&compile_no_promote_out.stdout)
            .map_err(|err| format!("parse no-promote compile JSON failed: {err}"))?;
    assert_eq!(no_promote_parsed.rule_count, 1);
    assert_eq!(
        no_promote_parsed.rules.first().map(|r| r.rule_id.as_str()),
        Some("explicit-no-panic")
    );

    // 3. Gate #5 surfaces the promoted legacy warning without blocking commits.
    let rollout_file =
        repo_dir.join("crates/kiln-fleet/src/orchestrate/runner/cycle/rollout_loop.rs");
    write_text(
        &rollout_file,
        "pub struct SpeculativeWorkTicket {\n    pub commit_sha: String,\n}\n",
    )?;
    let gate_out = Command::new(bin_path())
        .args([
            "pre-commit-vein-gate",
            "--repo",
            &repo_dir.display().to_string(),
            "--changed-files",
            "crates/kiln-fleet/src/orchestrate/runner/cycle/rollout_loop.rs",
            "--vein-report",
            &drift_report_path.display().to_string(),
            "--mneme-guards",
            &compiled_default.display().to_string(),
            "--json",
        ])
        .output()
        .map_err(|err| format!("pre-commit-vein-gate failed: {err}"))?;
    assert!(
        gate_out.status.success(),
        "promoted legacy warning should not block commit; stderr={}",
        String::from_utf8_lossy(&gate_out.stderr)
    );
    let gate_parsed: PreCommitVeinGateOutput = serde_json::from_slice(&gate_out.stdout)
        .map_err(|err| format!("parse gate JSON failed: {err}"))?;
    assert!(gate_parsed.passed);
    assert_eq!(gate_parsed.mneme_guard_violations.len(), 1);
    let warn = gate_parsed
        .mneme_guard_violations
        .first()
        .ok_or_else(|| "expected legacy warning violation".to_owned())?;
    assert_eq!(
        warn.rule_id,
        "legacy.semantic_drift.speculativeworkticket_commit_sha"
    );
    assert_eq!(warn.severity, "warning");
    assert_eq!(warn.matched_pattern, "commit_sha: String");
    assert!(
        warn.replacement_hint
            .as_deref()
            .is_some_and(|hint| hint.contains("GitRevision"))
    );
    Ok(())
}
