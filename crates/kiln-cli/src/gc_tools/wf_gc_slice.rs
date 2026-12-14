//! Pure-Rust helpers for `kiln-gc` and `kiln-gc-slice` workflows.

use crate::gc_tools::util::{
    configure_cargo_cmd, copy_with_mode, create_private_temp_dir, extract_toml_pkg_name,
    find_kv_in_text, is_non_symlink_nonempty_file, parse_merge_arms, resolve_or_build_vein,
    run_cmd_capture, tool_command, validate_vein_report_value, verify_sha256_manifest,
    write_canonical_json_file, write_file_plain,
};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn gc_verdict(repo_arg: Option<&str>, raw_stdin: &str) -> i32 {
    let repo = repo_arg
        .and_then(|r| fs::canonicalize(r).ok())
        .or_else(|| std::env::current_dir().ok());

    let arms = match parse_merge_arms(raw_stdin) {
        Ok(a) => a,
        Err(err) => {
            eprintln!("invalid merged stdin JSON: {err}");
            println!("GC_VERDICT=FAIL");
            return 0;
        }
    };

    let run_dir = arms
        .get("trusted_context")
        .and_then(|v| find_kv_in_text(v, "RUN_DIR"))
        .unwrap_or_default();
    let audit_piped = arms
        .get("cross_audit")
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();

    let mut failures: Vec<String> = Vec::new();
    if run_dir.is_empty() || !Path::new(&run_dir).is_dir() {
        failures.push(String::from("missing:RUN_DIR"));
        eprintln!("failures: {}", failures.join(", "));
        println!("GC_VERDICT=FAIL");
        return 0;
    }

    let rdir = PathBuf::from(&run_dir);
    let ctx_path = rdir.join("context.json");
    let mut trusted_tools: Option<PathBuf> = None;
    let mut decisions_tsv = rdir.join("decisions.tsv");
    let mut run_id = String::new();

    if ctx_path.is_file() {
        match fs::read_to_string(&ctx_path)
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        {
            Some(ctx) => {
                if let Some(t) = ctx.get("TRUSTED_TOOLS_DIR").and_then(Value::as_str) {
                    trusted_tools = Some(PathBuf::from(t));
                }
                if let Some(d) = ctx.get("DECISIONS_TSV").and_then(Value::as_str) {
                    decisions_tsv = PathBuf::from(d);
                }
                if let Some(r) = ctx.get("RUN_ID").and_then(Value::as_str) {
                    run_id = r.to_owned();
                }
            }
            None => failures.push(String::from("invalid:context.json")),
        }
    } else {
        failures.push(String::from("missing:context.json"));
    }

    const REQUIRED_FILES: &[&str] = &[
        "baseline-rev.txt",
        "post-agent-rev.txt",
        "verifier-hashes.sha256",
        "verifier-check.log",
        "score-before.json",
        "score-after.json",
        "score-delta.json",
        "evidence-manifest.json",
        "decisions.tsv",
        "post-gc-verify.log",
        "comment-sicko-report.md",
        "kiln-comment-sicko.verdict",
        "cross-audit-attention.md",
        "kiln-cross-audit.verdict",
    ];
    for name in REQUIRED_FILES {
        let p = rdir.join(name);
        if !is_non_symlink_nonempty_file(&p) {
            failures.push(format!("missing:{name}"));
        }
    }

    let post_rev_file = rdir.join("post-agent-rev.txt");
    if is_non_symlink_nonempty_file(&post_rev_file) {
        let expected_rev = fs::read_to_string(&post_rev_file)
            .unwrap_or_default()
            .trim()
            .to_owned();
        let cur = run_cmd_capture(
            "jj",
            &["log", "-r", "@", "-n", "1", "--no-graph", "-T", "commit_id"],
            repo.as_deref(),
        );
        match cur {
            Ok((0, out, _)) if out.trim() == expected_rev => {}
            _ => failures.push(String::from("checkout_drift:post_agent_rev_mismatch")),
        }
    }

    let hashes_file = rdir.join("verifier-hashes.sha256");
    if hashes_file.is_file() && verify_sha256_manifest(&hashes_file, repo.as_deref()).is_err() {
        failures.push(String::from("verifier_hashes:tampered"));
    }

    if let Some(ref tdir) = trusted_tools {
        let dbin = tdir.join("kiln-decision-log");
        if dbin.is_file() && decisions_tsv.is_file() {
            let mut cmd = tool_command(&dbin);
            if let Some(ref r) = repo {
                cmd.env("KILN_REPO_ROOT", r);
            }
            cmd.args(["validate", "--require-decisions"]);
            if !run_id.is_empty() {
                cmd.args(["--run-id", &run_id]);
            }
            cmd.arg(&decisions_tsv);
            match cmd.output() {
                Ok(out) if out.status.success() => {}
                _ => failures.push(String::from("decisions_tsv:invalid")),
            }
        }
    }

    let delta_file = rdir.join("score-delta.json");
    if is_non_symlink_nonempty_file(&delta_file) {
        match fs::read_to_string(&delta_file)
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        {
            Some(delta) => {
                let strict_ok = delta.get("strict_progress").and_then(Value::as_bool) == Some(true);
                let has_regressions = delta
                    .get("regressions")
                    .and_then(Value::as_array)
                    .is_some_and(|a| !a.is_empty());
                if !strict_ok || has_regressions {
                    failures.push(String::from("score_delta:failed_strict_progress"));
                }
            }
            None => failures.push(String::from("score_delta:invalid_json")),
        }
    }

    let read_trimmed =
        |p: PathBuf| -> String { fs::read_to_string(p).unwrap_or_default().trim().to_owned() };

    let sicko_val = read_trimmed(rdir.join("kiln-comment-sicko.verdict"));
    if sicko_val != "COMMENT_SICKO_VERDICT=PASS" {
        failures.push(format!(
            "comment_sicko_file:{}",
            if sicko_val.is_empty() {
                "empty"
            } else {
                &sicko_val
            }
        ));
    }

    let sicko_piped = read_trimmed(rdir.join("comment-sicko-piped.verdict"));
    if sicko_piped != "COMMENT_SICKO_VERDICT=PASS" {
        failures.push(format!(
            "comment_sicko_piped:{}",
            if sicko_piped.is_empty() {
                "empty"
            } else {
                &sicko_piped
            }
        ));
    }

    let audit_val = read_trimmed(rdir.join("kiln-cross-audit.verdict"));
    if audit_val != "AUDIT_VERDICT=PASS" {
        failures.push(format!(
            "cross_audit_file:{}",
            if audit_val.is_empty() {
                "empty"
            } else {
                &audit_val
            }
        ));
    }

    if audit_piped != "AUDIT_VERDICT=PASS" {
        failures.push(format!(
            "cross_audit_piped:{}",
            if audit_piped.is_empty() {
                "empty"
            } else {
                &audit_piped
            }
        ));
    }

    let verdict = if failures.is_empty() {
        "GC_VERDICT=PASS"
    } else {
        "GC_VERDICT=FAIL"
    };
    let mut summary_lines = vec![
        verdict.to_owned(),
        format!("run_dir={run_dir}"),
        format!("run_id={run_id}"),
    ];
    if failures.is_empty() {
        summary_lines.push(String::from("gates=all_pass"));
    } else {
        summary_lines.push(format!("failures={}", failures.join(",")));
    }
    let summary_text = format!("{}\n", summary_lines.join("\n"));
    let _ = write_file_plain(&rdir.join("summary.txt"), summary_text.as_bytes());
    let _ = write_file_plain(
        &rdir.join("GC_VERDICT.txt"),
        format!("{verdict}\n").as_bytes(),
    );
    eprint!("{summary_text}");
    println!("{verdict}");
    0
}

pub fn slice_init(repo_arg: &str, vein_bin_opt: Option<&str>, vein_dir_opt: Option<&str>) -> i32 {
    let repo = match fs::canonicalize(repo_arg) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("ERROR: invalid --repo {repo_arg}: {err}");
            return 1;
        }
    };
    let run_dir = match create_private_temp_dir("kiln-gc-slice.") {
        Ok(d) => d,
        Err(err) => {
            eprintln!("ERROR: {err}");
            return 1;
        }
    };
    let trusted_tools_dir = run_dir.join("trusted-tools");
    if let Err(err) = fs::create_dir_all(&trusted_tools_dir) {
        eprintln!("ERROR: failed to create trusted-tools: {err}");
        return 1;
    }

    for (src_rel, dst_name, mode) in [
        ("tools/kiln-gc-score", "kiln-gc-score", 0o555u32),
        ("tools/kiln-decision-log", "kiln-decision-log", 0o555u32),
        (
            "workflows/prompts/gc-comment-sicko.md",
            "gc-comment-sicko.md",
            0o444u32,
        ),
    ] {
        if let Err(err) =
            copy_with_mode(&repo.join(src_rel), &trusted_tools_dir.join(dst_name), mode)
        {
            eprintln!("ERROR: {err}");
            return 1;
        }
    }

    let wc_rev = match run_cmd_capture(
        "jj",
        &["log", "-r", "@", "-n", "1", "--no-graph", "-T", "commit_id"],
        Some(&repo),
    ) {
        Ok((0, out, _)) if !out.trim().is_empty() => out.trim().to_owned(),
        Ok((_, _, err)) => {
            eprintln!("ERROR: jj log -r @ failed: {}", err.trim());
            return 1;
        }
        Err(err) => {
            eprintln!("ERROR: {err}");
            return 1;
        }
    };

    let wc_files = match run_cmd_capture("jj", &["diff", "-r", &wc_rev, "--name-only"], Some(&repo))
    {
        Ok((0, out, _)) => out,
        Ok((_, _, err)) => {
            eprintln!(
                "ERROR: jj diff -r {wc_rev} --name-only failed: {}",
                err.trim()
            );
            return 1;
        }
        Err(err) => {
            eprintln!("ERROR: {err}");
            return 1;
        }
    };
    let _ = write_file_plain(&run_dir.join("wc-files.txt"), wc_files.as_bytes());

    let target_rev = if !wc_files.trim().is_empty() {
        wc_rev
    } else {
        match run_cmd_capture(
            "jj",
            &[
                "log",
                "-r",
                "@-",
                "-n",
                "1",
                "--no-graph",
                "-T",
                "commit_id",
            ],
            Some(&repo),
        ) {
            Ok((0, out, _)) if !out.trim().is_empty() => out.trim().to_owned(),
            Ok((_, _, err)) => {
                eprintln!("ERROR: jj log -r @- failed: {}", err.trim());
                return 1;
            }
            Err(err) => {
                eprintln!("ERROR: {err}");
                return 1;
            }
        }
    };

    let scope_files_text = match run_cmd_capture(
        "jj",
        &["diff", "-r", &target_rev, "--name-only"],
        Some(&repo),
    ) {
        Ok((0, out, _)) => out,
        Ok((_, _, err)) => {
            eprintln!("ERROR: jj diff --name-only failed: {}", err.trim());
            return 1;
        }
        Err(err) => {
            eprintln!("ERROR: {err}");
            return 1;
        }
    };
    let diff_patch_text =
        match run_cmd_capture("jj", &["diff", "--git", "-r", &target_rev], Some(&repo)) {
            Ok((0, out, _)) => out,
            Ok((_, _, err)) => {
                eprintln!("ERROR: jj diff --git failed: {}", err.trim());
                return 1;
            }
            Err(err) => {
                eprintln!("ERROR: {err}");
                return 1;
            }
        };

    let scope_files_path = run_dir.join("scope-files.txt");
    let diff_file_path = run_dir.join("diff.patch");
    if let Err(err) = write_file_plain(&scope_files_path, scope_files_text.as_bytes()) {
        eprintln!("ERROR: {err}");
        return 1;
    }
    if let Err(err) = write_file_plain(&diff_file_path, diff_patch_text.as_bytes()) {
        eprintln!("ERROR: {err}");
        return 1;
    }

    let mut dirs: BTreeSet<String> = BTreeSet::new();
    let mut crates: BTreeSet<String> = BTreeSet::new();
    for raw in scope_files_text.lines() {
        let p = raw.trim();
        if let Some(rest) = p.strip_prefix("crates/")
            && let Some(dir_name) = rest.split('/').next()
            && !dir_name.is_empty()
        {
            let cdir = repo.join("crates").join(dir_name);
            if cdir.is_dir() {
                dirs.insert(cdir.to_string_lossy().into_owned());
                let toml_p = cdir.join("Cargo.toml");
                let pkg_name =
                    extract_toml_pkg_name(&toml_p).unwrap_or_else(|_| dir_name.to_owned());
                crates.insert(pkg_name);
            }
        }
    }

    let crates_vec: Vec<String> = crates.into_iter().collect();
    let dirs_vec: Vec<String> = dirs.into_iter().collect();
    let crates_body = if crates_vec.is_empty() {
        String::new()
    } else {
        format!("{}\n", crates_vec.join("\n"))
    };
    let dirs_body = if dirs_vec.is_empty() {
        String::new()
    } else {
        format!("{}\n", dirs_vec.join("\n"))
    };
    let _ = write_file_plain(&run_dir.join("touched-crates.txt"), crates_body.as_bytes());
    let _ = write_file_plain(
        &run_dir.join("touched-crate-dirs.txt"),
        dirs_body.as_bytes(),
    );

    let vein_bin = match resolve_or_build_vein(vein_bin_opt, vein_dir_opt) {
        Ok(b) => b,
        Err(err) => {
            eprintln!("ERROR: {err}");
            return 1;
        }
    };
    let _ = write_file_plain(
        &run_dir.join("vein-bin.txt"),
        format!("{}\n", vein_bin.display()).as_bytes(),
    );

    let score_status = tool_command(&trusted_tools_dir.join("kiln-gc-score"))
        .env("KILN_REPO_ROOT", &repo)
        .args(["measure", "--repo"])
        .arg(&repo)
        .arg("--vein-bin")
        .arg(&vein_bin)
        .arg("--scope-files")
        .arg(&scope_files_path)
        .arg("--out")
        .arg(run_dir.join("score-slice.json"))
        .output();
    match score_status {
        Ok(out) if out.status.success() => {}
        Ok(out) => {
            eprintln!(
                "ERROR: kiln-gc-score measure failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
            return 1;
        }
        Err(err) => {
            eprintln!("ERROR: failed to execute kiln-gc-score: {err}");
            return 1;
        }
    }

    let ctx = json!({
        "RUN_DIR": run_dir.to_string_lossy(),
        "TARGET_REV": target_rev,
        "SCOPE_FILES": scope_files_path.to_string_lossy(),
        "DIFF_FILE": diff_file_path.to_string_lossy(),
        "TRUSTED_TOOLS_DIR": trusted_tools_dir.to_string_lossy(),
        "VEIN_BIN": vein_bin.to_string_lossy(),
    });
    if let Err(err) = write_canonical_json_file(&run_dir.join("context.json"), &ctx, None) {
        eprintln!("ERROR: {err}");
        return 1;
    }

    println!("RUN_DIR={}", run_dir.display());
    println!("TARGET_REV={target_rev}");
    println!("SCOPE_FILES={}", scope_files_path.display());
    println!("DIFF_FILE={}", diff_file_path.display());
    println!("TRUSTED_TOOLS_DIR={}", trusted_tools_dir.display());
    println!("VEIN_BIN={}", vein_bin.display());
    0
}

pub fn slice_verify(repo_arg: &str, raw_stdin: &str) -> i32 {
    let repo = match fs::canonicalize(repo_arg) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("invalid --repo {repo_arg}: {err}");
            println!("SLICE_VERDICT=FAIL");
            return 0;
        }
    };

    let arms = match parse_merge_arms(raw_stdin) {
        Ok(a) => a,
        Err(err) => {
            eprintln!("invalid merged stdin JSON: {err}");
            println!("SLICE_VERDICT=FAIL");
            return 0;
        }
    };

    let vein_arm = arms.get("vein_slice").map(String::as_str).unwrap_or("");
    let run_dir = find_kv_in_text(vein_arm, "RUN_DIR").unwrap_or_default();
    let vein_status = find_kv_in_text(vein_arm, "SLICE_VEIN_SCAN").unwrap_or_default();
    let sicko_piped = arms
        .get("comment_sicko")
        .map(|s| s.trim().replace(['\t', '\n'], " "))
        .unwrap_or_default();
    let blast_piped = arms
        .get("blast_radius")
        .map(|s| s.trim().replace(['\t', '\n'], " "))
        .unwrap_or_default();

    if run_dir.is_empty() || !Path::new(&run_dir).is_dir() {
        eprintln!("missing or invalid RUN_DIR in merged slice input");
        println!("SLICE_VERDICT=FAIL");
        return 0;
    }
    let rdir = PathBuf::from(&run_dir);

    let crates: Vec<String> = fs::read_to_string(rdir.join("touched-crates.txt"))
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect();
    let mut pkg_args: Vec<String> = Vec::new();
    for c in &crates {
        pkg_args.push(String::from("-p"));
        pkg_args.push(c.clone());
    }
    if pkg_args.is_empty() {
        pkg_args.push(String::from("-p"));
        pkg_args.push(String::from("kiln-conformance"));
    }

    let mut test_cmd = Command::new("cargo");
    test_cmd.current_dir(&repo);
    configure_cargo_cmd(&mut test_cmd, &repo);
    test_cmd.args(["test", "--locked"]);
    test_cmd.args(&pkg_args);
    let (test_rc, test_log) = match test_cmd.output() {
        Ok(out) => {
            let mut combined = String::from_utf8_lossy(&out.stdout).into_owned();
            combined.push_str(&String::from_utf8_lossy(&out.stderr));
            (out.status.code().unwrap_or(1), combined)
        }
        Err(err) => (1, format!("failed to run cargo test: {err}\n")),
    };
    let _ = write_file_plain(&rdir.join("slice-verify.log"), test_log.as_bytes());

    let mut failures: Vec<String> = Vec::new();
    if test_rc != 0 {
        failures.push(format!("cargo_test:exit_{test_rc}"));
    }
    if vein_status != "PASS" {
        failures.push(format!(
            "slice_vein_scan:{}",
            if vein_status.is_empty() {
                "missing"
            } else {
                &vein_status
            }
        ));
    }

    let score_path = rdir.join("score-slice.json");
    if !is_non_symlink_nonempty_file(&score_path) {
        failures.push(String::from("missing:score-slice.json"));
    } else {
        match fs::read_to_string(&score_path)
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        {
            Some(sc) => {
                let err_cnt = sc
                    .get("work_done")
                    .and_then(|wd| wd.get("errors"))
                    .and_then(Value::as_u64);
                if err_cnt != Some(0) {
                    failures.push(String::from("score_slice:work_done_errors"));
                }
            }
            None => failures.push(String::from("invalid_json:score-slice.json")),
        }
    }

    let touched_dirs: Vec<String> = fs::read_to_string(rdir.join("touched-crate-dirs.txt"))
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect();
    let vein_path = rdir.join("vein-slice.json");
    if !is_non_symlink_nonempty_file(&vein_path) {
        failures.push(String::from("missing:vein-slice.json"));
    } else {
        match fs::read_to_string(&vein_path)
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        {
            Some(vj) => {
                if touched_dirs.is_empty() {
                    let ok_empty = vj
                        .as_object()
                        .is_some_and(crate::gc_tools::util::is_empty_vein_skip_object);
                    if !ok_empty {
                        failures.push(String::from("vein_slice:invalid_empty_skip_record"));
                    }
                } else if let Err(err) = validate_vein_report_value(&vj, false) {
                    failures.push(format!("vein_slice:{err}"));
                }
            }
            None => failures.push(String::from("invalid_json:vein-slice.json")),
        }
    }

    let read_trimmed =
        |p: PathBuf| -> String { fs::read_to_string(p).unwrap_or_default().trim().to_owned() };

    let sicko_val = read_trimmed(rdir.join("kiln-comment-sicko.verdict"));
    if sicko_val != "COMMENT_SICKO_VERDICT=PASS" {
        failures.push(format!(
            "comment_sicko_file:{}",
            if sicko_val.is_empty() {
                "empty"
            } else {
                &sicko_val
            }
        ));
    }
    if sicko_piped != "COMMENT_SICKO_VERDICT=PASS" {
        failures.push(format!(
            "comment_sicko_piped:{}",
            if sicko_piped.is_empty() {
                "empty"
            } else {
                &sicko_piped
            }
        ));
    }

    let blast_val = read_trimmed(rdir.join("kiln-blast-radius.verdict"));
    if blast_val != "BLAST_RADIUS_VERDICT=PASS" {
        failures.push(format!(
            "blast_radius_file:{}",
            if blast_val.is_empty() {
                "empty"
            } else {
                &blast_val
            }
        ));
    }
    if blast_piped != "BLAST_RADIUS_VERDICT=PASS" {
        failures.push(format!(
            "blast_radius_piped:{}",
            if blast_piped.is_empty() {
                "empty"
            } else {
                &blast_piped
            }
        ));
    }

    let verdict = if failures.is_empty() {
        "SLICE_VERDICT=PASS"
    } else {
        "SLICE_VERDICT=FAIL"
    };
    let mut summary_lines = vec![
        verdict.to_owned(),
        format!("run_dir={}", rdir.display()),
        format!("tested_args={}", pkg_args.join(" ")),
    ];
    if failures.is_empty() {
        summary_lines.push(String::from("gates=all_pass"));
    } else {
        summary_lines.push(format!("failures={}", failures.join(",")));
    }
    let summary_text = format!("{}\n", summary_lines.join("\n"));
    let _ = write_file_plain(&rdir.join("summary.txt"), summary_text.as_bytes());
    let _ = write_file_plain(
        &rdir.join("SLICE_VERDICT.txt"),
        format!("{verdict}\n").as_bytes(),
    );
    eprint!("{summary_text}");
    println!("{verdict}");
    0
}
