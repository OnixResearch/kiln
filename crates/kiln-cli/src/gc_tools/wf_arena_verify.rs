//! Pure-Rust helper for `kiln-arena` graft verification and promotion stage.

use crate::gc_tools::util::{
    configure_cargo_cmd, derive_affected_crates_from_paths, find_kv_in_text,
    is_forbidden_agent_path, parse_cargo_test_summary, parse_merge_arms, parse_name_status_z,
    parse_untracked_porcelain_z, remove_allocated_worktree, run_cargo_capture, run_cmd_capture,
    run_cmd_raw, sha256_file_hex, sha256_hex, tool_command, validate_owner_private_dir,
    verify_sha256_manifest, write_file_plain, write_file_with_mode,
};
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn arena_verify(raw_stdin: &str) -> i32 {
    let arms = match parse_merge_arms(raw_stdin) {
        Ok(a) => a,
        Err(_) => {
            println!("ARENA_VERDICT=FAIL");
            return 0;
        }
    };
    let Some(run_dir_str) = arms
        .get("trusted_context")
        .and_then(|v| find_kv_in_text(v, "RUN_DIR"))
    else {
        println!("ARENA_VERDICT=FAIL");
        return 0;
    };
    let run_dir = match validate_owner_private_dir(Path::new(&run_dir_str), false) {
        Ok(d) => d,
        Err(_) => {
            println!("ARENA_VERDICT=FAIL");
            return 0;
        }
    };

    let (run, graft) = match (
        fs::read_to_string(run_dir.join("run.json"))
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok()),
        fs::read_to_string(run_dir.join("graft.json"))
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok()),
    ) {
        (Some(r), Some(g)) => (r, g),
        _ => {
            println!("ARENA_VERDICT=FAIL");
            return 0;
        }
    };

    let kiln_dir = PathBuf::from(run.get("kiln_dir").and_then(Value::as_str).unwrap_or(""));
    let base_commit = run.get("base_commit").and_then(Value::as_str).unwrap_or("");
    let repo_inv_sha = run
        .get("repo_invariants_sha256")
        .and_then(Value::as_str)
        .unwrap_or("");
    let vein_bin = run.get("vein_bin").and_then(Value::as_str).unwrap_or("");
    let trusted_score = run_dir.join("trusted-tools/kiln-gc-score");
    let verifier_hashes = PathBuf::from(
        run.get("verifier_hashes")
            .and_then(Value::as_str)
            .unwrap_or(""),
    );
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

    let mut verdict = "ARENA_VERDICT=FAIL";
    let mut fail_reason = String::new();
    let mut cleanup_errors: Vec<String> = Vec::new();

    if graft.get("skip").and_then(Value::as_bool) == Some(true) {
        fail_reason = graft
            .get("reason")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("graft_skipped")
            .to_owned();
    } else {
        let graft_wt = PathBuf::from(
            graft
                .get("graft_worktree_path")
                .and_then(Value::as_str)
                .unwrap_or(""),
        );
        let win_patch_p = PathBuf::from(
            graft
                .get("winner_patch_path")
                .and_then(Value::as_str)
                .unwrap_or(""),
        );
        let win_sha = graft
            .get("winner_patch_sha256")
            .and_then(Value::as_str)
            .unwrap_or("");
        let win_files: BTreeSet<String> = graft
            .get("winner_changed_files")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let win_anchors: Vec<String> = graft
            .get("winner_added_anchors")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();

        if verify_sha256_manifest(&verifier_hashes, None).is_err() {
            fail_reason = String::from("verifier_hash_mismatch");
        } else if !win_patch_p.is_file()
            || sha256_file_hex(&win_patch_p).unwrap_or_default() != win_sha
        {
            fail_reason = String::from("winner_patch_sha256_tampered");
        }

        if fail_reason.is_empty() {
            let g_head = run_cmd_capture("git", &["rev-parse", "HEAD"], Some(&graft_wt));
            let inv_sha =
                sha256_file_hex(&graft_wt.join("crates/kiln-conformance/tests/repo_invariants.rs"))
                    .unwrap_or_default();
            if !matches!(g_head, Ok((0, ref out, _)) if out.trim() == base_commit) {
                fail_reason = String::from("graft_worktree_head_moved");
            } else if inv_sha != repo_inv_sha {
                fail_reason = String::from("graft_modified_repo_invariants");
            }
        }

        let mut changed: Vec<String> = Vec::new();
        if fail_reason.is_empty() {
            match run_cmd_raw(
                "git",
                &["status", "--porcelain=v1", "-z", "-uall"],
                Some(&graft_wt),
            ) {
                Ok((0, raw_out, _)) => match parse_untracked_porcelain_z(&raw_out) {
                    Ok(untracked) if !untracked.is_empty() => {
                        if !Command::new("git")
                            .current_dir(&graft_wt)
                            .args(["add", "-N", "--"])
                            .args(&untracked)
                            .output()
                            .is_ok_and(|o| o.status.success())
                        {
                            fail_reason = String::from("graft_git_add_intent_failed");
                        }
                    }
                    Ok(_) => {}
                    Err(_) => fail_reason = String::from("graft_status_failed"),
                },
                _ => fail_reason = String::from("graft_status_failed"),
            }
        }

        if fail_reason.is_empty() {
            match run_cmd_raw(
                "git",
                &["diff", "--name-status", "-z", base_commit, "--"],
                Some(&graft_wt),
            ) {
                Ok((0, raw_ns, _)) => match parse_name_status_z(&raw_ns) {
                    Ok(paths) => {
                        changed = paths
                            .into_iter()
                            .filter(|p| !p.starts_with("target/"))
                            .collect();
                        let changed_set: BTreeSet<String> = changed.iter().cloned().collect();
                        let forbidden: BTreeSet<String> = changed
                            .iter()
                            .filter(|p| is_forbidden_agent_path(p))
                            .cloned()
                            .collect();
                        if !forbidden.is_empty() {
                            let flist: Vec<&str> = forbidden.iter().map(String::as_str).collect();
                            fail_reason = format!("forbidden_files_modified:{}", flist.join(","));
                        } else if changed.is_empty() {
                            fail_reason = String::from("empty_graft_diff");
                        } else if !win_files.is_empty() && !win_files.is_subset(&changed_set) {
                            let missing: Vec<&str> = win_files
                                .difference(&changed_set)
                                .map(String::as_str)
                                .collect();
                            fail_reason =
                                format!("winner_base_files_missing:{}", missing.join(","));
                        }
                    }
                    Err(_) => fail_reason = String::from("graft_name_status_failed"),
                },
                _ => fail_reason = String::from("graft_name_status_failed"),
            }
        }

        let patch_path = run_dir.join("grafted.patch");
        let mut pre_test_patch_sha256 = String::new();
        let mut affected_crates: Vec<String> = Vec::new();
        let mut ws_level = false;

        if fail_reason.is_empty() {
            match run_cmd_raw(
                "git",
                &["diff", "--binary", "--no-ext-diff", base_commit, "--"],
                Some(&graft_wt),
            ) {
                Ok((0, diff_bytes, _)) if !diff_bytes.is_empty() => {
                    let _ = write_file_with_mode(&patch_path, &diff_bytes, 0o600);
                    pre_test_patch_sha256 = sha256_hex(&diff_bytes);
                    let graft_diff_text = String::from_utf8_lossy(&diff_bytes);
                    if !win_anchors.is_empty()
                        && !win_anchors
                            .iter()
                            .any(|a| graft_diff_text.contains(a.as_str()))
                    {
                        fail_reason = String::from("winner_hunks_not_preserved");
                    }
                    let (crates, wsl) = derive_affected_crates_from_paths(&graft_wt, &changed);
                    affected_crates = crates;
                    ws_level = wsl;
                }
                _ => fail_reason = String::from("empty_graft_patch"),
            }
        }

        if fail_reason.is_empty() {
            match run_cargo_capture(
                &["check", "--locked", "--workspace", "--all-targets"],
                &kiln_dir,
                &graft_wt,
            ) {
                Ok((0, out, err)) => {
                    let _ = write_file_plain(
                        &run_dir.join("verify-check.log"),
                        format!("{out}{err}").as_bytes(),
                    );
                }
                Ok((_, out, err)) => {
                    let _ = write_file_plain(
                        &run_dir.join("verify-check.log"),
                        format!("{out}{err}").as_bytes(),
                    );
                    fail_reason = String::from("cargo_check_failed");
                }
                Err(_) => fail_reason = String::from("cargo_check_failed"),
            }
        }

        if fail_reason.is_empty() {
            let mut tcmd = Command::new("cargo");
            tcmd.current_dir(&graft_wt);
            configure_cargo_cmd(&mut tcmd, &kiln_dir);
            tcmd.args(["test", "--locked"]);
            if ws_level || affected_crates.is_empty() {
                tcmd.arg("--workspace");
            } else {
                for cr in &affected_crates {
                    tcmd.args(["-p", cr]);
                }
            }
            match tcmd.output() {
                Ok(out) => {
                    let combined = format!(
                        "{}{}",
                        String::from_utf8_lossy(&out.stdout),
                        String::from_utf8_lossy(&out.stderr)
                    );
                    let _ =
                        write_file_plain(&run_dir.join("verify-affected.log"), combined.as_bytes());
                    if !out.status.success() {
                        fail_reason = String::from("affected_or_workspace_tests_failed");
                    }
                }
                Err(_) => fail_reason = String::from("affected_or_workspace_tests_failed"),
            }
        }

        if fail_reason.is_empty() {
            match run_cargo_capture(
                &[
                    "test",
                    "--locked",
                    "-p",
                    "kiln-conformance",
                    "--test",
                    "repo_invariants",
                ],
                &kiln_dir,
                &graft_wt,
            ) {
                Ok((rc, out, err)) => {
                    let _ = write_file_plain(
                        &run_dir.join("verify-repo-invariants.log"),
                        format!("{out}\n{err}").as_bytes(),
                    );
                    let s = parse_cargo_test_summary(&out);
                    if rc != 0 || s.total_passed < 1 || s.any_failed_status {
                        fail_reason = String::from("repo_invariants_failed_or_zero_passed");
                    }
                }
                Err(_) => fail_reason = String::from("repo_invariants_failed_or_zero_passed"),
            }
        }

        if fail_reason.is_empty() {
            match run_cargo_capture(
                &["test", "--locked", "-p", "kiln-conformance"],
                &kiln_dir,
                &graft_wt,
            ) {
                Ok((0, out, err)) => {
                    let _ = write_file_plain(
                        &run_dir.join("verify-conformance.log"),
                        format!("{out}{err}").as_bytes(),
                    );
                }
                Ok((_, out, err)) => {
                    let _ = write_file_plain(
                        &run_dir.join("verify-conformance.log"),
                        format!("{out}{err}").as_bytes(),
                    );
                    fail_reason = String::from("kiln_conformance_failed");
                }
                Err(_) => fail_reason = String::from("kiln_conformance_failed"),
            }
        }

        if fail_reason.is_empty() {
            let mres = tool_command(&trusted_score)
                .env("KILN_REPO_ROOT", &kiln_dir)
                .args(["measure", "--repo"])
                .arg(&graft_wt)
                .args(["--vein-bin", vein_bin, "--cargo-log"])
                .arg(run_dir.join("verify-check.log"))
                .arg("--out")
                .arg(run_dir.join("after.json"))
                .output();
            if !mres.is_ok_and(|o| o.status.success()) {
                fail_reason = String::from("score_measure_failed");
            }
        }

        if fail_reason.is_empty() {
            match tool_command(&trusted_score)
                .env("KILN_REPO_ROOT", &kiln_dir)
                .arg("compare")
                .arg(run_dir.join("before.json"))
                .arg(run_dir.join("after.json"))
                .arg("--strict")
                .output()
            {
                Ok(out) => {
                    let combined = format!(
                        "{}{}",
                        String::from_utf8_lossy(&out.stdout),
                        String::from_utf8_lossy(&out.stderr)
                    );
                    let _ = write_file_plain(&run_dir.join("compare.json"), combined.as_bytes());
                    if !out.status.success() {
                        fail_reason = String::from("score_compare_strict_failed");
                    }
                }
                Err(_) => fail_reason = String::from("score_compare_strict_failed"),
            }
        }

        if fail_reason.is_empty() {
            match run_cmd_raw(
                "git",
                &["status", "--porcelain=v1", "-z", "-uall"],
                Some(&graft_wt),
            ) {
                Ok((0, raw_out, _)) => match parse_untracked_porcelain_z(&raw_out) {
                    Ok(untracked) if !untracked.is_empty() => {
                        fail_reason = String::from("post_test_untracked_files_created");
                    }
                    Ok(_) => match run_cmd_raw(
                        "git",
                        &["diff", "--binary", "--no-ext-diff", base_commit, "--"],
                        Some(&graft_wt),
                    ) {
                        Ok((0, diff_post, _))
                            if sha256_hex(&diff_post) == pre_test_patch_sha256 => {}
                        _ => fail_reason = String::from("post_test_tree_drift"),
                    },
                    Err(_) => fail_reason = String::from("post_test_status_failed"),
                },
                _ => fail_reason = String::from("post_test_status_failed"),
            }
        }

        if fail_reason.is_empty() && verify_sha256_manifest(&verifier_hashes, None).is_err() {
            fail_reason = String::from("verifier_hash_mismatch_post");
        }

        if fail_reason.is_empty() {
            let op_head = run_cmd_capture("git", &["rev-parse", "HEAD"], Some(&kiln_dir));
            let op_dirty = run_cmd_capture("git", &["status", "--porcelain=v1"], Some(&kiln_dir));
            let p_str = patch_path.to_string_lossy().into_owned();
            if !matches!(op_head, Ok((0, ref out, _)) if out.trim() == base_commit) {
                fail_reason = String::from("operator_head_drifted");
            } else if !matches!(op_dirty, Ok((0, ref out, _)) if out.trim().is_empty()) {
                fail_reason = String::from("operator_checkout_dirty");
            } else if !matches!(
                run_cmd_capture("git", &["apply", "--check", &p_str], Some(&kiln_dir)),
                Ok((0, _, _))
            ) {
                fail_reason = String::from("operator_apply_conflict");
            } else if !matches!(
                run_cmd_capture("git", &["apply", &p_str], Some(&kiln_dir)),
                Ok((0, _, _))
            ) {
                fail_reason = String::from("operator_apply_failed");
            } else {
                verdict = "ARENA_VERDICT=PASS";
            }
        }
    }

    let mut summary = vec![
        format!("verdict={verdict}"),
        format!(
            "winner={}",
            graft
                .get("winner")
                .and_then(Value::as_str)
                .unwrap_or("NONE")
        ),
        format!(
            "reason={}",
            if fail_reason.is_empty() {
                "ok"
            } else {
                &fail_reason
            }
        ),
    ];

    for wt_str in &allocated_wts {
        if let Some(err) = remove_allocated_worktree(&kiln_dir, wt_str, &allocated_wts) {
            cleanup_errors.push(err);
        }
    }
    if !cleanup_errors.is_empty() {
        summary.push(format!("cleanup_errors={}", cleanup_errors.join(";")));
    }
    let _ = write_file_plain(
        &run_dir.join("summary.txt"),
        format!("{}\n", summary.join("\n")).as_bytes(),
    );
    println!("{verdict}");
    0
}
