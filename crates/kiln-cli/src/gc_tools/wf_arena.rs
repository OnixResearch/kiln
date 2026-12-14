//! Pure-Rust helpers for `kiln-arena` frame and judge stages.

use crate::gc_tools::util::{
    configure_cargo_cmd, copy_with_mode, create_private_temp_dir,
    derive_affected_crates_from_paths, find_kv_in_text, is_forbidden_agent_path,
    is_non_symlink_nonempty_file, parse_cargo_test_summary, parse_merge_arms, parse_name_status_z,
    parse_untracked_porcelain_z, remove_allocated_worktree, resolve_or_build_vein,
    resolve_worktree_gc_bin, run_cargo_capture, run_cmd_capture, run_cmd_raw, sha256_file_hex,
    sha256_hex, tool_command, utc_now_compact, validate_owner_private_dir, validate_worktree_child,
    verify_sha256_manifest, write_canonical_json_file, write_file_plain, write_file_with_mode,
    write_sha256_manifest,
};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn tail_chars(text: &str, max_chars: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars {
        text.to_owned()
    } else {
        let start = chars.len().saturating_sub(max_chars);
        chars.get(start..).unwrap_or(&[]).iter().collect()
    }
}

pub fn arena_frame(repo_arg: &str, vein_bin_opt: Option<&str>, vein_dir_opt: Option<&str>) -> i32 {
    let kiln_dir = match fs::canonicalize(repo_arg) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("error: invalid --repo {repo_arg}: {err}");
            return 2;
        }
    };

    let rubric_env = match std::env::var("ARENA_RUBRIC_FILE") {
        Ok(v) if !v.is_empty() => v,
        _ => {
            eprintln!(
                "error: ARENA_RUBRIC_FILE must be set to an external operator-supplied rubric file"
            );
            return 2;
        }
    };
    let rubric_path = Path::new(&rubric_env);
    let rubric_meta = match fs::metadata(rubric_path) {
        Ok(m) if m.is_file() && m.len() > 0 => m,
        _ => {
            eprintln!(
                "error: ARENA_RUBRIC_FILE does not exist, is not readable, or is empty: {rubric_env}"
            );
            return 2;
        }
    };
    let _ = rubric_meta;
    let rubric_resolved = match fs::canonicalize(rubric_path) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("error: cannot resolve ARENA_RUBRIC_FILE: {err}");
            return 2;
        }
    };
    if rubric_resolved.strip_prefix(&kiln_dir).is_ok() {
        eprintln!("error: ARENA_RUBRIC_FILE must live outside the repository checkout");
        return 2;
    }

    let run_dir = match create_private_temp_dir("kiln-arena.") {
        Ok(d) => d,
        Err(err) => {
            eprintln!("error: {err}");
            return 1;
        }
    };

    let judge_only = run_dir.join("judge-only");
    let trusted_tools = run_dir.join("trusted-tools");
    if let Err(err) =
        fs::create_dir_all(&judge_only).and_then(|()| fs::create_dir_all(&trusted_tools))
    {
        eprintln!("error: failed to create run subdirs: {err}");
        return 1;
    }

    let rubric_dst = judge_only.join("rubric.md");
    let score_dst = trusted_tools.join("kiln-gc-score");
    let review_dst = trusted_tools.join("kiln-underclass-review");
    let judge_prompt_dst = trusted_tools.join("gc-arena-judge.md");

    if let Err(err) = copy_with_mode(&rubric_resolved, &rubric_dst, 0o600)
        .and_then(|()| copy_with_mode(&kiln_dir.join("tools/kiln-gc-score"), &score_dst, 0o555))
        .and_then(|()| {
            copy_with_mode(
                &kiln_dir.join("tools/kiln-underclass-review"),
                &review_dst,
                0o555,
            )
        })
        .and_then(|()| {
            copy_with_mode(
                &kiln_dir.join("workflows/prompts/gc-arena-judge.md"),
                &judge_prompt_dst,
                0o444,
            )
        })
        .and_then(|()| {
            write_sha256_manifest(
                &run_dir.join("verifier-hashes.sha256"),
                &[
                    score_dst.clone(),
                    review_dst.clone(),
                    judge_prompt_dst.clone(),
                    rubric_dst.clone(),
                ],
            )
        })
    {
        eprintln!("error: {err}");
        return 1;
    }

    let base_commit = match run_cmd_capture("git", &["rev-parse", "HEAD"], Some(&kiln_dir)) {
        Ok((0, out, _)) if !out.trim().is_empty() => out.trim().to_owned(),
        Ok((_, _, err)) => {
            eprintln!("error: git rev-parse HEAD failed: {}", err.trim());
            return 1;
        }
        Err(err) => {
            eprintln!("error: {err}");
            return 1;
        }
    };
    let run_tag = format!("{}-{}", utc_now_compact(), std::process::id());
    let gc_bin = match resolve_worktree_gc_bin(&kiln_dir) {
        Ok(b) => b,
        Err(err) => {
            eprintln!("error: {err}");
            return 1;
        }
    };

    let mut created_wts: Vec<PathBuf> = Vec::new();
    let cleanup_all = |wts: &[PathBuf]| {
        for wt in wts {
            let _ = Command::new("git")
                .arg("-C")
                .arg(&kiln_dir)
                .args(["worktree", "remove", "--force"])
                .arg(wt)
                .output();
        }
    };

    for i in 1..=3 {
        let slug = format!("arena-{run_tag}-c{i}");
        let res = tool_command(&gc_bin)
            .args(["new", "--json", "OnixResearch/kiln", &slug, &base_commit])
            .output();
        let wt_raw = match res {
            Ok(out) if out.status.success() => {
                let s = String::from_utf8_lossy(&out.stdout);
                serde_json::from_str::<Value>(&s).ok().and_then(|v| {
                    v.get("worktree_path")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
            }
            _ => None,
        };
        let Some(wt_raw) = wt_raw else {
            cleanup_all(&created_wts);
            eprintln!("error: failed to allocate candidate worktree {i}");
            return 1;
        };
        let wt_path = match validate_worktree_child(Path::new(&wt_raw)) {
            Ok(p) => p,
            Err(err) => {
                cleanup_all(&created_wts);
                eprintln!("error: {err}");
                return 1;
            }
        };
        match run_cmd_capture("git", &["rev-parse", "HEAD"], Some(&wt_path)) {
            Ok((0, out, _)) if out.trim() == base_commit => {}
            _ => {
                created_wts.push(wt_path);
                cleanup_all(&created_wts);
                eprintln!("error: candidate worktree HEAD mismatch");
                return 1;
            }
        }
        created_wts.push(wt_path);
    }

    let setup_res = (|| -> Result<(), String> {
        let wt0 = created_wts
            .first()
            .ok_or_else(|| String::from("missing wt0"))?;
        let wt1 = created_wts
            .get(1)
            .ok_or_else(|| String::from("missing wt1"))?;
        let wt2 = created_wts
            .get(2)
            .ok_or_else(|| String::from("missing wt2"))?;

        let repo_inv_sha =
            sha256_file_hex(&wt0.join("crates/kiln-conformance/tests/repo_invariants.rs"))?;
        let vein_bin = resolve_or_build_vein(vein_bin_opt, vein_dir_opt)?;

        let (crc, cout, cerr) = run_cargo_capture(
            &["check", "--locked", "--workspace", "--all-targets"],
            &kiln_dir,
            wt0,
        )?;
        write_file_plain(
            &run_dir.join("cargo-before.log"),
            format!("{cout}{cerr}").as_bytes(),
        )?;
        if crc != 0 {
            return Err(String::from("baseline cargo check failed"));
        }

        let mout = tool_command(&score_dst)
            .env("KILN_REPO_ROOT", &kiln_dir)
            .args(["measure", "--repo"])
            .arg(wt0)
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

        let task_md = "\
# Kiln Arena Task Grounding

Reduce one measurable technical-debt axis recorded in `before.json` (`vein_matches`, `vein_dup_lines`, `prod_allow_suppressions`, `god_files_over_1500_loc`, `dead_code_warnings`, or `prod_loc`) with zero regression on any other axis and full `kiln-conformance` preservation.

Inputs in `RUN_DIR`:
- `before.json`
- `cargo-before.log`
- `candidate-N-slot.json`
";
        write_file_with_mode(&run_dir.join("task.md"), task_md.as_bytes(), 0o644)?;

        let wts = [("1", wt0), ("2", wt1), ("3", wt2)];
        let mut wt_map = Map::new();
        for (cid, wtp) in wts {
            wt_map.insert(cid.to_owned(), json!(wtp.to_string_lossy()));
            let slot = json!({
                "candidate_id": cid,
                "base_commit": base_commit,
                "worktree_path": wtp.to_string_lossy(),
                "task_file": run_dir.join("task.md").to_string_lossy(),
                "before_json": run_dir.join("before.json").to_string_lossy(),
                "cargo_before_log": run_dir.join("cargo-before.log").to_string_lossy(),
                "rationale_out": run_dir.join(format!("candidate-{cid}.md")).to_string_lossy(),
                "abstain_out": run_dir.join(format!("candidate-{cid}.abstain")).to_string_lossy(),
            });
            write_canonical_json_file(
                &run_dir.join(format!("candidate-{cid}-slot.json")),
                &slot,
                Some(0o600),
            )?;
        }

        let run_payload = json!({
            "run_tag": run_tag,
            "run_dir": run_dir.to_string_lossy(),
            "base_commit": base_commit,
            "kiln_dir": kiln_dir.to_string_lossy(),
            "vein_bin": vein_bin.to_string_lossy(),
            "gc_bin": gc_bin.to_string_lossy(),
            "repo_invariants_sha256": repo_inv_sha,
            "verifier_hashes": run_dir.join("verifier-hashes.sha256").to_string_lossy(),
            "candidate_worktrees": Value::Object(wt_map),
            "allocated_worktrees": [
                wt0.to_string_lossy(),
                wt1.to_string_lossy(),
                wt2.to_string_lossy(),
            ],
        });
        write_canonical_json_file(&run_dir.join("run.json"), &run_payload, Some(0o600))?;
        Ok(())
    })();

    if let Err(err) = setup_res {
        cleanup_all(&created_wts);
        eprintln!("error: {err}");
        return 1;
    }

    println!("RUN_DIR={}", run_dir.display());
    println!("TASK_FILE={}/task.md", run_dir.display());
    println!("ARENA_FRAME=PASS");
    0
}

fn extract_md_section(text: &str, heading: &str) -> String {
    let target = format!("## {heading}");
    let lines: Vec<&str> = text.lines().collect();
    let mut start_idx: Option<usize> = None;
    for (idx, &ln) in lines.iter().enumerate() {
        if ln.trim_end() == target {
            start_idx = Some(idx.saturating_add(1));
            break;
        }
    }
    let Some(start) = start_idx else {
        return String::new();
    };
    let mut collected = Vec::new();
    for &ln in lines.get(start..).unwrap_or(&[]) {
        if ln.starts_with("## ") {
            break;
        }
        collected.push(ln);
    }
    collected.join("\n").trim().to_owned()
}

fn has_standalone_score_0_to_5(line: &str) -> bool {
    let bytes = line.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if (b'0'..=b'5').contains(&b) {
            let prev_digit = i > 0
                && bytes
                    .get(i.saturating_sub(1))
                    .is_some_and(u8::is_ascii_digit);
            let next_digit = bytes
                .get(i.saturating_add(1))
                .is_some_and(u8::is_ascii_digit);
            if !prev_digit && !next_digit {
                return true;
            }
        }
    }
    false
}

pub fn arena_judge(raw_stdin: &str) -> i32 {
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

    let mut run: Value = match fs::read_to_string(run_dir.join("run.json"))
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
    let base_commit = run
        .get("base_commit")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let repo_inv_sha = run
        .get("repo_invariants_sha256")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let vein_bin = run
        .get("vein_bin")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let gc_bin = run
        .get("gc_bin")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let run_tag = run
        .get("run_tag")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let verifier_hashes = PathBuf::from(
        run.get("verifier_hashes")
            .and_then(Value::as_str)
            .unwrap_or(""),
    );
    let trusted_score = run_dir.join("trusted-tools/kiln-gc-score");
    let trusted_review = run_dir.join("trusted-tools/kiln-underclass-review");
    let trusted_judge_prompt = run_dir.join("trusted-tools/gc-arena-judge.md");
    let rubric_file = run_dir.join("judge-only/rubric.md");

    let mut allocated_wts: BTreeSet<String> = run
        .get("allocated_worktrees")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();

    let candidate_wts: BTreeMap<String, String> = run
        .get("candidate_worktrees")
        .and_then(Value::as_object)
        .map(|obj| {
            obj.iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_owned())))
                .collect()
        })
        .unwrap_or_default();

    let write_skip = |reason: &str, allocated: &BTreeSet<String>| -> i32 {
        for wt_str in candidate_wts.values() {
            let _ = remove_allocated_worktree(&kiln_dir, wt_str, allocated);
        }
        let payload = json!({
            "skip": true,
            "winner": "NONE",
            "reason": reason,
            "graft_worktree_path": "",
            "winner_patch_path": "",
            "winner_patch_sha256": "",
            "winner_changed_files": [],
            "base_commit": base_commit,
        });
        let _ = write_canonical_json_file(&run_dir.join("graft.json"), &payload, Some(0o600));
        let _ = write_file_plain(
            &run_dir.join("summary.txt"),
            format!("verdict=FAIL\nwinner=NONE\nreason={reason}\n").as_bytes(),
        );
        println!("RUN_DIR={}", run_dir.display());
        println!("GRAFT_SKIPPED=NONE");
        println!("ARENA_JUDGE_ROUTE=SKIP_GRAFT");
        0
    };

    // 1. Verify trusted tools & hidden rubric hashes
    if verify_sha256_manifest(&verifier_hashes, None).is_err() {
        return write_skip("verifier_hash_mismatch", &allocated_wts);
    }

    // 2. Trusted BASE_COMMIT diff extraction + independent tests + kiln-gc-score delta per candidate
    let mut manifest = Map::new();
    let mut summary_lines = vec![
        String::from("# Trusted Arena Candidate Manifest"),
        String::new(),
    ];
    let mut eligible_ids: Vec<&str> = Vec::new();

    for cid in ["1", "2", "3"] {
        let wt_str = candidate_wts.get(cid).map(String::as_str).unwrap_or("");
        let wt = Path::new(wt_str);
        let abstain_p = run_dir.join(format!("candidate-{cid}.abstain"));
        let rationale_p = run_dir.join(format!("candidate-{cid}.md"));
        let diff_p = run_dir.join(format!("trusted-candidate-{cid}.diff"));
        let verify_p = run_dir.join(format!("trusted-candidate-{cid}-verify.txt"));
        let score_after_p = run_dir.join(format!("trusted-candidate-{cid}-after.json"));
        let score_cmp_p = run_dir.join(format!("trusted-candidate-{cid}-compare.json"));
        let cargo_log_p = run_dir.join(format!("trusted-candidate-{cid}-cargo.log"));

        let status;
        let mut eligible = false;
        let mut patch_path = String::new();
        let mut patch_sha256 = String::new();
        let mut changed_files: Vec<String> = Vec::new();
        let mut affected_crates: Vec<String> = Vec::new();
        let mut run_workspace_tests = false;
        let mut check_rc: Option<i32> = None;
        let mut test_rc: Option<i32> = None;
        let mut repo_invariants_rc: Option<i32> = None;
        let mut repo_invariants_passed: u64 = 0;
        let mut score_compare_rc: Option<i32> = None;
        let rationale_present = is_non_symlink_nonempty_file(&rationale_p);
        let mut abstain_reason = String::new();
        let mut tamper_reason = String::new();

        let head = run_cmd_capture("git", &["rev-parse", "HEAD"], Some(wt));
        let inv_sha = sha256_file_hex(&wt.join("crates/kiln-conformance/tests/repo_invariants.rs"))
            .unwrap_or_default();

        if !matches!(head, Ok((0, ref out, _)) if out.trim() == base_commit) {
            status = String::from("tampered");
            tamper_reason = String::from("head_moved");
        } else if inv_sha != repo_inv_sha {
            status = String::from("tampered");
            tamper_reason = String::from("repo_invariants_modified");
        } else {
            let add_ok = match run_cmd_raw(
                "git",
                &["status", "--porcelain=v1", "-z", "-uall"],
                Some(wt),
            ) {
                Ok((0, raw_out, _)) => match parse_untracked_porcelain_z(&raw_out) {
                    Ok(untracked) if !untracked.is_empty() => Command::new("git")
                        .current_dir(wt)
                        .args(["add", "-N", "--"])
                        .args(&untracked)
                        .output()
                        .is_ok_and(|o| o.status.success()),
                    Ok(_) => true,
                    Err(_) => false,
                },
                _ => false,
            };

            if !add_ok {
                status = String::from("tampered");
                tamper_reason = String::from("git_status_or_add_failed");
            } else {
                match run_cmd_raw(
                    "git",
                    &["diff", "--name-status", "-z", &base_commit, "--"],
                    Some(wt),
                ) {
                    Ok((0, raw_ns, _)) => match parse_name_status_z(&raw_ns) {
                        Ok(paths) => {
                            let changed: Vec<String> = paths
                                .into_iter()
                                .filter(|p| !p.starts_with("target/"))
                                .collect();
                            let forbidden: BTreeSet<String> = changed
                                .iter()
                                .filter(|p| is_forbidden_agent_path(p))
                                .cloned()
                                .collect();
                            if !forbidden.is_empty() {
                                let flist: Vec<&str> =
                                    forbidden.iter().map(String::as_str).collect();
                                status = String::from("tampered");
                                tamper_reason = format!("forbidden_files:{}", flist.join(","));
                            } else {
                                match run_cmd_raw(
                                    "git",
                                    &["diff", "--binary", "--no-ext-diff", &base_commit, "--"],
                                    Some(wt),
                                ) {
                                    Ok((0, diff_bytes, _)) if !diff_bytes.is_empty() => {
                                        let _ = write_file_with_mode(&diff_p, &diff_bytes, 0o600);
                                        status = String::from("submitted");
                                        patch_path = diff_p.to_string_lossy().into_owned();
                                        patch_sha256 = sha256_hex(&diff_bytes);
                                        let uniq: BTreeSet<String> = changed.into_iter().collect();
                                        changed_files = uniq.into_iter().collect();
                                        let (crates, ws_level) =
                                            derive_affected_crates_from_paths(wt, &changed_files);
                                        affected_crates = crates;
                                        run_workspace_tests = ws_level;

                                        let (crc, cout, cerr) = run_cargo_capture(
                                            &["check", "--locked", "--workspace", "--all-targets"],
                                            &kiln_dir,
                                            wt,
                                        )
                                        .unwrap_or((
                                            1,
                                            String::new(),
                                            String::from("spawn failed"),
                                        ));
                                        let chk_combined = format!("{cout}\n{cerr}");
                                        let _ =
                                            write_file_plain(&cargo_log_p, chk_combined.as_bytes());
                                        check_rc = Some(crc);

                                        let test_out = if crc == 0 {
                                            let mut tcmd = Command::new("cargo");
                                            tcmd.current_dir(wt);
                                            configure_cargo_cmd(&mut tcmd, &kiln_dir);
                                            tcmd.args(["test", "--locked"]);
                                            if run_workspace_tests || affected_crates.is_empty() {
                                                tcmd.arg("--workspace");
                                            } else {
                                                for cr in &affected_crates {
                                                    tcmd.args(["-p", cr]);
                                                }
                                            }
                                            match tcmd.output() {
                                                Ok(out) => {
                                                    test_rc = Some(out.status.code().unwrap_or(1));
                                                    format!(
                                                        "{}\n{}",
                                                        String::from_utf8_lossy(&out.stdout),
                                                        String::from_utf8_lossy(&out.stderr)
                                                    )
                                                }
                                                Err(e) => {
                                                    test_rc = Some(1);
                                                    format!("spawn failed: {e}")
                                                }
                                            }
                                        } else {
                                            test_rc = Some(1);
                                            String::from("(skipped due to cargo check failure)")
                                        };

                                        if crc == 0 && test_rc == Some(0) {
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
                                                wt,
                                            ) {
                                                Ok((rirc, riout, _)) => {
                                                    repo_invariants_rc = Some(rirc);
                                                    let s = parse_cargo_test_summary(&riout);
                                                    repo_invariants_passed = if s.any_failed_status
                                                    {
                                                        0
                                                    } else {
                                                        s.total_passed
                                                    };
                                                }
                                                Err(_) => {
                                                    repo_invariants_rc = Some(1);
                                                    repo_invariants_passed = 0;
                                                }
                                            }
                                        } else {
                                            repo_invariants_rc = Some(1);
                                            repo_invariants_passed = 0;
                                        }

                                        let cmp_text = if crc == 0 {
                                            let mres = tool_command(&trusted_score)
                                                .env("KILN_REPO_ROOT", &kiln_dir)
                                                .args(["measure", "--repo"])
                                                .arg(wt)
                                                .args(["--vein-bin", &vein_bin, "--cargo-log"])
                                                .arg(&cargo_log_p)
                                                .arg("--out")
                                                .arg(&score_after_p)
                                                .output();
                                            if mres.is_ok_and(|o| o.status.success()) {
                                                match tool_command(&trusted_score)
                                                    .env("KILN_REPO_ROOT", &kiln_dir)
                                                    .arg("compare")
                                                    .arg(run_dir.join("before.json"))
                                                    .arg(&score_after_p)
                                                    .arg("--strict")
                                                    .output()
                                                {
                                                    Ok(out) => {
                                                        score_compare_rc =
                                                            Some(out.status.code().unwrap_or(1));
                                                        let txt = format!(
                                                            "{}{}",
                                                            String::from_utf8_lossy(&out.stdout),
                                                            String::from_utf8_lossy(&out.stderr)
                                                        );
                                                        let _ = write_file_plain(
                                                            &score_cmp_p,
                                                            txt.as_bytes(),
                                                        );
                                                        txt
                                                    }
                                                    Err(_) => {
                                                        score_compare_rc = Some(1);
                                                        String::new()
                                                    }
                                                }
                                            } else {
                                                score_compare_rc = Some(1);
                                                let txt = String::from(
                                                    "{\"strict_progress\": false, \"error\": \"measure_failed\"}\n",
                                                );
                                                let _ =
                                                    write_file_plain(&score_cmp_p, txt.as_bytes());
                                                txt
                                            }
                                        } else {
                                            score_compare_rc = Some(1);
                                            String::new()
                                        };

                                        let verify_text = format!(
                                            "candidate-{cid} independent verification\n\
                                             CANDIDATE_{cid}_SHA256={patch_sha256}\n\
                                             affected_crates={}\n\
                                             workspace_tests={run_workspace_tests}\n\
                                             cargo_check_rc={}\n\
                                             affected_test_rc={}\n\
                                             repo_invariants_rc={}\n\
                                             repo_invariants_passed={repo_invariants_passed}\n\
                                             score_compare_strict_rc={}\n\n\
                                             === strict kiln-gc-score compare ===\n\
                                             {}\n\n\
                                             === cargo check tail ===\n\
                                             {}\n\n\
                                             === affected/workspace test tail ===\n\
                                             {}\n",
                                            affected_crates.join(","),
                                            check_rc.unwrap_or(1),
                                            test_rc.unwrap_or(1),
                                            repo_invariants_rc.unwrap_or(1),
                                            score_compare_rc.unwrap_or(1),
                                            tail_chars(&cmp_text, 2000),
                                            tail_chars(&chk_combined, 3000),
                                            tail_chars(&test_out, 3000),
                                        );
                                        let _ = write_file_with_mode(
                                            &verify_p,
                                            verify_text.as_bytes(),
                                            0o600,
                                        );

                                        eligible = check_rc == Some(0)
                                            && test_rc == Some(0)
                                            && repo_invariants_rc == Some(0)
                                            && repo_invariants_passed >= 1
                                            && score_compare_rc == Some(0);
                                        if eligible {
                                            eligible_ids.push(cid);
                                        }
                                    }
                                    _ => {
                                        if is_non_symlink_nonempty_file(&abstain_p) {
                                            status = String::from("abstained");
                                            let raw_ab =
                                                fs::read_to_string(&abstain_p).unwrap_or_default();
                                            abstain_reason =
                                                raw_ab.trim().chars().take(400).collect();
                                        } else {
                                            status = String::from("missing");
                                        }
                                    }
                                }
                            }
                        }
                        Err(_) => {
                            status = String::from("tampered");
                            tamper_reason = String::from("git_diff_name_status_failed");
                        }
                    },
                    _ => {
                        status = String::from("tampered");
                        tamper_reason = String::from("git_diff_name_status_failed");
                    }
                }
            }
        }

        let entry = json!({
            "candidate_id": cid,
            "status": status,
            "eligible": eligible,
            "patch_path": patch_path,
            "patch_sha256": patch_sha256,
            "changed_files": changed_files,
            "affected_crates": affected_crates,
            "run_workspace_tests": run_workspace_tests,
            "check_rc": check_rc,
            "test_rc": test_rc,
            "repo_invariants_rc": repo_invariants_rc,
            "repo_invariants_passed": repo_invariants_passed,
            "score_compare_rc": score_compare_rc,
            "rationale_present": rationale_present,
            "abstain_reason": abstain_reason,
            "tamper_reason": tamper_reason,
        });
        manifest.insert(format!("candidate-{cid}"), entry);

        summary_lines.push(format!("## candidate-{cid}"));
        summary_lines.push(format!("- status: {status}"));
        summary_lines.push(format!("- eligible: {eligible}"));
        if !patch_sha256.is_empty() {
            summary_lines.push(format!("- CANDIDATE_{cid}_SHA256={patch_sha256}"));
        }
        if !affected_crates.is_empty() {
            summary_lines.push(format!("- affected_crates: {}", affected_crates.join(", ")));
        }
        if let Some(crc) = check_rc {
            summary_lines.push(format!("- independent_cargo_check_rc: {crc}"));
            summary_lines.push(format!("- independent_test_rc: {}", test_rc.unwrap_or(1)));
            summary_lines.push(format!(
                "- repo_invariants_rc: {} (passed={repo_invariants_passed})",
                repo_invariants_rc.unwrap_or(1)
            ));
            summary_lines.push(format!(
                "- strict_score_compare_rc: {}",
                score_compare_rc.unwrap_or(1)
            ));
        }
        if !abstain_reason.is_empty() {
            summary_lines.push(format!("- abstain_reason: {abstain_reason}"));
        }
        if !tamper_reason.is_empty() {
            summary_lines.push(format!("- tamper_reason: {tamper_reason}"));
        }
        summary_lines.push(String::new());
    }

    let _ = write_canonical_json_file(
        &run_dir.join("candidates-manifest.json"),
        &Value::Object(manifest.clone()),
        None,
    );
    let _ = write_file_plain(
        &run_dir.join("judge-candidates-summary.md"),
        format!("{}\n", summary_lines.join("\n")).as_bytes(),
    );

    if eligible_ids.is_empty() {
        return write_skip("no_eligible_candidates", &allocated_wts);
    }

    // 3. Invoke cross-vendor judge
    let verdict_path = run_dir.join("judge-verdict.md");
    let mut jcmd = tool_command(&trusted_review);
    jcmd.env("KILN_REPO_ROOT", &kiln_dir);
    jcmd.args([
        "--model",
        "gpt-6.2-astra",
        "--require-complete",
        "--require-model-attribution",
        "--prompt-file",
    ])
    .arg(&trusted_judge_prompt)
    .arg("--input")
    .arg(run_dir.join("task.md"))
    .arg("--input")
    .arg(&rubric_file)
    .arg("--input")
    .arg(run_dir.join("judge-candidates-summary.md"));

    for cid in &eligible_ids {
        let key = format!("candidate-{cid}");
        if let Some(entry) = manifest.get(&key) {
            if let Some(pp) = entry.get("patch_path").and_then(Value::as_str) {
                jcmd.args(["--input", pp]);
            }
            jcmd.arg("--input")
                .arg(run_dir.join(format!("trusted-candidate-{cid}-verify.txt")));
            if entry.get("rationale_present").and_then(Value::as_bool) == Some(true) {
                jcmd.arg("--input")
                    .arg(run_dir.join(format!("candidate-{cid}.md")));
            }
        }
    }
    jcmd.arg("--out").arg(&verdict_path);

    match jcmd.output() {
        Ok(out) if out.status.success() && verdict_path.is_file() => {}
        Ok(out) => {
            return write_skip(
                &format!(
                    "judge_invocation_failed:rc={}",
                    out.status.code().unwrap_or(1)
                ),
                &allocated_wts,
            );
        }
        Err(_) => return write_skip("judge_invocation_failed:rc=1", &allocated_wts),
    }

    // 4. Strict judge verdict validation
    let verdict_text = fs::read(&verdict_path)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    let v_lines: Vec<&str> = verdict_text.split('\n').collect();
    if v_lines
        .first()
        .copied()
        .unwrap_or("")
        .trim_end_matches('\r')
        != "reviewed by gpt-6.2-astra"
    {
        return write_skip("judge_missing_reviewed_by_header", &allocated_wts);
    }

    let rubric_sec = extract_md_section(&verdict_text, "Rubric Scores");
    let graft_sec = extract_md_section(&verdict_text, "Graft Instructions");
    let pitfalls_sec = extract_md_section(&verdict_text, "Rejected Alternatives / Pitfalls");
    if rubric_sec.is_empty() {
        return write_skip("judge_missing_rubric_scores_section", &allocated_wts);
    }
    if graft_sec.is_empty() {
        return write_skip("judge_missing_graft_instructions_section", &allocated_wts);
    }
    if pitfalls_sec.is_empty() {
        return write_skip("judge_missing_rejected_pitfalls_section", &allocated_wts);
    }

    for cid in &eligible_ids {
        let cname = format!("candidate-{cid}");
        let has_score = rubric_sec
            .lines()
            .filter(|ln| ln.contains(&cname))
            .any(|ln| has_standalone_score_0_to_5(&ln.replace(&cname, "")));
        if !has_score {
            return write_skip(
                &format!("judge_missing_numeric_rubric_score:{cname}"),
                &allocated_wts,
            );
        }
    }

    let winner_matches: Vec<&str> = v_lines
        .iter()
        .filter_map(|ln| ln.trim().strip_prefix("WINNER="))
        .filter(|w| matches!(*w, "candidate-1" | "candidate-2" | "candidate-3" | "NONE"))
        .collect();
    if winner_matches.len() != 1 {
        return write_skip(
            &format!("judge_invalid_winner_count:{}", winner_matches.len()),
            &allocated_wts,
        );
    }
    let winner = winner_matches.first().copied().unwrap_or("NONE");
    if winner == "NONE" {
        return write_skip("judge_selected_none", &allocated_wts);
    }

    let Some(win_entry) = manifest.get(winner) else {
        return write_skip(
            &format!("judge_selected_ineligible:{winner}"),
            &allocated_wts,
        );
    };
    if win_entry.get("eligible").and_then(Value::as_bool) != Some(true) {
        return write_skip(
            &format!("judge_selected_ineligible:{winner}"),
            &allocated_wts,
        );
    }
    let win_patch_sha = win_entry
        .get("patch_sha256")
        .and_then(Value::as_str)
        .unwrap_or("");
    let sha_matches: Vec<&str> = v_lines
        .iter()
        .filter_map(|ln| ln.trim().strip_prefix("WINNER_PATCH_SHA256="))
        .filter(|s| kiln_types::is_hex64(s))
        .collect();
    if sha_matches.len() != 1 || sha_matches.first().copied() != Some(win_patch_sha) {
        return write_skip("judge_winner_sha256_mismatch", &allocated_wts);
    }

    // 5. Provision disposable graft worktree and pre-apply winner patch
    let graft_slug = format!("arena-{run_tag}-graft");
    let wt_cmd = tool_command(Path::new(&gc_bin))
        .args([
            "new",
            "--json",
            "OnixResearch/kiln",
            &graft_slug,
            &base_commit,
        ])
        .output();
    let graft_raw = match wt_cmd {
        Ok(out) if out.status.success() => {
            let s = String::from_utf8_lossy(&out.stdout);
            serde_json::from_str::<Value>(&s).ok().and_then(|v| {
                v.get("worktree_path")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
        }
        _ => None,
    };
    let Some(graft_raw) = graft_raw else {
        return write_skip("graft_worktree_creation_failed", &allocated_wts);
    };
    let graft_wt = match validate_worktree_child(Path::new(&graft_raw)) {
        Ok(p) => p,
        Err(_) => return write_skip("graft_worktree_invalid_path", &allocated_wts),
    };
    let graft_wt_str = graft_wt.to_string_lossy().into_owned();
    allocated_wts.insert(graft_wt_str.clone());

    match run_cmd_capture("git", &["rev-parse", "HEAD"], Some(&graft_wt)) {
        Ok((0, out, _)) if out.trim() == base_commit => {}
        _ => {
            let _ = remove_allocated_worktree(&kiln_dir, &graft_wt_str, &allocated_wts);
            return write_skip("graft_worktree_head_mismatch", &allocated_wts);
        }
    }

    let win_patch_path = win_entry
        .get("patch_path")
        .and_then(Value::as_str)
        .unwrap_or("");
    if !matches!(
        run_cmd_capture(
            "git",
            &["apply", "--check", win_patch_path],
            Some(&graft_wt)
        ),
        Ok((0, _, _))
    ) {
        let _ = remove_allocated_worktree(&kiln_dir, &graft_wt_str, &allocated_wts);
        return write_skip("winner_patch_preapply_check_failed", &allocated_wts);
    }
    if !matches!(
        run_cmd_capture("git", &["apply", win_patch_path], Some(&graft_wt)),
        Ok((0, _, _))
    ) {
        let _ = remove_allocated_worktree(&kiln_dir, &graft_wt_str, &allocated_wts);
        return write_skip("winner_patch_preapply_failed", &allocated_wts);
    }

    let win_patch_text = fs::read(win_patch_path)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    let mut win_added_anchors: Vec<String> = Vec::new();
    for ln in win_patch_text.lines() {
        if let Some(after_plus) = ln.strip_prefix('+')
            && !ln.starts_with("+++")
        {
            let body = after_plus.trim();
            if body.len() >= 8 && !win_added_anchors.iter().any(|a| a == body) {
                win_added_anchors.push(body.to_owned());
                if win_added_anchors.len() >= 20 {
                    break;
                }
            }
        }
    }

    let alloc_vec: Vec<String> = allocated_wts.iter().cloned().collect();
    if let Some(obj) = run.as_object_mut() {
        obj.insert(String::from("allocated_worktrees"), json!(alloc_vec));
    }
    let _ = write_canonical_json_file(&run_dir.join("run.json"), &run, None);

    let win_changed = win_entry
        .get("changed_files")
        .cloned()
        .unwrap_or_else(|| json!([]));
    let graft_payload = json!({
        "skip": false,
        "winner": winner,
        "winner_patch_path": win_patch_path,
        "winner_patch_sha256": win_patch_sha,
        "winner_changed_files": win_changed,
        "winner_added_anchors": win_added_anchors,
        "graft_worktree_path": graft_wt_str,
        "base_commit": base_commit,
        "reason": "",
    });
    let _ = write_canonical_json_file(&run_dir.join("graft.json"), &graft_payload, Some(0o600));

    println!("RUN_DIR={}", run_dir.display());
    println!("GRAFT_WORKTREE={}", graft_wt.display());
    println!("WINNER={winner}");
    println!("ARENA_JUDGE_ROUTE=GRAFT");
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arena_judge_helpers_validate_sections_and_scores() {
        let md = "\
reviewed by gpt-6.2-astra

## Rubric Scores
- candidate-1: correctness=4, simplicity=5
- candidate-2: correctness=3

## Graft Instructions
Apply candidate-1 directly.

## Rejected Alternatives / Pitfalls
candidate-2 left dead code.
";
        let rubric = extract_md_section(md, "Rubric Scores");
        assert!(rubric.contains("candidate-1"));
        assert!(!extract_md_section(md, "Graft Instructions").is_empty());
        assert!(!extract_md_section(md, "Rejected Alternatives / Pitfalls").is_empty());
        assert!(has_standalone_score_0_to_5(": correctness=4, simplicity=5"));
        assert!(!has_standalone_score_0_to_5(": score=10"));
    }
}
