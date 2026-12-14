//! Pure-Rust helpers for `kiln-hillclimb` workflow.

use crate::gc_tools::util::{
    configure_cargo_cmd, copy_with_mode, create_private_temp_dir,
    derive_affected_crates_from_paths, find_kv_in_text, is_forbidden_agent_path,
    is_non_symlink_file, parse_cargo_test_summary, parse_merge_arms, parse_name_status_z,
    parse_untracked_porcelain_z, remove_allocated_worktree, resolve_or_build_vein,
    resolve_worktree_gc_bin, run_cargo_capture, run_cmd_capture, run_cmd_raw, sha256_file_hex,
    sha256_hex, tool_command, utc_now_compact, validate_owner_private_dir, validate_worktree_child,
    verify_sha256_manifest, write_canonical_json_file, write_file_plain, write_file_with_mode,
    write_sha256_manifest,
};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn hillclimb_init(
    repo_arg: &str,
    vein_bin_opt: Option<&str>,
    vein_dir_opt: Option<&str>,
) -> i32 {
    let kiln_dir = match fs::canonicalize(repo_arg) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("ERROR: invalid --repo {repo_arg}: {err}");
            return 1;
        }
    };

    let state_base = std::env::var_os("XDG_STATE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(std::env::temp_dir)
                .join(".local/state")
        });
    let state_dir = state_base.join("kiln-workflows/kiln-hillclimb");
    if let Err(err) = fs::create_dir_all(&state_dir) {
        eprintln!("ERROR: failed to create state dir: {err}");
        return 1;
    }

    let run_dir = match create_private_temp_dir("kiln-hillclimb.") {
        Ok(d) => d,
        Err(err) => {
            eprintln!("ERROR: {err}");
            return 1;
        }
    };

    let trusted_dir = run_dir.join("trusted-tools");
    if let Err(err) = fs::create_dir_all(&trusted_dir) {
        eprintln!("ERROR: failed to create trusted-tools: {err}");
        return 1;
    }

    let trusted_score = trusted_dir.join("kiln-gc-score");
    let trusted_log = trusted_dir.join("kiln-decision-log");
    if let Err(err) = copy_with_mode(&kiln_dir.join("tools/kiln-gc-score"), &trusted_score, 0o555)
        .and_then(|()| {
            copy_with_mode(
                &kiln_dir.join("tools/kiln-decision-log"),
                &trusted_log,
                0o555,
            )
        })
    {
        eprintln!("ERROR: {err}");
        return 1;
    }

    let base_commit = match run_cmd_capture("git", &["rev-parse", "HEAD"], Some(&kiln_dir)) {
        Ok((0, out, _)) if !out.trim().is_empty() => out.trim().to_owned(),
        Ok((_, _, err)) => {
            eprintln!("ERROR: git rev-parse HEAD failed: {}", err.trim());
            return 1;
        }
        Err(err) => {
            eprintln!("ERROR: {err}");
            return 1;
        }
    };

    let run_id = format!("hillclimb-{}-{}", utc_now_compact(), std::process::id());
    let gc_bin = match resolve_worktree_gc_bin(&kiln_dir) {
        Ok(b) => b,
        Err(err) => {
            eprintln!("ERROR: {err}");
            return 1;
        }
    };

    let wt_out = match tool_command(&gc_bin)
        .args(["new", "--json", "OnixResearch/kiln", &run_id, &base_commit])
        .output()
    {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout).into_owned(),
        Ok(out) => {
            eprintln!(
                "ERROR: onix-worktree-gc new failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
            return 1;
        }
        Err(err) => {
            eprintln!("ERROR: failed to run onix-worktree-gc: {err}");
            return 1;
        }
    };

    let wt_raw = match serde_json::from_str::<Value>(&wt_out).ok().and_then(|v| {
        v.get("worktree_path")
            .and_then(Value::as_str)
            .map(str::to_owned)
    }) {
        Some(p) => p,
        None => {
            eprintln!("ERROR: missing worktree_path in onix-worktree-gc output");
            return 1;
        }
    };
    let worktree_path = match validate_worktree_child(Path::new(&wt_raw)) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("ERROR: {err}");
            return 1;
        }
    };

    let cleanup_wt = |wt: &Path| {
        let _ = Command::new("git")
            .arg("-C")
            .arg(&kiln_dir)
            .args(["worktree", "remove", "--force"])
            .arg(wt)
            .output();
    };

    let setup_res = (|| -> Result<PathBuf, String> {
        let (hrc, hout, _) = run_cmd_capture("git", &["rev-parse", "HEAD"], Some(&worktree_path))?;
        if hrc != 0 || hout.trim() != base_commit {
            return Err(String::from("disposable worktree HEAD mismatch"));
        }
        let inv_file = worktree_path.join("crates/kiln-conformance/tests/repo_invariants.rs");
        if !inv_file.is_file() {
            return Err(format!("missing {}", inv_file.display()));
        }
        write_sha256_manifest(
            &run_dir.join("verifier-hashes.sha256"),
            &[trusted_score.clone(), trusted_log.clone(), inv_file],
        )?;

        let vein_bin = resolve_or_build_vein(vein_bin_opt, vein_dir_opt)?;
        let decisions_tsv = state_dir.join("decisions.tsv");
        let run_decisions_tsv = run_dir.join("decisions.tsv");

        for tsv in [&run_decisions_tsv, &decisions_tsv] {
            let out = Command::new("nu")
                .arg(&trusted_log)
                .env("KILN_REPO_ROOT", &kiln_dir)
                .arg("start")
                .arg(tsv)
                .arg(&run_id)
                .output()
                .map_err(|e| format!("failed to run kiln-decision-log start: {e}"))?;
            if !out.status.success() {
                return Err(format!(
                    "kiln-decision-log start failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
            }
        }

        let payload = json!({
            "run_id": run_id,
            "run_dir": run_dir.to_string_lossy(),
            "base_commit": base_commit,
            "worktree_path": worktree_path.to_string_lossy(),
            "allocated_worktrees": [worktree_path.to_string_lossy()],
            "decisions_tsv": decisions_tsv.to_string_lossy(),
            "run_decisions_tsv": run_decisions_tsv.to_string_lossy(),
            "kiln_dir": kiln_dir.to_string_lossy(),
            "vein_bin": vein_bin.to_string_lossy(),
            "verifier_hashes": run_dir.join("verifier-hashes.sha256").to_string_lossy(),
        });
        write_canonical_json_file(&run_dir.join("run.json"), &payload, Some(0o600))?;

        let (crc, cout, cerr) = run_cargo_capture(
            &["check", "--locked", "--workspace", "--all-targets"],
            &kiln_dir,
            &worktree_path,
        )?;
        write_file_plain(
            &run_dir.join("cargo-before.log"),
            format!("{cout}{cerr}").as_bytes(),
        )?;
        if crc != 0 {
            return Err(String::from("baseline cargo check failed"));
        }

        let mout = Command::new("nu")
            .arg(&trusted_score)
            .env("KILN_REPO_ROOT", &kiln_dir)
            .args(["measure", "--repo"])
            .arg(&worktree_path)
            .arg("--vein-bin")
            .arg(&vein_bin)
            .arg("--cargo-log")
            .arg(run_dir.join("cargo-before.log"))
            .arg("--out")
            .arg(run_dir.join("before.json"))
            .output()
            .map_err(|e| format!("failed to run kiln-gc-score measure: {e}"))?;
        if !mout.status.success() {
            return Err(format!(
                "baseline kiln-gc-score measure failed: {}",
                String::from_utf8_lossy(&mout.stderr).trim()
            ));
        }

        let (trc, tout, terr) = run_cargo_capture(
            &["test", "--locked", "-p", "kiln-conformance"],
            &kiln_dir,
            &worktree_path,
        )?;
        write_file_plain(
            &run_dir.join("conformance-before.log"),
            format!("{tout}{terr}").as_bytes(),
        )?;
        if trc != 0 {
            return Err(String::from("baseline kiln-conformance tests failed"));
        }

        Ok(decisions_tsv)
    })();

    let decisions_tsv = match setup_res {
        Ok(p) => p,
        Err(err) => {
            cleanup_wt(&worktree_path);
            eprintln!("ERROR: {err}");
            return 1;
        }
    };

    println!("RUN_DIR={}", run_dir.display());
    println!("WORKTREE_PATH={}", worktree_path.display());
    println!("BASE_COMMIT={base_commit}");
    println!("DECISIONS_TSV={}", decisions_tsv.display());
    println!("HILLCLIMB_BASELINE=PASS");
    0
}

pub fn hillclimb_post(raw_stdin: &str) -> i32 {
    let arms = match parse_merge_arms(raw_stdin) {
        Ok(a) => a,
        Err(err) => {
            eprintln!("missing trusted_context RUN_DIR on stdin: {err}");
            return 1;
        }
    };
    let Some(run_dir_str) = arms
        .get("trusted_context")
        .and_then(|v| find_kv_in_text(v, "RUN_DIR"))
    else {
        eprintln!("missing trusted_context RUN_DIR on stdin");
        return 1;
    };
    let run_dir = match validate_owner_private_dir(Path::new(&run_dir_str), false) {
        Ok(d) => d,
        Err(err) => {
            eprintln!("{err}");
            return 1;
        }
    };

    let run: Value = match fs::read_to_string(run_dir.join("run.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
    {
        Some(v) => v,
        None => {
            eprintln!("failed to read run.json");
            return 1;
        }
    };

    let wt = PathBuf::from(
        run.get("worktree_path")
            .and_then(Value::as_str)
            .unwrap_or(""),
    );
    let kiln_dir = PathBuf::from(run.get("kiln_dir").and_then(Value::as_str).unwrap_or(""));
    let base_commit = run.get("base_commit").and_then(Value::as_str).unwrap_or("");
    let vein_bin = run.get("vein_bin").and_then(Value::as_str).unwrap_or("");
    let trusted_score = run_dir.join("trusted-tools/kiln-gc-score");
    let verifier_hashes = PathBuf::from(
        run.get("verifier_hashes")
            .and_then(Value::as_str)
            .unwrap_or(""),
    );

    let mut gate_pass = false;
    let mut fail_trigger = String::new();
    let mut verifier_ok = false;
    let mut hypothesis = String::new();
    let patch_path = run_dir.join("candidate.patch");
    let mut patch_sha256 = String::new();
    let mut affected_crates: Vec<String> = Vec::new();
    let mut run_workspace_tests = false;
    let mut check_rc: i32 = 1;
    let mut affected_test_rc: i32 = 1;
    let mut repo_invariants_rc: i32 = 1;
    let mut repo_invariants_passed: u64 = 0;
    let mut conformance_rc: i32 = 1;
    let mut measure_rc: i32 = 1;
    let mut compare_rc: i32 = 1;

    let set_fail = |trigger: &mut String, reason: &str| {
        if trigger.is_empty() {
            *trigger = reason.to_owned();
        }
    };

    // 1. Verify SHA-256 hashes of trusted verifiers and repo_invariants.rs
    if verify_sha256_manifest(&verifier_hashes, None).is_err() {
        set_fail(&mut fail_trigger, "verifier_hash_mismatch");
    } else {
        verifier_ok = true;
    }

    // 2. Validate raw hypothesis.txt
    if verifier_ok {
        let hyp_path = run_dir.join("hypothesis.txt");
        if !is_non_symlink_file(&hyp_path) {
            set_fail(&mut fail_trigger, "hypothesis_missing");
        } else {
            match fs::read(&hyp_path)
                .ok()
                .and_then(|b| String::from_utf8(b).ok())
            {
                None => set_fail(&mut fail_trigger, "hypothesis_invalid_utf8"),
                Some(raw_h) => {
                    let h = raw_h.strip_suffix('\n').unwrap_or(&raw_h);
                    if h.is_empty() || h.trim().is_empty() {
                        set_fail(&mut fail_trigger, "hypothesis_empty");
                    } else if h.starts_with([' ', '\t']) || h.ends_with([' ', '\t']) {
                        set_fail(
                            &mut fail_trigger,
                            "hypothesis_leading_or_trailing_whitespace",
                        );
                    } else if h.chars().any(|ch| {
                        matches!(
                            ch,
                            '\n' | '\r'
                                | '\t'
                                | '\0'
                                | '\x0b'
                                | '\x0c'
                                | '\u{0085}'
                                | '\u{2028}'
                                | '\u{2029}'
                        )
                    }) {
                        set_fail(&mut fail_trigger, "hypothesis_multiline_or_control_chars");
                    } else if h.chars().count() > 240 {
                        set_fail(&mut fail_trigger, "hypothesis_too_long");
                    } else {
                        hypothesis = h.to_owned();
                    }
                }
            }
        }
    }

    // 3. Validate disposable worktree HEAD, untracked add -N, NUL name-status against BASE_COMMIT
    if fail_trigger.is_empty() {
        match run_cmd_capture("git", &["rev-parse", "HEAD"], Some(&wt)) {
            Ok((0, out, _)) if out.trim() == base_commit => {}
            _ => set_fail(&mut fail_trigger, "worktree_head_moved"),
        }
    }

    let mut changed_files: Vec<String> = Vec::new();
    if fail_trigger.is_empty() {
        match run_cmd_raw(
            "git",
            &["status", "--porcelain=v1", "-z", "-uall"],
            Some(&wt),
        ) {
            Ok((0, raw_out, _)) => match parse_untracked_porcelain_z(&raw_out) {
                Ok(untracked) => {
                    if !untracked.is_empty() {
                        let add_res = Command::new("git")
                            .current_dir(&wt)
                            .args(["add", "-N", "--"])
                            .args(&untracked)
                            .output();
                        if !add_res.is_ok_and(|o| o.status.success()) {
                            set_fail(&mut fail_trigger, "git_add_intent_failed");
                        }
                    }
                }
                Err(_) => set_fail(&mut fail_trigger, "worktree_status_failed"),
            },
            _ => set_fail(&mut fail_trigger, "worktree_status_failed"),
        }
    }

    if fail_trigger.is_empty() {
        match run_cmd_raw(
            "git",
            &["diff", "--name-status", "-z", base_commit, "--"],
            Some(&wt),
        ) {
            Ok((0, raw_out, _)) => match parse_name_status_z(&raw_out) {
                Ok(paths) => {
                    changed_files = paths
                        .into_iter()
                        .filter(|p| !p.starts_with("target/"))
                        .collect();
                    let forbidden: BTreeSet<String> = changed_files
                        .iter()
                        .filter(|p| is_forbidden_agent_path(p))
                        .cloned()
                        .collect();
                    if !forbidden.is_empty() {
                        let list: Vec<&str> = forbidden.iter().map(String::as_str).collect();
                        set_fail(
                            &mut fail_trigger,
                            &format!("forbidden_files_modified:{}", list.join(",")),
                        );
                    } else if changed_files.is_empty() {
                        set_fail(&mut fail_trigger, "empty_diff");
                    }
                }
                Err(_) => set_fail(&mut fail_trigger, "git_diff_name_status_failed"),
            },
            _ => set_fail(&mut fail_trigger, "git_diff_name_status_failed"),
        }
    }

    if fail_trigger.is_empty() {
        match run_cmd_raw(
            "git",
            &["diff", "--binary", "--no-ext-diff", base_commit, "--"],
            Some(&wt),
        ) {
            Ok((0, diff_bytes, _)) if !diff_bytes.is_empty() => {
                if write_file_with_mode(&patch_path, &diff_bytes, 0o600).is_err() {
                    set_fail(&mut fail_trigger, "empty_or_failed_diff");
                } else {
                    patch_sha256 = sha256_hex(&diff_bytes);
                    let (crates, ws_level) = derive_affected_crates_from_paths(&wt, &changed_files);
                    affected_crates = crates;
                    run_workspace_tests = ws_level;
                }
            }
            _ => set_fail(&mut fail_trigger, "empty_or_failed_diff"),
        }
    }

    // 4. cargo check, affected/workspace tests, repo_invariants (>=1 passed), conformance, strict score
    if fail_trigger.is_empty() {
        if let Ok((rc, out, err)) = run_cargo_capture(
            &["check", "--locked", "--workspace", "--all-targets"],
            &kiln_dir,
            &wt,
        ) {
            check_rc = rc;
            let _ = write_file_plain(
                &run_dir.join("cargo-after.log"),
                format!("{out}{err}").as_bytes(),
            );
        }
        if check_rc != 0 {
            set_fail(&mut fail_trigger, "cargo_check_failed");
        }
    }

    if fail_trigger.is_empty() {
        let mut cmd = Command::new("cargo");
        cmd.current_dir(&wt);
        configure_cargo_cmd(&mut cmd, &kiln_dir);
        cmd.args(["test", "--locked"]);
        if run_workspace_tests || affected_crates.is_empty() {
            cmd.arg("--workspace");
        } else {
            for cr in &affected_crates {
                cmd.args(["-p", cr]);
            }
        }
        if let Ok(out) = cmd.output() {
            affected_test_rc = out.status.code().unwrap_or(1);
            let combined = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            let _ = write_file_plain(&run_dir.join("affected-tests.log"), combined.as_bytes());
        }
        if affected_test_rc != 0 {
            set_fail(&mut fail_trigger, "affected_or_workspace_tests_failed");
        }
    }

    if fail_trigger.is_empty() {
        if let Ok((rc, out, err)) = run_cargo_capture(
            &[
                "test",
                "--locked",
                "-p",
                "kiln-conformance",
                "--test",
                "repo_invariants",
            ],
            &kiln_dir,
            &wt,
        ) {
            repo_invariants_rc = rc;
            let _ = write_file_plain(
                &run_dir.join("repo-invariants-after.log"),
                format!("{out}\n{err}").as_bytes(),
            );
            let summary = parse_cargo_test_summary(&out);
            repo_invariants_passed = summary.total_passed;
            if rc != 0 || summary.total_passed < 1 || summary.any_failed_status {
                set_fail(&mut fail_trigger, "repo_invariants_failed_or_zero_passed");
            }
        } else {
            set_fail(&mut fail_trigger, "repo_invariants_failed_or_zero_passed");
        }
    }

    if fail_trigger.is_empty() {
        if let Ok((rc, out, err)) = run_cargo_capture(
            &["test", "--locked", "-p", "kiln-conformance"],
            &kiln_dir,
            &wt,
        ) {
            conformance_rc = rc;
            let _ = write_file_plain(
                &run_dir.join("conformance-after.log"),
                format!("{out}{err}").as_bytes(),
            );
        }
        if conformance_rc != 0 {
            set_fail(&mut fail_trigger, "kiln_conformance_failed");
        }
    }

    if fail_trigger.is_empty() {
        if let Ok(out) = Command::new("nu")
            .arg(&trusted_score)
            .env("KILN_REPO_ROOT", &kiln_dir)
            .args(["measure", "--repo"])
            .arg(&wt)
            .args(["--vein-bin", vein_bin, "--cargo-log"])
            .arg(run_dir.join("cargo-after.log"))
            .arg("--out")
            .arg(run_dir.join("after.json"))
            .output()
        {
            measure_rc = out.status.code().unwrap_or(1);
        }
        if measure_rc != 0 {
            set_fail(&mut fail_trigger, "score_measure_failed");
        }
    }

    if fail_trigger.is_empty() {
        if let Ok(out) = Command::new("nu")
            .arg(&trusted_score)
            .env("KILN_REPO_ROOT", &kiln_dir)
            .arg("compare")
            .arg(run_dir.join("before.json"))
            .arg(run_dir.join("after.json"))
            .arg("--strict")
            .output()
        {
            compare_rc = out.status.code().unwrap_or(1);
            let combined = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            let _ = write_file_plain(&run_dir.join("compare.json"), combined.as_bytes());
        }
        if compare_rc != 0 {
            set_fail(&mut fail_trigger, "score_compare_strict_failed");
        }
    }

    if fail_trigger.is_empty() {
        match run_cmd_raw(
            "git",
            &["status", "--porcelain=v1", "-z", "-uall"],
            Some(&wt),
        ) {
            Ok((0, raw_out, _)) => match parse_untracked_porcelain_z(&raw_out) {
                Ok(untracked_post) if !untracked_post.is_empty() => {
                    set_fail(&mut fail_trigger, "post_test_untracked_files_created");
                }
                Ok(_) => {
                    match run_cmd_raw(
                        "git",
                        &["diff", "--binary", "--no-ext-diff", base_commit, "--"],
                        Some(&wt),
                    ) {
                        Ok((0, diff_post, _)) if sha256_hex(&diff_post) == patch_sha256 => {}
                        _ => set_fail(&mut fail_trigger, "post_test_tree_drift"),
                    }
                }
                Err(_) => set_fail(&mut fail_trigger, "post_test_status_failed"),
            },
            _ => set_fail(&mut fail_trigger, "post_test_status_failed"),
        }
    }

    if fail_trigger.is_empty() && verify_sha256_manifest(&verifier_hashes, None).is_err() {
        verifier_ok = false;
        set_fail(&mut fail_trigger, "verifier_hash_mismatch_post");
    }

    if fail_trigger.is_empty() {
        gate_pass = true;
    }

    let gate = json!({
        "gate_pass": gate_pass,
        "fail_trigger": fail_trigger,
        "verifier_ok": verifier_ok,
        "hypothesis": hypothesis,
        "patch_path": patch_path.to_string_lossy(),
        "patch_sha256": patch_sha256,
        "affected_crates": affected_crates,
        "run_workspace_tests": run_workspace_tests,
        "check_rc": check_rc,
        "affected_test_rc": affected_test_rc,
        "repo_invariants_rc": repo_invariants_rc,
        "repo_invariants_passed": repo_invariants_passed,
        "conformance_rc": conformance_rc,
        "measure_rc": measure_rc,
        "compare_rc": compare_rc,
    });
    let _ = write_canonical_json_file(&run_dir.join("post-gate.json"), &gate, Some(0o600));
    println!("RUN_DIR={}", run_dir.display());
    0
}

pub fn hillclimb_enforce(raw_stdin: &str) -> i32 {
    let matches: Vec<&str> = raw_stdin
        .lines()
        .filter_map(|ln| ln.trim().strip_prefix("RUN_DIR="))
        .filter(|v| !v.is_empty())
        .collect();
    if matches.len() != 1 {
        eprintln!("missing exact RUN_DIR on stdin");
        return 1;
    }
    let run_dir = match validate_owner_private_dir(
        Path::new(matches.first().copied().unwrap_or("")),
        false,
    ) {
        Ok(d) => d,
        Err(err) => {
            eprintln!("{err}");
            return 1;
        }
    };

    let run: Value = match fs::read_to_string(run_dir.join("run.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
    {
        Some(v) => v,
        None => {
            eprintln!("failed to read run.json");
            return 1;
        }
    };

    let kiln_dir = PathBuf::from(run.get("kiln_dir").and_then(Value::as_str).unwrap_or(""));
    let wt_str = run
        .get("worktree_path")
        .and_then(Value::as_str)
        .unwrap_or("");
    let allocated_wts: BTreeSet<String> = run
        .get("allocated_worktrees")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let base_commit = run.get("base_commit").and_then(Value::as_str).unwrap_or("");
    let run_id = run.get("run_id").and_then(Value::as_str).unwrap_or("");
    let decisions_tsv = PathBuf::from(
        run.get("decisions_tsv")
            .and_then(Value::as_str)
            .unwrap_or(""),
    );
    let run_decisions_tsv = PathBuf::from(
        run.get("run_decisions_tsv")
            .and_then(Value::as_str)
            .unwrap_or(""),
    );
    let trusted_log = run_dir.join("trusted-tools/kiln-decision-log");
    let verifier_hashes = PathBuf::from(
        run.get("verifier_hashes")
            .and_then(Value::as_str)
            .unwrap_or(""),
    );

    let run_decision_cli = |args: &[&str]| -> bool {
        Command::new("nu")
            .arg(&trusted_log)
            .env("KILN_REPO_ROOT", &kiln_dir)
            .args(args)
            .output()
            .is_ok_and(|o| o.status.success())
    };

    let mut verdict = "HILLCLIMB_VERDICT=REVERTED";
    let mut summary_lines: Vec<String>;
    let mut cleanup_errors: Vec<String> = Vec::new();

    if let Some(mut gate) = fs::read_to_string(run_dir.join("post-gate.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
    {
        let hypothesis = gate
            .get("hypothesis")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("invalid-hypothesis")
            .to_owned();
        let mut fail_trigger = gate
            .get("fail_trigger")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();

        if verify_sha256_manifest(&verifier_hashes, None).is_err() {
            if let Some(obj) = gate.as_object_mut() {
                obj.insert(String::from("gate_pass"), json!(false));
            }
            if fail_trigger.is_empty() {
                fail_trigger = String::from("verifier_hash_mismatch_enforcer");
            }
        }

        let rdt_s = run_decisions_tsv.to_string_lossy().into_owned();
        let dt_s = decisions_tsv.to_string_lossy().into_owned();
        let pre_run_ok = run_decision_cli(&["validate", &rdt_s]);
        let pre_ok = run_decision_cli(&["validate", &dt_s]);
        if !pre_run_ok || !pre_ok {
            if let Some(obj) = gate.as_object_mut() {
                obj.insert(String::from("gate_pass"), json!(false));
            }
            if fail_trigger.is_empty() {
                fail_trigger = String::from("decisions_tsv_invalid_pre_promotion");
            }
        }

        let mut can_promote = false;
        let patch_p = PathBuf::from(gate.get("patch_path").and_then(Value::as_str).unwrap_or(""));
        let expected_patch_sha = gate
            .get("patch_sha256")
            .and_then(Value::as_str)
            .unwrap_or("");

        if gate.get("gate_pass").and_then(Value::as_bool) == Some(true) && fail_trigger.is_empty() {
            let op_head = run_cmd_capture("git", &["rev-parse", "HEAD"], Some(&kiln_dir));
            let op_dirty = run_cmd_capture("git", &["status", "--porcelain=v1"], Some(&kiln_dir));
            let actual_sha = sha256_file_hex(&patch_p).unwrap_or_default();
            if !matches!(op_head, Ok((0, ref out, _)) if out.trim() == base_commit) {
                fail_trigger = String::from("operator_head_drifted");
            } else if !matches!(op_dirty, Ok((0, ref out, _)) if out.trim().is_empty()) {
                fail_trigger = String::from("operator_checkout_dirty");
            } else if !patch_p.is_file() || actual_sha != expected_patch_sha {
                fail_trigger = String::from("patch_sha256_mismatch");
            } else {
                let p_str = patch_p.to_string_lossy().into_owned();
                let chk = run_cmd_capture("git", &["apply", "--check", &p_str], Some(&kiln_dir));
                if !matches!(chk, Ok((0, _, _))) {
                    fail_trigger = String::from("operator_apply_conflict");
                } else {
                    can_promote = true;
                }
            }
        }

        let cmp_str = run_dir.join("compare.json").to_string_lossy().into_owned();
        let pg_str = run_dir
            .join("post-gate.json")
            .to_string_lossy()
            .into_owned();

        if can_promote {
            let a1 = run_decision_cli(&[
                "append",
                &rdt_s,
                "hillclimb",
                "kept",
                &hypothesis,
                &cmp_str,
                "kept",
            ]);
            let v1 = run_decision_cli(&[
                "validate",
                &rdt_s,
                "--require-decisions",
                "--run-id",
                run_id,
            ]);
            let a2 = run_decision_cli(&[
                "append",
                &dt_s,
                "hillclimb",
                "kept",
                &hypothesis,
                &cmp_str,
                "kept",
            ]);
            let v2 = run_decision_cli(&["validate", &dt_s, "--require-decisions"]);
            if !(a1 && v1 && a2 && v2) {
                fail_trigger = String::from("decision_log_record_failed");
                can_promote = false;
            }
        }

        if can_promote {
            let p_str = patch_p.to_string_lossy().into_owned();
            let app = run_cmd_capture("git", &["apply", &p_str], Some(&kiln_dir));
            if !matches!(app, Ok((0, _, _))) {
                fail_trigger = String::from("operator_apply_failed");
                let why = format!("{hypothesis} (trigger: {fail_trigger})");
                let res_tag = format!("reverted:{fail_trigger}");
                let _ = run_decision_cli(&[
                    "append",
                    &rdt_s,
                    "hillclimb",
                    "reverted",
                    &why,
                    &pg_str,
                    &res_tag,
                ]);
                let _ = run_decision_cli(&[
                    "append",
                    &dt_s,
                    "hillclimb",
                    "reverted",
                    &why,
                    &pg_str,
                    &res_tag,
                ]);
                can_promote = false;
            }
        }

        if can_promote {
            verdict = "HILLCLIMB_VERDICT=KEPT";
            summary_lines = vec![
                String::from("verdict=KEPT"),
                format!("run_id={run_id}"),
                format!("hypothesis={hypothesis}"),
                format!("patch_sha256={expected_patch_sha}"),
            ];
        } else {
            let trigger = if fail_trigger.is_empty() {
                String::from("gate_failed")
            } else {
                fail_trigger
            };
            if trigger != "operator_apply_failed" {
                let why = format!("{hypothesis} (trigger: {trigger})");
                let res_tag = format!("reverted:{trigger}");
                let _ = run_decision_cli(&[
                    "append",
                    &rdt_s,
                    "hillclimb",
                    "reverted",
                    &why,
                    &pg_str,
                    &res_tag,
                ]);
                let _ = run_decision_cli(&[
                    "validate",
                    &rdt_s,
                    "--require-decisions",
                    "--run-id",
                    run_id,
                ]);
                let _ = run_decision_cli(&[
                    "append",
                    &dt_s,
                    "hillclimb",
                    "reverted",
                    &why,
                    &pg_str,
                    &res_tag,
                ]);
                let _ = run_decision_cli(&["validate", &dt_s, "--require-decisions"]);
            }
            verdict = "HILLCLIMB_VERDICT=REVERTED";
            summary_lines = vec![
                String::from("verdict=REVERTED"),
                format!("run_id={run_id}"),
                format!("trigger={trigger}"),
                format!("hypothesis={hypothesis}"),
            ];
        }
    } else {
        summary_lines = vec![
            String::from("verdict=REVERTED"),
            format!("run_id={run_id}"),
            String::from("trigger=missing_post_gate"),
        ];
    }

    if let Some(err) = remove_allocated_worktree(&kiln_dir, wt_str, &allocated_wts) {
        cleanup_errors.push(err);
    }
    if !cleanup_errors.is_empty() {
        summary_lines.push(format!("cleanup_errors={}", cleanup_errors.join(";")));
    }
    let _ = write_file_plain(
        &run_dir.join("summary.txt"),
        format!("{}\n", summary_lines.join("\n")).as_bytes(),
    );

    println!("{verdict}");
    0
}
