//! Direct zero-POSIX Rust stage subcommands for `kiln-gc` and `kiln-gc-slice` workflows.

use crate::gc_tools::decision_log;
use crate::gc_tools::util::{
    copy_with_mode, create_private_temp_dir, find_kv_in_text, is_executable_file,
    parse_cargo_test_summary, parse_merge_arms, path_to_posix, resolve_or_build_vein,
    resolve_worktree_gc_bin, run_cargo_capture, run_cmd_capture, tool_command,
    validate_owner_private_dir, verify_sha256_manifest, which_executable,
    write_canonical_json_file, write_file_plain, write_file_with_mode, write_sha256_manifest,
};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn extract_run_dir_from_stdin(
    raw_stdin: &str,
    require_trusted_arm: bool,
) -> Result<PathBuf, String> {
    let trimmed = raw_stdin.trim();
    if trimmed.starts_with('[') || trimmed.starts_with('{') {
        let arms = parse_merge_arms(trimmed)?;
        if let Some(tc) = arms.get("trusted_context")
            && let Some(rd) = find_kv_in_text(tc, "RUN_DIR")
        {
            return validate_owner_private_dir(Path::new(&rd), false);
        }
        if require_trusted_arm {
            return Err(String::from("missing trusted_context RUN_DIR on stdin"));
        }
        for val in arms.values() {
            if let Some(rd) = find_kv_in_text(val, "RUN_DIR") {
                return validate_owner_private_dir(Path::new(&rd), false);
            }
        }
        return Err(String::from("missing RUN_DIR in merged stdin"));
    }
    if require_trusted_arm {
        return Err(String::from(
            "expected JSON merge payload with trusted_context arm",
        ));
    }
    let rd = find_kv_in_text(raw_stdin, "RUN_DIR")
        .ok_or_else(|| String::from("missing RUN_DIR on stdin"))?;
    validate_owner_private_dir(Path::new(&rd), false)
}

fn resolve_pins_script(repo: &Path) -> Option<PathBuf> {
    let nu_path = repo.join("tests/import-pinned-source-pins.nu");
    if nu_path.is_file() {
        return Some(nu_path);
    }
    None
}

fn resolve_import_script(repo: &Path) -> Option<PathBuf> {
    let nu_path = repo.join("scripts/import-pinned-source.nu");
    if nu_path.is_file() {
        return Some(nu_path);
    }
    None
}

pub fn gc_preflight(repo_arg: &str) -> i32 {
    let repo = match fs::canonicalize(repo_arg) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("ERROR: invalid --repo {repo_arg}: {err}");
            return 1;
        }
    };
    let run_dir = match create_private_temp_dir("kiln-gc.") {
        Ok(d) => d,
        Err(err) => {
            eprintln!("ERROR: {err}");
            return 1;
        }
    };
    let run_base = run_dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("run");
    let run_id = format!("kiln-gc-{run_base}");
    let trusted_tools_dir = run_dir.join("trusted-tools");
    if let Err(err) = fs::create_dir_all(&trusted_tools_dir) {
        eprintln!("ERROR: failed to create trusted-tools: {err}");
        return 1;
    }

    let target_rev = match run_cmd_capture(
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

    if let Ok((0, out, _)) = run_cmd_capture(
        "jj",
        &[
            "log",
            "-r",
            "@",
            "-n",
            "1",
            "--no-graph",
            "-T",
            "change_id.shortest(8) ++ \" \" ++ commit_id ++ \"\\n\"",
        ],
        Some(&repo),
    ) {
        let _ = write_file_plain(&run_dir.join("baseline-rev.txt"), out.as_bytes());
    } else {
        let _ = write_file_plain(
            &run_dir.join("baseline-rev.txt"),
            format!("{target_rev}\n").as_bytes(),
        );
    }

    let mut hash_files = vec![
        repo.join("tools/kiln-gc-score"),
        repo.join("tools/kiln-decision-log"),
        repo.join("tools/kiln-underclass-review"),
        repo.join("workflows/prompts/gc-cross-audit.md"),
        repo.join("workflows/prompts/gc-comment-sicko.md"),
    ];
    if let Some(p) = resolve_pins_script(&repo) {
        hash_files.push(p);
    }
    if let Some(p) = resolve_import_script(&repo) {
        hash_files.push(p);
    }
    if let Err(err) = write_sha256_manifest(&run_dir.join("verifier-hashes.sha256"), &hash_files) {
        eprintln!("ERROR: failed to hash verifiers: {err}");
        return 1;
    }

    for (src_rel, dst_name, mode) in [
        ("tools/kiln-gc-score", "kiln-gc-score", 0o555u32),
        ("tools/kiln-decision-log", "kiln-decision-log", 0o555u32),
        (
            "tools/kiln-underclass-review",
            "kiln-underclass-review",
            0o555u32,
        ),
        (
            "workflows/prompts/gc-cross-audit.md",
            "gc-cross-audit.md",
            0o444u32,
        ),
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
    if let Some(pins) = resolve_pins_script(&repo)
        && let Some(fname) = pins.file_name()
    {
        let _ = copy_with_mode(&pins, &trusted_tools_dir.join(fname), 0o555);
    }

    let decisions_tsv = run_dir.join("decisions.tsv");
    if let Err(errs) = decision_log::start_log(&decisions_tsv, &run_id) {
        eprintln!("ERROR: decision log start failed: {}", errs.join("; "));
        return 1;
    }

    let kiln_bin = which_executable("kiln").or_else(|| {
        let dbg = repo.join("target/debug/kiln");
        is_executable_file(&dbg).then_some(dbg)
    });
    let doctor_status = if let Some(kbin) = kiln_bin {
        match Command::new(&kbin).args(["doctor", "--json"]).output() {
            Ok(out) => {
                let _ = write_file_plain(&run_dir.join("doctor.json"), &out.stdout);
                let _ = write_file_plain(&run_dir.join("doctor.err"), &out.stderr);
                if out.status.success() {
                    let ok = serde_json::from_slice::<Value>(&out.stdout)
                        .ok()
                        .and_then(|v| v.get("ok").and_then(Value::as_bool))
                        == Some(true);
                    if ok { "ok" } else { "failed" }
                } else {
                    "failed"
                }
            }
            Err(_) => "failed",
        }
    } else {
        "skipped"
    };
    let _ = write_file_plain(
        &run_dir.join("doctor-status.txt"),
        format!("DOCTOR_STATUS={doctor_status}\n").as_bytes(),
    );
    if doctor_status == "failed" {
        eprintln!(
            "kiln doctor reported failure; see {}/doctor.json",
            run_dir.display()
        );
        return 1;
    }

    let ctx = json!({
        "RUN_DIR": run_dir.to_string_lossy(),
        "RUN_ID": run_id,
        "TARGET_REV": target_rev,
        "BASELINE_REV": target_rev,
        "DECISIONS_TSV": decisions_tsv.to_string_lossy(),
        "TRUSTED_TOOLS_DIR": trusted_tools_dir.to_string_lossy(),
        "DOCTOR_STATUS": doctor_status,
    });
    if let Err(err) = write_canonical_json_file(&run_dir.join("context.json"), &ctx, None) {
        eprintln!("ERROR: {err}");
        return 1;
    }

    println!("RUN_DIR={}", run_dir.display());
    println!("RUN_ID={run_id}");
    println!("TARGET_REV={target_rev}");
    println!("DECISIONS_TSV={}", decisions_tsv.display());
    println!("TRUSTED_TOOLS_DIR={}", trusted_tools_dir.display());
    println!("DOCTOR_STATUS={doctor_status}");
    0
}

pub fn gc_audit_worktree(repo_arg: &str, raw_stdin: &str) -> i32 {
    let repo = match fs::canonicalize(repo_arg) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("ERROR: invalid --repo {repo_arg}: {err}");
            return 1;
        }
    };
    let run_dir = match extract_run_dir_from_stdin(raw_stdin, false) {
        Ok(d) => d,
        Err(err) => {
            eprintln!("ERROR: {err}");
            return 1;
        }
    };
    let gc_bin = match resolve_worktree_gc_bin(&repo) {
        Ok(b) => b,
        Err(err) => {
            eprintln!("ERROR: {err}");
            return 1;
        }
    };
    match tool_command(&gc_bin)
        .env("KILN_REPO_ROOT", &repo)
        .args(["scan", "--json"])
        .output()
    {
        Ok(out) if out.status.success() => {
            if let Err(err) = write_file_plain(&run_dir.join("worktree-gc.json"), &out.stdout) {
                eprintln!("ERROR: {err}");
                return 1;
            }
        }
        Ok(out) => {
            eprintln!(
                "ERROR: onix-worktree-gc scan failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
            return 1;
        }
        Err(err) => {
            eprintln!("ERROR: failed to execute onix-worktree-gc: {err}");
            return 1;
        }
    }
    println!("RUN_DIR={}", run_dir.display());
    println!("WORKTREE_SCAN=PASS");
    0
}

pub fn gc_audit_vein(
    repo_arg: &str,
    vein_bin_opt: Option<&str>,
    vein_dir_opt: Option<&str>,
    raw_stdin: &str,
) -> i32 {
    let repo = match fs::canonicalize(repo_arg) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("ERROR: invalid --repo {repo_arg}: {err}");
            return 1;
        }
    };
    let run_dir = match extract_run_dir_from_stdin(raw_stdin, false) {
        Ok(d) => d,
        Err(err) => {
            eprintln!("ERROR: {err}");
            return 1;
        }
    };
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

    let repo_s = repo.to_string_lossy().into_owned();
    match Command::new(&vein_bin)
        .args([
            "--json",
            "--min-jaccard",
            "0.40",
            "--max-matches",
            "40",
            &repo_s,
        ])
        .output()
    {
        Ok(out) if out.status.success() => {
            let _ = write_file_plain(&run_dir.join("vein-report.json"), &out.stdout);
        }
        Ok(out) => {
            eprintln!(
                "ERROR: vein --json failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
            return 1;
        }
        Err(err) => {
            eprintln!("ERROR: failed to run vein: {err}");
            return 1;
        }
    }

    match Command::new(&vein_bin)
        .args([
            "--extract",
            "--min-jaccard",
            "0.40",
            "--max-matches",
            "20",
            &repo_s,
        ])
        .output()
    {
        Ok(out) if out.status.success() => {
            let _ = write_file_plain(&run_dir.join("vein-extract-plan.txt"), &out.stdout);
        }
        Ok(out) => {
            eprintln!(
                "ERROR: vein --extract failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
            return 1;
        }
        Err(err) => {
            eprintln!("ERROR: failed to run vein --extract: {err}");
            return 1;
        }
    }

    println!("RUN_DIR={}", run_dir.display());
    println!("VEIN_BIN={}", vein_bin.display());
    println!("VEIN_SCAN=PASS");
    0
}

fn collect_rs_under(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        let Ok(rd) = fs::read_dir(&cur) else {
            continue;
        };
        for item in rd.flatten() {
            let p = item.path();
            let Ok(meta) = fs::symlink_metadata(&p) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                let name = item.file_name().to_string_lossy().into_owned();
                if !matches!(name.as_str(), "target" | ".git" | ".jj" | "node_modules") {
                    stack.push(p);
                }
            } else if meta.is_file() && p.extension().and_then(|e| e.to_str()) == Some("rs") {
                out.push(p);
            }
        }
    }
}

pub fn gc_audit_hygiene(repo_arg: &str, raw_stdin: &str) -> i32 {
    let repo = match fs::canonicalize(repo_arg) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("ERROR: invalid --repo {repo_arg}: {err}");
            return 1;
        }
    };
    let run_dir = match extract_run_dir_from_stdin(raw_stdin, false) {
        Ok(d) => d,
        Err(err) => {
            eprintln!("ERROR: {err}");
            return 1;
        }
    };

    let (rc, out, err) = match run_cargo_capture(
        &["check", "--locked", "--workspace", "--all-targets"],
        &repo,
        &repo,
    ) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("ERROR: {e}");
            return 1;
        }
    };
    let check_log = format!("{out}{err}");
    let _ = write_file_plain(
        &run_dir.join("cargo-check-before.log"),
        check_log.as_bytes(),
    );
    if rc != 0 {
        eprintln!("ERROR: cargo check failed with rc={rc}");
        return rc;
    }

    let mut all_rs = Vec::new();
    collect_rs_under(&repo.join("crates"), &mut all_rs);
    all_rs.sort();

    let mut allow_hits: Vec<String> = Vec::new();
    let mut god_files: Vec<(usize, String)> = Vec::new();

    for path in &all_rs {
        let rel = path
            .strip_prefix(&repo)
            .map(path_to_posix)
            .unwrap_or_else(|_| path_to_posix(path));
        let Ok(raw) = fs::read(path) else {
            continue;
        };
        let text = String::from_utf8_lossy(&raw);
        let loc = text.lines().count();
        if loc > 1500 {
            god_files.push((loc, rel.clone()));
        }
        let parts: Vec<&str> = rel.split('/').collect();
        if parts.len() >= 4 && parts.first() == Some(&"crates") && parts.get(2) == Some(&"src") {
            for (idx, line) in text.lines().enumerate() {
                if allow_hits.len() >= 80 {
                    break;
                }
                if line.contains("#[allow(")
                    || line.contains("#![allow(")
                    || line.contains("#[expect(")
                    || line.contains("#![expect(")
                {
                    allow_hits.push(format!("{rel}:{}:{line}", idx.saturating_add(1)));
                }
            }
        }
    }
    god_files.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

    let mut report = vec![String::from(
        "=== Production #[allow(...)] and #[expect(...)] counts ===",
    )];
    report.extend(allow_hits);
    report.push(String::from("=== Largest Rust files (>1500 LOC) ==="));
    for (loc, rel) in god_files.iter().take(40) {
        report.push(format!("{loc} {rel}"));
    }
    report.push(String::from(
        "=== Dead-code / unused warnings (cargo check) ===",
    ));
    for line in check_log
        .lines()
        .filter(|l| l.contains("warning:") || l.contains("dead_code") || l.contains("unused"))
        .take(80)
    {
        report.push(line.to_owned());
    }
    let _ = write_file_plain(
        &run_dir.join("hygiene-audit.txt"),
        format!("{}\n", report.join("\n")).as_bytes(),
    );

    println!("RUN_DIR={}", run_dir.display());
    println!("HYGIENE_AUDIT=PASS");
    0
}

pub fn gc_audit_conformance(repo_arg: &str, raw_stdin: &str) -> i32 {
    let repo = match fs::canonicalize(repo_arg) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("ERROR: invalid --repo {repo_arg}: {err}");
            return 1;
        }
    };
    let run_dir = match extract_run_dir_from_stdin(raw_stdin, false) {
        Ok(d) => d,
        Err(err) => {
            eprintln!("ERROR: {err}");
            return 1;
        }
    };

    let (ri_rc, ri_out, ri_err) = match run_cargo_capture(
        &[
            "test",
            "--locked",
            "-p",
            "kiln-conformance",
            "--test",
            "repo_invariants",
        ],
        &repo,
        &repo,
    ) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("ERROR: {e}");
            return 1;
        }
    };
    let _ = write_file_plain(
        &run_dir.join("repo-invariants-baseline.out"),
        ri_out.as_bytes(),
    );
    let _ = write_file_plain(
        &run_dir.join("repo-invariants-baseline.err"),
        ri_err.as_bytes(),
    );
    let summary = parse_cargo_test_summary(&ri_out);
    if ri_rc != 0 || summary.total_passed < 1 || summary.any_failed_status {
        eprintln!(
            "ERROR: repo_invariants baseline failed (rc={ri_rc}, passed={})",
            summary.total_passed
        );
        return 1;
    }

    let (c_rc, c_out, c_err) = match run_cargo_capture(
        &["test", "--locked", "-p", "kiln-conformance"],
        &repo,
        &repo,
    ) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("ERROR: {e}");
            return 1;
        }
    };
    let combined = format!("{c_out}{c_err}{ri_out}");
    let _ = write_file_plain(
        &run_dir.join("conformance-baseline.log"),
        combined.as_bytes(),
    );
    if c_rc != 0 {
        eprintln!("ERROR: kiln-conformance baseline failed with rc={c_rc}");
        return c_rc;
    }

    println!("RUN_DIR={}", run_dir.display());
    println!("CONFORMANCE_BASELINE=PASS");
    0
}

pub fn gc_mechanical_prepass(repo_arg: &str, raw_stdin: &str) -> i32 {
    let repo = match fs::canonicalize(repo_arg) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("ERROR: invalid --repo {repo_arg}: {err}");
            return 1;
        }
    };
    let run_dir = match extract_run_dir_from_stdin(raw_stdin, false) {
        Ok(d) => d,
        Err(err) => {
            eprintln!("ERROR: {err}");
            return 1;
        }
    };

    let ctx: Value = match fs::read_to_string(run_dir.join("context.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
    {
        Some(v) => v,
        None => {
            eprintln!("ERROR: failed to read context.json");
            return 1;
        }
    };
    let run_id = ctx.get("RUN_ID").and_then(Value::as_str).unwrap_or("");
    let target_rev = ctx.get("TARGET_REV").and_then(Value::as_str).unwrap_or("");
    let decisions_tsv = ctx
        .get("DECISIONS_TSV")
        .and_then(Value::as_str)
        .unwrap_or("");
    let trusted_tools_dir = ctx
        .get("TRUSTED_TOOLS_DIR")
        .and_then(Value::as_str)
        .unwrap_or("");

    let vein_bin = fs::read_to_string(run_dir.join("vein-bin.txt"))
        .unwrap_or_default()
        .trim()
        .to_owned();
    if !is_executable_file(Path::new(&vein_bin)) {
        eprintln!("ERROR: invalid vein-bin.txt: {vein_bin}");
        return 1;
    }
    let cargo_before = run_dir.join("cargo-before.log");
    if !cargo_before.is_file() {
        eprintln!("ERROR: missing cargo-before.log");
        return 1;
    }

    let score_tool = Path::new(trusted_tools_dir).join("kiln-gc-score");
    match tool_command(&score_tool)
        .env("KILN_REPO_ROOT", &repo)
        .args(["measure", "--repo"])
        .arg(&repo)
        .args(["--vein-bin", &vein_bin, "--cargo-log"])
        .arg(&cargo_before)
        .arg("--out")
        .arg(run_dir.join("score-before.json"))
        .output()
    {
        Ok(out) if out.status.success() => {}
        Ok(out) => {
            eprintln!(
                "ERROR: baseline kiln-gc-score measure failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
            return 1;
        }
        Err(err) => {
            eprintln!("ERROR: failed to run kiln-gc-score: {err}");
            return 1;
        }
    }

    let gc_bin = match resolve_worktree_gc_bin(&repo) {
        Ok(b) => b,
        Err(err) => {
            eprintln!("ERROR: {err}");
            return 1;
        }
    };
    match tool_command(&gc_bin)
        .env("KILN_REPO_ROOT", &repo)
        .args(["scan", "--apply", "--json"])
        .output()
    {
        Ok(out) if out.status.success() => {
            let _ = write_file_plain(&run_dir.join("worktree-prune.json"), &out.stdout);
        }
        Ok(out) => {
            eprintln!(
                "ERROR: onix-worktree-gc scan --apply failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
            return 1;
        }
        Err(err) => {
            eprintln!("ERROR: failed to execute onix-worktree-gc: {err}");
            return 1;
        }
    }

    let plan_txt = fs::read_to_string(run_dir.join("vein-extract-plan.txt")).unwrap_or_default();
    let vein_hits = plan_txt
        .lines()
        .filter(|l| l.contains("Auto") || l.contains("same-file") || l.contains("Extract"))
        .count();
    let _ = write_file_plain(
        &run_dir.join("mechanical-prepass.txt"),
        format!("worktree_prune=applied\nvein_extract_plan_hits={vein_hits}\n").as_bytes(),
    );

    let decision_tool = Path::new(trusted_tools_dir).join("kiln-decision-log");
    let evidence = format!(
        "{}/worktree-prune.json;vein_hits={vein_hits}",
        run_dir.display()
    );
    match tool_command(&decision_tool)
        .env("KILN_REPO_ROOT", &repo)
        .args([
            "append",
            decisions_tsv,
            "mechanical-prepass",
            "worktree-prune-and-vein-plan-count",
            "apply safe worktree cleanup and inspect vein dry-run plan before agent passes",
            &evidence,
            "applied",
        ])
        .output()
    {
        Ok(out) if out.status.success() => {}
        Ok(out) => {
            eprintln!(
                "ERROR: kiln-decision-log append failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
            return 1;
        }
        Err(err) => {
            eprintln!("ERROR: failed to execute kiln-decision-log: {err}");
            return 1;
        }
    }

    println!("RUN_DIR={}", run_dir.display());
    println!("RUN_ID={run_id}");
    println!("TARGET_REV={target_rev}");
    println!("DECISIONS_TSV={decisions_tsv}");
    println!("TRUSTED_TOOLS_DIR={trusted_tools_dir}");
    println!("VEIN_BIN={vein_bin}");
    0
}

pub fn gc_snapshot_diff(repo_arg: &str, raw_stdin: &str) -> i32 {
    let repo = match fs::canonicalize(repo_arg) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("ERROR: invalid --repo {repo_arg}: {err}");
            return 1;
        }
    };
    let run_dir = match extract_run_dir_from_stdin(raw_stdin, true) {
        Ok(d) => d,
        Err(err) => {
            eprintln!("ERROR: {err}");
            return 1;
        }
    };

    let ctx: Value = match fs::read_to_string(run_dir.join("context.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
    {
        Some(v) => v,
        None => {
            eprintln!("ERROR: failed to read context.json");
            return 1;
        }
    };
    let run_id = ctx.get("RUN_ID").and_then(Value::as_str).unwrap_or("");
    let baseline_rev = ctx
        .get("BASELINE_REV")
        .and_then(Value::as_str)
        .unwrap_or("");
    let decisions_tsv = ctx
        .get("DECISIONS_TSV")
        .and_then(Value::as_str)
        .unwrap_or("");
    let trusted_tools_dir = ctx
        .get("TRUSTED_TOOLS_DIR")
        .and_then(Value::as_str)
        .unwrap_or("");

    let post_agent_rev = match run_cmd_capture(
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

    let files_out = match run_cmd_capture(
        "jj",
        &[
            "diff",
            "--from",
            baseline_rev,
            "--to",
            &post_agent_rev,
            "--name-only",
        ],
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
    let diff_out = match run_cmd_capture(
        "jj",
        &[
            "diff",
            "--git",
            "--from",
            baseline_rev,
            "--to",
            &post_agent_rev,
        ],
        Some(&repo),
    ) {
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

    let _ = write_file_with_mode(
        &run_dir.join("post-agent-rev.txt"),
        format!("{post_agent_rev}\n").as_bytes(),
        0o444,
    );
    let files_path = run_dir.join("post-agent-files.txt");
    let diff_path = run_dir.join("post-agent.diff");
    let _ = write_file_with_mode(&files_path, files_out.as_bytes(), 0o444);
    let _ = write_file_with_mode(&diff_path, diff_out.as_bytes(), 0o444);

    println!("RUN_DIR={}", run_dir.display());
    println!("RUN_ID={run_id}");
    println!("TARGET_REV={post_agent_rev}");
    println!("FROM_REV={baseline_rev}");
    println!("TO_REV={post_agent_rev}");
    println!("DIFF_FILE={}", diff_path.display());
    println!("SCOPE_FILES={}", files_path.display());
    println!("DECISIONS_TSV={decisions_tsv}");
    println!("TRUSTED_TOOLS_DIR={trusted_tools_dir}");
    0
}

pub fn gc_post_verify(
    repo_arg: &str,
    vein_bin_opt: Option<&str>,
    vein_dir_opt: Option<&str>,
    raw_stdin: &str,
) -> i32 {
    let repo = match fs::canonicalize(repo_arg) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("ERROR: invalid --repo {repo_arg}: {err}");
            return 1;
        }
    };
    let arms = match parse_merge_arms(raw_stdin) {
        Ok(a) => a,
        Err(err) => {
            eprintln!("ERROR: {err}");
            return 1;
        }
    };
    let Some(run_dir_str) = arms
        .get("trusted_context")
        .and_then(|v| find_kv_in_text(v, "RUN_DIR"))
    else {
        eprintln!("ERROR: missing trusted_context RUN_DIR");
        return 1;
    };
    let run_dir = match validate_owner_private_dir(Path::new(&run_dir_str), false) {
        Ok(d) => d,
        Err(err) => {
            eprintln!("ERROR: {err}");
            return 1;
        }
    };

    let sicko_piped = arms
        .get("comment_sicko")
        .map(|s| s.trim().replace(['\t', '\n'], " "))
        .unwrap_or_default();
    let _ = write_file_plain(
        &run_dir.join("comment-sicko-piped.verdict"),
        format!("{sicko_piped}\n").as_bytes(),
    );

    let ctx: Value = match fs::read_to_string(run_dir.join("context.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
    {
        Some(v) => v,
        None => {
            eprintln!("ERROR: failed to read context.json");
            return 1;
        }
    };
    let run_id = ctx.get("RUN_ID").and_then(Value::as_str).unwrap_or("");
    let baseline_rev = ctx
        .get("BASELINE_REV")
        .and_then(Value::as_str)
        .unwrap_or("");
    let decisions_tsv = ctx
        .get("DECISIONS_TSV")
        .and_then(Value::as_str)
        .unwrap_or("");
    let trusted_tools_dir = ctx
        .get("TRUSTED_TOOLS_DIR")
        .and_then(Value::as_str)
        .unwrap_or("");

    let vein_from_file = fs::read_to_string(run_dir.join("vein-bin.txt"))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let vein_bin =
        match resolve_or_build_vein(vein_bin_opt.or(vein_from_file.as_deref()), vein_dir_opt) {
            Ok(b) => b,
            Err(err) => {
                eprintln!("ERROR: {err}");
                return 1;
            }
        };

    let post_agent_rev = fs::read_to_string(run_dir.join("post-agent-rev.txt"))
        .unwrap_or_default()
        .trim()
        .to_owned();
    if post_agent_rev.is_empty() {
        eprintln!("ERROR: missing post-agent-rev.txt");
        return 1;
    }

    let check_rev_eq = |stage: &str| -> Result<(), String> {
        let (rc, out, _) = run_cmd_capture(
            "jj",
            &["log", "-r", "@", "-n", "1", "--no-graph", "-T", "commit_id"],
            Some(&repo),
        )?;
        if rc != 0 || out.trim() != post_agent_rev {
            return Err(format!(
                "checkout mutated {stage}: expected {post_agent_rev}, got {}",
                out.trim()
            ));
        }
        Ok(())
    };
    if let Err(err) = check_rev_eq("before post-gc verify") {
        eprintln!("{err}");
        return 1;
    }

    match verify_sha256_manifest(&run_dir.join("verifier-hashes.sha256"), Some(&repo)) {
        Ok(()) => {
            let _ = write_file_plain(&run_dir.join("verifier-check.log"), b"verifier_hashes=ok\n");
        }
        Err(err) => {
            let _ = write_file_plain(
                &run_dir.join("verifier-check.log"),
                format!("verifier_hashes=FAILED: {err}\n").as_bytes(),
            );
            eprintln!("ERROR: {err}");
            return 1;
        }
    }

    let mut verify_log = String::new();
    let (chk_rc, chk_out, chk_err) = match run_cargo_capture(
        &["check", "--locked", "--workspace", "--all-targets"],
        &repo,
        &repo,
    ) {
        Ok(r) => r,
        Err(err) => {
            eprintln!("ERROR: {err}");
            return 1;
        }
    };
    let chk_combined = format!("{chk_out}{chk_err}");
    let _ = write_file_plain(
        &run_dir.join("cargo-check-after.log"),
        chk_combined.as_bytes(),
    );
    verify_log.push_str(&chk_combined);
    if chk_rc != 0 {
        let _ = write_file_plain(&run_dir.join("post-gc-verify.log"), verify_log.as_bytes());
        eprintln!("ERROR: post-gc cargo check failed");
        return chk_rc;
    }

    let (ri_rc, ri_out, ri_err) = match run_cargo_capture(
        &[
            "test",
            "--locked",
            "-p",
            "kiln-conformance",
            "--test",
            "repo_invariants",
        ],
        &repo,
        &repo,
    ) {
        Ok(r) => r,
        Err(err) => {
            eprintln!("ERROR: {err}");
            return 1;
        }
    };
    let _ = write_file_plain(
        &run_dir.join("repo-invariants-after.out"),
        ri_out.as_bytes(),
    );
    let _ = write_file_plain(
        &run_dir.join("repo-invariants-after.err"),
        ri_err.as_bytes(),
    );
    verify_log.push_str(&ri_out);
    verify_log.push_str(&ri_err);
    let ri_summary = parse_cargo_test_summary(&ri_out);
    if ri_rc != 0 || ri_summary.total_passed < 1 || ri_summary.any_failed_status {
        let _ = write_file_plain(&run_dir.join("post-gc-verify.log"), verify_log.as_bytes());
        eprintln!("ERROR: post-gc repo_invariants failed");
        return 1;
    }

    let (conf_rc, conf_out, conf_err) = match run_cargo_capture(
        &["test", "--locked", "-p", "kiln-conformance"],
        &repo,
        &repo,
    ) {
        Ok(r) => r,
        Err(err) => {
            eprintln!("ERROR: {err}");
            return 1;
        }
    };
    verify_log.push_str(&conf_out);
    verify_log.push_str(&conf_err);
    if conf_rc != 0 {
        let _ = write_file_plain(&run_dir.join("post-gc-verify.log"), verify_log.as_bytes());
        eprintln!("ERROR: post-gc kiln-conformance failed");
        return conf_rc;
    }

    if let Some(pins) = resolve_pins_script(&repo) {
        let pins_str = pins.to_string_lossy().into_owned();
        match run_cmd_capture("nu", &[&pins_str], Some(&repo)) {
            Ok((0, pout, perr)) => {
                verify_log.push_str(&pout);
                verify_log.push_str(&perr);
            }
            Ok((prc, pout, perr)) => {
                verify_log.push_str(&pout);
                verify_log.push_str(&perr);
                let _ =
                    write_file_plain(&run_dir.join("post-gc-verify.log"), verify_log.as_bytes());
                eprintln!("ERROR: pinned source pins check failed with rc={prc}");
                return prc;
            }
            Err(err) => {
                eprintln!("ERROR: failed to execute pinned source pins check: {err}");
                return 1;
            }
        }
    }
    let _ = write_file_plain(&run_dir.join("post-gc-verify.log"), verify_log.as_bytes());

    let repo_s = repo.to_string_lossy().into_owned();
    match Command::new(&vein_bin)
        .args([
            "--json",
            "--min-jaccard",
            "0.40",
            "--max-matches",
            "40",
            &repo_s,
        ])
        .output()
    {
        Ok(out) if out.status.success() => {
            let _ = write_file_plain(&run_dir.join("vein-after.json"), &out.stdout);
        }
        _ => {
            eprintln!("ERROR: post-gc vein scan failed");
            return 1;
        }
    }

    let score_tool = Path::new(trusted_tools_dir).join("kiln-gc-score");
    if !tool_command(&score_tool)
        .env("KILN_REPO_ROOT", &repo)
        .args(["measure", "--repo"])
        .arg(&repo)
        .arg("--vein-bin")
        .arg(&vein_bin)
        .arg("--cargo-log")
        .arg(run_dir.join("cargo-check-after.log"))
        .arg("--out")
        .arg(run_dir.join("score-after.json"))
        .output()
        .is_ok_and(|o| o.status.success())
    {
        eprintln!("ERROR: post-gc kiln-gc-score measure failed");
        return 1;
    }

    if let Err(err) = check_rev_eq("during post-gc verify") {
        eprintln!("{err}");
        return 1;
    }

    let changed_files =
        fs::read_to_string(run_dir.join("post-agent-files.txt")).unwrap_or_default();
    let mut cmp_cmd = tool_command(&score_tool);
    cmp_cmd
        .env("KILN_REPO_ROOT", &repo)
        .arg("compare")
        .arg(run_dir.join("score-before.json"))
        .arg(run_dir.join("score-after.json"))
        .arg("--strict");
    if changed_files.trim().is_empty() {
        cmp_cmd.arg("--allow-no-op");
    }
    let (compare_rc, cmp_stdout) = match cmp_cmd.output() {
        Ok(out) => (
            out.status.code().unwrap_or(1),
            String::from_utf8_lossy(&out.stdout).into_owned(),
        ),
        Err(err) => (1, format!("error: {err}\n")),
    };
    let delta_path = run_dir.join("score-delta.json");
    let _ = write_file_plain(&delta_path, cmp_stdout.as_bytes());

    let result_tag = if compare_rc == 0 { "pass" } else { "fail" };
    let decision_tool = Path::new(trusted_tools_dir).join("kiln-decision-log");
    let delta_str = delta_path.to_string_lossy().into_owned();
    let _ = tool_command(&decision_tool)
        .env("KILN_REPO_ROOT", &repo)
        .args([
            "append",
            decisions_tsv,
            "post-gc-verify",
            "strict-score-gate",
            "verify verifier hashes, workspace check, repo_invariants, kiln-conformance, pinned pins, frozen rev, and strict gc score delta",
            &delta_str,
            result_tag,
        ])
        .output();

    if compare_rc != 0 {
        eprint!("{cmp_stdout}");
        return compare_rc;
    }

    let manifest = json!({
        "run_id": run_id,
        "run_dir": run_dir.to_string_lossy(),
        "from_rev": baseline_rev,
        "to_rev": post_agent_rev,
        "diff_file": run_dir.join("post-agent.diff").to_string_lossy(),
        "scope_files": run_dir.join("post-agent-files.txt").to_string_lossy(),
        "decisions_tsv": decisions_tsv,
        "required_logs": [
            run_dir.join("verifier-check.log").to_string_lossy(),
            run_dir.join("cargo-check-before.log").to_string_lossy(),
            run_dir.join("cargo-check-after.log").to_string_lossy(),
            run_dir.join("conformance-baseline.log").to_string_lossy(),
            run_dir.join("post-gc-verify.log").to_string_lossy(),
            run_dir.join("score-before.json").to_string_lossy(),
            run_dir.join("score-after.json").to_string_lossy(),
            run_dir.join("score-delta.json").to_string_lossy(),
            run_dir.join("comment-sicko-report.md").to_string_lossy(),
            run_dir.join("kiln-comment-sicko.verdict").to_string_lossy(),
        ],
    });
    let manifest_path = run_dir.join("evidence-manifest.json");
    if let Err(err) = write_canonical_json_file(&manifest_path, &manifest, None) {
        eprintln!("ERROR: {err}");
        return 1;
    }

    println!("RUN_DIR={}", run_dir.display());
    println!("RUN_ID={run_id}");
    println!("TARGET_REV={post_agent_rev}");
    println!("FROM_REV={baseline_rev}");
    println!("TO_REV={post_agent_rev}");
    println!("DIFF_FILE={}/post-agent.diff", run_dir.display());
    println!("SCOPE_FILES={}/post-agent-files.txt", run_dir.display());
    println!("EVIDENCE_MANIFEST={}", manifest_path.display());
    println!("DECISIONS_TSV={decisions_tsv}");
    println!("TRUSTED_TOOLS_DIR={trusted_tools_dir}");
    0
}

pub fn slice_vein(vein_bin_opt: Option<&str>, vein_dir_opt: Option<&str>, raw_stdin: &str) -> i32 {
    let run_dir = match extract_run_dir_from_stdin(raw_stdin, false) {
        Ok(d) => d,
        Err(err) => {
            eprintln!("ERROR: {err}");
            return 1;
        }
    };
    let stdin_vein = find_kv_in_text(raw_stdin, "VEIN_BIN");
    let file_vein = fs::read_to_string(run_dir.join("vein-bin.txt"))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let vein_bin = match resolve_or_build_vein(
        vein_bin_opt
            .or(stdin_vein.as_deref())
            .or(file_vein.as_deref()),
        vein_dir_opt,
    ) {
        Ok(b) => b,
        Err(err) => {
            eprintln!("ERROR: {err}");
            return 1;
        }
    };

    let crate_dirs: Vec<String> = fs::read_to_string(run_dir.join("touched-crate-dirs.txt"))
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect();

    let out_path = run_dir.join("vein-slice.json");
    if crate_dirs.is_empty() {
        let _ = write_file_plain(
            &out_path,
            b"{\"matches\":[],\"scope\":\"no_touched_crates\",\"skipped\":true}\n",
        );
    } else {
        match Command::new(&vein_bin)
            .args([
                "--json",
                "--include-same-repo",
                "--min-jaccard",
                "0.40",
                "--max-matches",
                "20",
            ])
            .args(&crate_dirs)
            .output()
        {
            Ok(out) if out.status.success() => {
                let _ = write_file_plain(&out_path, &out.stdout);
            }
            Ok(out) => {
                eprintln!(
                    "ERROR: scoped vein scan failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                );
                return 1;
            }
            Err(err) => {
                eprintln!("ERROR: failed to execute vein: {err}");
                return 1;
            }
        }
    }

    println!("RUN_DIR={}", run_dir.display());
    println!("SLICE_VEIN_SCAN=PASS");
    0
}

pub fn cmd_fail(label: &str, stdout_line: Option<&str>) -> i32 {
    if let Some(line) = stdout_line {
        println!("{line}");
    }
    eprintln!("{label}");
    1
}
