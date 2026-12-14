//! Pure-Rust helpers for `kiln-comment-sicko` and `kiln-cross-audit`.

use crate::gc_tools::util::{
    canonicalize_safe_repo_file, find_kv_in_text, is_non_symlink_file,
    is_non_symlink_nonempty_file, parse_kv_or_json_context, parse_merge_arms, resolve_jj_commit_id,
    resolve_or_create_run_dir, run_cmd_capture, tool_command, validate_owner_private_dir,
    write_canonical_json_file, write_file_plain,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

fn line_matches_comment_sicko_scan(line: &str) -> bool {
    let bytes = line.as_bytes();
    let mut i = 0usize;
    while let Some(&b) = bytes.get(i) {
        if b == b'#' {
            let mut p = i.saturating_add(1);
            if bytes.get(p) == Some(&b'!') {
                p = p.saturating_add(1);
            }
            if bytes.get(p) == Some(&b'[') {
                let tail = line.get(p.saturating_add(1)..).unwrap_or("");
                if tail.starts_with("allow(") || tail.starts_with("expect(") {
                    return true;
                }
            }
        } else if b == b'/' && bytes.get(i.saturating_add(1)) == Some(&b'/') {
            let after = line.get(i.saturating_add(2)..).unwrap_or("").trim_start();
            for marker in [
                "SAFETY",
                "IMPORTANT",
                "HACK",
                "WORKAROUND",
                "FIXME",
                "do not remove",
            ] {
                if after.starts_with(marker) {
                    return true;
                }
            }
        }
        i = i.saturating_add(1);
    }
    false
}

pub fn comment_sicko_init(repo_arg: &str, raw_stdin: &str) -> i32 {
    let repo = match fs::canonicalize(repo_arg) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("ERROR: invalid --repo {repo_arg}: {err}");
            return 1;
        }
    };
    const ALLOWED: &[&str] = &[
        "RUN_DIR",
        "TARGET_REV",
        "FROM_REV",
        "TO_REV",
        "DIFF_FILE",
        "SCOPE_FILES",
        "DECISIONS_TSV",
        "TRUSTED_TOOLS_DIR",
    ];
    let ctx = parse_kv_or_json_context(raw_stdin, ALLOWED);
    let (run_dir, standalone) = match resolve_or_create_run_dir(&ctx, "kiln-comment-sicko.") {
        Ok(pair) => pair,
        Err(err) => {
            eprintln!("ERROR: {err}");
            return 1;
        }
    };

    let from_rev = ctx.get("FROM_REV").cloned().unwrap_or_default();
    let to_rev = ctx.get("TO_REV").cloned().unwrap_or_default();
    let parent_diff_file = ctx.get("DIFF_FILE").cloned().unwrap_or_default();
    let scope_files_arg = ctx.get("SCOPE_FILES").cloned().unwrap_or_default();

    let scope_rev = if !from_rev.is_empty() && !to_rev.is_empty() {
        format!("{from_rev}..{to_rev}")
    } else if let Some(tr) = ctx.get("TARGET_REV").filter(|s| !s.is_empty()) {
        tr.clone()
    } else {
        match resolve_jj_commit_id(&repo, "@") {
            Ok(id) => id,
            Err(err) => {
                eprintln!("ERROR: {err}");
                return 1;
            }
        }
    };

    let diff_file = run_dir.join("comment-sicko-scope.diff");
    let diff_text = if !parent_diff_file.is_empty() {
        let pdf = Path::new(&parent_diff_file);
        if !is_non_symlink_file(pdf) {
            eprintln!("ERROR: invalid parent DIFF_FILE: {}", pdf.display());
            return 1;
        }
        match fs::read(pdf) {
            Ok(b) => String::from_utf8_lossy(&b).into_owned(),
            Err(err) => {
                eprintln!("ERROR: failed to read parent DIFF_FILE: {err}");
                return 1;
            }
        }
    } else if !from_rev.is_empty() && !to_rev.is_empty() {
        match run_cmd_capture(
            "jj",
            &["diff", "--from", &from_rev, "--to", &to_rev, "--git"],
            Some(&repo),
        ) {
            Ok((0, out, _)) => out,
            Ok((_, _, err)) => {
                eprintln!(
                    "ERROR: jj diff --from {from_rev} --to {to_rev} --git failed: {}",
                    err.trim()
                );
                return 1;
            }
            Err(err) => {
                eprintln!("ERROR: {err}");
                return 1;
            }
        }
    } else {
        match run_cmd_capture("jj", &["diff", "-r", &scope_rev, "--git"], Some(&repo)) {
            Ok((0, out, _)) => out,
            Ok((_, _, err)) => {
                eprintln!("ERROR: jj diff -r {scope_rev} --git failed: {}", err.trim());
                return 1;
            }
            Err(err) => {
                eprintln!("ERROR: {err}");
                return 1;
            }
        }
    };

    if let Err(err) = write_file_plain(&diff_file, diff_text.as_bytes()) {
        eprintln!("ERROR: {err}");
        return 1;
    }

    let names_out = if !from_rev.is_empty() && !to_rev.is_empty() {
        match run_cmd_capture(
            "jj",
            &["diff", "--from", &from_rev, "--to", &to_rev, "--name-only"],
            Some(&repo),
        ) {
            Ok((0, out, _)) => out,
            Ok((_, _, err)) => {
                eprintln!(
                    "ERROR: jj diff --from {from_rev} --to {to_rev} --name-only failed: {}",
                    err.trim()
                );
                return 1;
            }
            Err(err) => {
                eprintln!("ERROR: {err}");
                return 1;
            }
        }
    } else {
        match run_cmd_capture(
            "jj",
            &["diff", "-r", &scope_rev, "--name-only"],
            Some(&repo),
        ) {
            Ok((0, out, _)) => out,
            Ok((_, _, err)) => {
                eprintln!(
                    "ERROR: jj diff -r {scope_rev} --name-only failed: {}",
                    err.trim()
                );
                return 1;
            }
            Err(err) => {
                eprintln!("ERROR: {err}");
                return 1;
            }
        }
    };

    let auth_names: Vec<String> = names_out
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect();
    if !diff_text.trim().is_empty() && auth_names.is_empty() {
        eprintln!(
            "ERROR: diff is non-empty but authoritative jj diff --name-only for {scope_rev} returned 0 files"
        );
        return 1;
    }

    let auth_rs: BTreeSet<String> = auth_names
        .iter()
        .filter(|r| r.ends_with(".rs"))
        .filter_map(|r| canonicalize_safe_repo_file(&repo, r))
        .collect();

    let targets: Vec<String> = if !scope_files_arg.is_empty() {
        let sf_path = Path::new(&scope_files_arg);
        if !is_non_symlink_file(sf_path) {
            eprintln!("ERROR: SCOPE_FILES does not exist: {}", sf_path.display());
            return 1;
        }
        let sf_text = match fs::read_to_string(sf_path) {
            Ok(t) => t,
            Err(err) => {
                eprintln!("ERROR: failed to read SCOPE_FILES: {err}");
                return 1;
            }
        };
        let sf_rs: BTreeSet<String> = sf_text
            .lines()
            .map(str::trim)
            .filter(|l| l.ends_with(".rs"))
            .filter_map(|r| canonicalize_safe_repo_file(&repo, r))
            .collect();
        let missing: Vec<&String> = auth_rs.difference(&sf_rs).collect();
        if !missing.is_empty() {
            eprintln!(
                "ERROR: SCOPE_FILES inconsistent with authoritative diff for {scope_rev}: missing Rust targets {missing:?}"
            );
            return 1;
        }
        sf_rs.into_iter().collect()
    } else {
        auth_rs.into_iter().collect()
    };

    let targets_file = run_dir.join("comment-sicko-targets.txt");
    let targets_body = if targets.is_empty() {
        String::new()
    } else {
        format!("{}\n", targets.join("\n"))
    };
    if let Err(err) = write_file_plain(&targets_file, targets_body.as_bytes()) {
        eprintln!("ERROR: {err}");
        return 1;
    }

    let scan_file = run_dir.join("comment-sicko-scan.txt");
    let mut scan_lines = vec![String::from("=== Scoped Suppression & Comment Scan ===")];
    for rel in &targets {
        let full = repo.join(rel);
        let bytes = match fs::read(&full) {
            Ok(b) => b,
            Err(err) => {
                eprintln!("ERROR: failed to read {rel}: {err}");
                return 1;
            }
        };
        let text = String::from_utf8_lossy(&bytes);
        for (idx, line) in text.lines().enumerate() {
            if line_matches_comment_sicko_scan(line) {
                scan_lines.push(format!("{rel}:{}:{line}", idx.saturating_add(1)));
            }
        }
    }
    if let Err(err) = write_file_plain(
        &scan_file,
        format!("{}\n", scan_lines.join("\n")).as_bytes(),
    ) {
        eprintln!("ERROR: {err}");
        return 1;
    }

    let report_file = run_dir.join("comment-sicko-report.md");
    let scope_empty = if targets.is_empty() { 1 } else { 0 };
    let manifest = json!({
        "workflow": "kiln-comment-sicko",
        "run_dir": run_dir.to_string_lossy(),
        "scope_rev": scope_rev,
        "scope_empty": scope_empty,
        "target_count": targets.len(),
        "targets": targets,
        "diff_file": diff_file.to_string_lossy(),
        "scan_file": scan_file.to_string_lossy(),
        "targets_file": targets_file.to_string_lossy(),
        "report_file": report_file.to_string_lossy(),
    });
    if let Err(err) =
        write_canonical_json_file(&run_dir.join("comment-sicko-context.json"), &manifest, None)
    {
        eprintln!("ERROR: {err}");
        return 1;
    }
    if standalone {
        let env_txt = format!(
            "RUN_DIR={}\nSCOPE_REV={scope_rev}\nSCOPE_EMPTY={scope_empty}\nTARGET_COUNT={}\n",
            run_dir.display(),
            targets.len()
        );
        let _ = write_file_plain(&run_dir.join("context.env"), env_txt.as_bytes());
    }

    println!("RUN_DIR={}", run_dir.display());
    println!("SCOPE_REV={scope_rev}");
    println!("SCOPE_EMPTY={scope_empty}");
    println!("TARGET_COUNT={}", targets.len());
    println!("DIFF_FILE={}", diff_file.display());
    println!("SCAN_FILE={}", scan_file.display());
    println!("TARGETS_FILE={}", targets_file.display());
    println!("REPORT_FILE={}", report_file.display());
    0
}

fn parse_disposition_line(line: &str) -> Option<(String, String)> {
    let trimmed = line.trim();
    let rest = trimmed.strip_prefix('-')?;
    let rest = rest.trim_start();
    let rest = rest.strip_prefix("TARGET:")?;
    let rest = rest.trim_start();
    let (path, after_arrow) = if let Some(after_tick) = rest.strip_prefix('`') {
        let (p, tail) = after_tick.split_once('`')?;
        let tail = tail.trim_start();
        let after = tail.strip_prefix("->")?.trim();
        (p, after)
    } else {
        let (p, tail) = rest.split_once("->")?;
        let p = p.trim();
        if p.is_empty() || p.contains(char::is_whitespace) {
            return None;
        }
        (p, tail.trim())
    };
    if matches!(after_arrow, "CLEAN" | "MUST_KILL") && !path.is_empty() {
        Some((path.to_owned(), after_arrow.to_owned()))
    } else {
        None
    }
}

pub fn comment_sicko_verify(raw_stdin: &str) -> i32 {
    let arms = match parse_merge_arms(raw_stdin) {
        Ok(a) => a,
        Err(err) => {
            eprintln!("comment-sicko verify error: {err}");
            println!("COMMENT_SICKO_VERDICT=FAIL");
            return 0;
        }
    };
    let Some(trusted_text) = arms.get("trusted_context") else {
        eprintln!("comment-sicko verify error: missing trusted_context arm in merge payload");
        println!("COMMENT_SICKO_VERDICT=FAIL");
        return 0;
    };
    let agent_text = arms.get("agent_output").map(String::as_str).unwrap_or("");

    let Some(run_dir_val) = find_kv_in_text(trusted_text, "RUN_DIR") else {
        eprintln!("comment-sicko verify error: missing RUN_DIR in trusted_context");
        println!("COMMENT_SICKO_VERDICT=FAIL");
        return 0;
    };
    let run_dir = match validate_owner_private_dir(Path::new(&run_dir_val), true) {
        Ok(d) => d,
        Err(err) => {
            eprintln!("comment-sicko verify error: {err}");
            println!("COMMENT_SICKO_VERDICT=FAIL");
            return 0;
        }
    };

    let ctx_path = run_dir.join("comment-sicko-context.json");
    let verdict_path = run_dir.join("kiln-comment-sicko.verdict");
    let log_path = run_dir.join("comment-sicko-verify.log");

    let emit = |verdict: &str, detail: &str| -> i32 {
        let _ = write_file_plain(&log_path, format!("{verdict}\n{detail}\n").as_bytes());
        let _ = write_file_plain(&verdict_path, format!("{verdict}\n").as_bytes());
        eprintln!("{detail}");
        println!("{verdict}");
        0
    };

    if !is_non_symlink_file(&ctx_path) {
        return emit(
            "COMMENT_SICKO_VERDICT=FAIL",
            &format!("missing trusted context: {}", ctx_path.display()),
        );
    }

    let ctx: Value = match fs::read_to_string(&ctx_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
    {
        Some(v) => v,
        None => {
            return emit(
                "COMMENT_SICKO_VERDICT=FAIL",
                "invalid comment-sicko-context.json",
            );
        }
    };

    if ctx.get("workflow").and_then(Value::as_str) != Some("kiln-comment-sicko")
        || ctx.get("run_dir").and_then(Value::as_str) != Some(&run_dir.to_string_lossy())
    {
        return emit(
            "COMMENT_SICKO_VERDICT=FAIL",
            "context run_dir/workflow mismatch",
        );
    }

    let scope_rev = ctx.get("scope_rev").and_then(Value::as_str).unwrap_or("");
    let target_count = ctx.get("target_count").and_then(Value::as_u64).unwrap_or(0);
    let report_path = PathBuf::from(ctx.get("report_file").and_then(Value::as_str).unwrap_or(""));

    if ctx.get("scope_empty").and_then(Value::as_u64).unwrap_or(0) == 1 {
        let canonical = format!(
            "# Comment Sicko Report\nSCOPE_REV={scope_rev}\nTARGETS_REVIEWED=0\nMUST_KILL_COUNT=0\n\n## Dispositions\nNone.\n\n## Findings\nNone.\n\n## Kept\nNone.\n"
        );
        let _ = write_file_plain(&report_path, canonical.as_bytes());
        return emit(
            "COMMENT_SICKO_VERDICT=PASS",
            &format!("scope_empty=1 scope_rev={scope_rev} target_count=0"),
        );
    }

    let text = agent_text.trim();
    if text.is_empty() {
        return emit("COMMENT_SICKO_VERDICT=FAIL", "empty agent_output");
    }
    let _ = write_file_plain(&report_path, format!("{text}\n").as_bytes());

    let has_header = text.lines().any(|l| {
        let t = l.trim_end();
        t.strip_prefix('#').is_some_and(|rest| {
            rest.trim_start() == "Comment Sicko Report" && rest.starts_with(char::is_whitespace)
        })
    });
    if !has_header {
        return emit(
            "COMMENT_SICKO_VERDICT=FAIL",
            "missing '# Comment Sicko Report' header",
        );
    }

    let rev_matches: Vec<&str> = text
        .lines()
        .filter_map(|l| l.strip_prefix("SCOPE_REV=").map(str::trim))
        .collect();
    if rev_matches.len() != 1 || rev_matches.first().copied() != Some(scope_rev) {
        return emit(
            "COMMENT_SICKO_VERDICT=FAIL",
            &format!("SCOPE_REV mismatch: got={rev_matches:?} expected={scope_rev}"),
        );
    }

    let tr_matches: Vec<u64> = text
        .lines()
        .filter_map(|l| l.strip_prefix("TARGETS_REVIEWED="))
        .filter_map(|v| v.trim().parse::<u64>().ok())
        .collect();
    if tr_matches.len() != 1 || tr_matches.first().copied() != Some(target_count) {
        return emit(
            "COMMENT_SICKO_VERDICT=FAIL",
            &format!("TARGETS_REVIEWED mismatch: got={tr_matches:?} expected={target_count}"),
        );
    }

    let expected_targets: BTreeSet<String> = ctx
        .get("targets")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();

    let mut disp_map: BTreeMap<String, String> = BTreeMap::new();
    for line in text.lines() {
        if let Some((tpath, tag)) = parse_disposition_line(line) {
            if disp_map.contains_key(&tpath) {
                return emit(
                    "COMMENT_SICKO_VERDICT=FAIL",
                    &format!("duplicate disposition for target: {tpath}"),
                );
            }
            disp_map.insert(tpath, tag);
        }
    }

    let actual_set: BTreeSet<String> = disp_map.keys().cloned().collect();
    let missing_targets: Vec<&String> = expected_targets.difference(&actual_set).collect();
    let extra_targets: Vec<&String> = actual_set.difference(&expected_targets).collect();
    if !missing_targets.is_empty() || !extra_targets.is_empty() {
        return emit(
            "COMMENT_SICKO_VERDICT=FAIL",
            &format!(
                "disposition coverage mismatch: missing={missing_targets:?} extra={extra_targets:?}"
            ),
        );
    }

    let mk_matches: Vec<u64> = text
        .lines()
        .filter_map(|l| l.strip_prefix("MUST_KILL_COUNT="))
        .filter_map(|v| v.trim().parse::<u64>().ok())
        .collect();
    if mk_matches.len() != 1 {
        return emit(
            "COMMENT_SICKO_VERDICT=FAIL",
            &format!("missing or duplicate MUST_KILL_COUNT: got={mk_matches:?}"),
        );
    }
    let declared = mk_matches.first().copied().unwrap_or(0);

    let finding_lines: Vec<&str> = text
        .lines()
        .filter(|l| {
            l.trim_start()
                .strip_prefix('-')
                .is_some_and(|r| r.trim_start().starts_with("MUST KILL:"))
        })
        .collect();
    let actual = finding_lines.len() as u64;
    if declared != actual {
        return emit(
            "COMMENT_SICKO_VERDICT=FAIL",
            &format!("MUST_KILL_COUNT mismatch: declared={declared} actual_findings={actual}"),
        );
    }

    let must_kill_targets: Vec<&String> = disp_map
        .iter()
        .filter_map(|(k, v)| (v == "MUST_KILL").then_some(k))
        .collect();
    if !must_kill_targets.is_empty() && declared == 0 {
        return emit(
            "COMMENT_SICKO_VERDICT=FAIL",
            &format!("targets marked MUST_KILL ({must_kill_targets:?}) but MUST_KILL_COUNT=0"),
        );
    }
    if must_kill_targets.is_empty() && declared > 0 {
        return emit(
            "COMMENT_SICKO_VERDICT=FAIL",
            &format!("MUST_KILL_COUNT={declared} but all targets marked CLEAN"),
        );
    }
    for mkt in &must_kill_targets {
        if !finding_lines.iter().any(|fl| fl.contains(mkt.as_str())) {
            return emit(
                "COMMENT_SICKO_VERDICT=FAIL",
                &format!("target marked MUST_KILL has no matching finding line: {mkt}"),
            );
        }
    }

    if declared == 0 {
        emit(
            "COMMENT_SICKO_VERDICT=PASS",
            &format!("scope_rev={scope_rev} targets_reviewed={target_count} must_kill_count=0"),
        )
    } else {
        emit(
            "COMMENT_SICKO_VERDICT=ACTION_REQUIRED",
            &format!(
                "scope_rev={scope_rev} targets_reviewed={target_count} must_kill_count={declared}"
            ),
        )
    }
}

pub fn cross_audit_bundle(repo_arg: &str, raw_stdin: &str) -> i32 {
    let repo = match fs::canonicalize(repo_arg) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("ERROR: invalid --repo {repo_arg}: {err}");
            return 1;
        }
    };
    const ALLOWED: &[&str] = &[
        "RUN_DIR",
        "RUN_ID",
        "TARGET_REV",
        "FROM_REV",
        "TO_REV",
        "DIFF_FILE",
        "DECISIONS_TSV",
        "TRUSTED_TOOLS_DIR",
        "EVIDENCE_MANIFEST",
    ];
    let ctx = parse_kv_or_json_context(raw_stdin, ALLOWED);
    let (run_dir, standalone) = match resolve_or_create_run_dir(&ctx, "kiln-cross-audit.") {
        Ok(pair) => pair,
        Err(err) => {
            eprintln!("ERROR: {err}");
            return 1;
        }
    };

    let from_rev = ctx.get("FROM_REV").cloned().unwrap_or_default();
    let to_rev = ctx.get("TO_REV").cloned().unwrap_or_default();
    let parent_diff_file = ctx.get("DIFF_FILE").cloned().unwrap_or_default();
    let scope_rev = if !from_rev.is_empty() && !to_rev.is_empty() {
        format!("{from_rev}..{to_rev}")
    } else if let Some(tr) = ctx.get("TARGET_REV").filter(|s| !s.is_empty()) {
        tr.clone()
    } else {
        match resolve_jj_commit_id(&repo, "@") {
            Ok(id) => id,
            Err(err) => {
                eprintln!("ERROR: {err}");
                return 1;
            }
        }
    };

    // Strict TRUSTED_TOOLS_DIR enforcement: no silent fallback when supplied.
    let (trusted_tools_dir, decision_log_bin, underclass_bin, trusted_prompt) =
        if let Some(ttd) = ctx.get("TRUSTED_TOOLS_DIR").filter(|s| !s.is_empty()) {
            let p = Path::new(ttd);
            let is_valid_dir = fs::symlink_metadata(p)
                .map(|m| !m.file_type().is_symlink() && m.is_dir())
                .unwrap_or(false);
            if !is_valid_dir {
                eprintln!("ERROR: invalid TRUSTED_TOOLS_DIR: {}", p.display());
                return 1;
            }
            let resolved = match fs::canonicalize(p) {
                Ok(r) => r,
                Err(err) => {
                    eprintln!("ERROR: invalid TRUSTED_TOOLS_DIR: {err}");
                    return 1;
                }
            };
            let dl = resolved.join("kiln-decision-log");
            let uc = resolved.join("kiln-underclass-review");
            let pr = resolved.join("gc-cross-audit.md");
            for asset in [&dl, &uc, &pr] {
                if !is_non_symlink_file(asset) {
                    eprintln!(
                        "ERROR: TRUSTED_TOOLS_DIR missing required asset: {}",
                        asset.display()
                    );
                    return 1;
                }
            }
            (resolved, dl, uc, pr)
        } else {
            let tdir = fs::canonicalize(repo.join("tools")).unwrap_or_else(|_| repo.join("tools"));
            let dl = tdir.join("kiln-decision-log");
            let uc = tdir.join("kiln-underclass-review");
            let pr = fs::canonicalize(repo.join("workflows/prompts/gc-cross-audit.md"))
                .unwrap_or_else(|_| repo.join("workflows/prompts/gc-cross-audit.md"));
            for asset in [&dl, &uc, &pr] {
                if !asset.is_file() {
                    eprintln!("ERROR: missing required asset: {}", asset.display());
                    return 1;
                }
            }
            (tdir, dl, uc, pr)
        };

    let decisions_tsv = ctx
        .get("DECISIONS_TSV")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| run_dir.join("decisions.tsv"));
    if !is_non_symlink_nonempty_file(&decisions_tsv) {
        eprintln!(
            "ERROR: missing or empty decisions trail: {}",
            decisions_tsv.display()
        );
        return 1;
    }

    let mut val_cmd = tool_command(&decision_log_bin);
    val_cmd.current_dir(&repo);
    val_cmd.env("KILN_REPO_ROOT", &repo);
    val_cmd.args(["validate", "--require-decisions"]);
    if let Some(rid) = ctx.get("RUN_ID").filter(|s| !s.is_empty()) {
        val_cmd.args(["--run-id", rid]);
    }
    val_cmd.arg(&decisions_tsv);
    match val_cmd.output() {
        Ok(out) if out.status.success() => {}
        Ok(out) => {
            eprintln!(
                "ERROR: decision log validation failed: {} {}",
                String::from_utf8_lossy(&out.stdout).trim(),
                String::from_utf8_lossy(&out.stderr).trim()
            );
            return 1;
        }
        Err(err) => {
            eprintln!("ERROR: failed to run decision log validator: {err}");
            return 1;
        }
    }

    let (diff_stat_text, diff_git_text) = if !parent_diff_file.is_empty() {
        let pdf = Path::new(&parent_diff_file);
        if !is_non_symlink_file(pdf) {
            eprintln!("ERROR: invalid parent DIFF_FILE: {}", pdf.display());
            return 1;
        }
        let git_txt = match fs::read(pdf) {
            Ok(b) => String::from_utf8_lossy(&b).into_owned(),
            Err(err) => {
                eprintln!("ERROR: failed to read parent DIFF_FILE: {err}");
                return 1;
            }
        };
        let stat_txt = if !from_rev.is_empty() && !to_rev.is_empty() {
            match run_cmd_capture(
                "jj",
                &["diff", "--from", &from_rev, "--to", &to_rev, "--stat"],
                Some(&repo),
            ) {
                Ok((0, out, _)) => out,
                Ok((_, _, err)) => {
                    eprintln!(
                        "ERROR: jj diff --from {from_rev} --to {to_rev} --stat failed: {}",
                        err.trim()
                    );
                    return 1;
                }
                Err(err) => {
                    eprintln!("ERROR: {err}");
                    return 1;
                }
            }
        } else {
            let hdrs: Vec<&str> = git_txt
                .lines()
                .filter(|l| l.starts_with("diff --git "))
                .collect();
            if hdrs.is_empty() {
                String::from("(empty diff)")
            } else {
                hdrs.join("\n")
            }
        };
        (stat_txt, git_txt)
    } else if !from_rev.is_empty() && !to_rev.is_empty() {
        let stat_txt = match run_cmd_capture(
            "jj",
            &["diff", "--from", &from_rev, "--to", &to_rev, "--stat"],
            Some(&repo),
        ) {
            Ok((0, out, _)) => out,
            Ok((_, _, err)) => {
                eprintln!("ERROR: jj diff --stat failed: {}", err.trim());
                return 1;
            }
            Err(err) => {
                eprintln!("ERROR: {err}");
                return 1;
            }
        };
        let git_txt = match run_cmd_capture(
            "jj",
            &["diff", "--from", &from_rev, "--to", &to_rev, "--git"],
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
        (stat_txt, git_txt)
    } else {
        let stat_txt =
            match run_cmd_capture("jj", &["diff", "-r", &scope_rev, "--stat"], Some(&repo)) {
                Ok((0, out, _)) => out,
                Ok((_, _, err)) => {
                    eprintln!("ERROR: jj diff --stat failed: {}", err.trim());
                    return 1;
                }
                Err(err) => {
                    eprintln!("ERROR: {err}");
                    return 1;
                }
            };
        let git_txt = match run_cmd_capture("jj", &["diff", "-r", &scope_rev, "--git"], Some(&repo))
        {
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
        (stat_txt, git_txt)
    };

    let verify_logs = match resolve_evidence_paths(
        &run_dir,
        ctx.get("EVIDENCE_MANIFEST")
            .map(String::as_str)
            .unwrap_or(""),
    ) {
        Ok(paths) => paths,
        Err(err) => {
            eprintln!("ERROR: {err}");
            return 1;
        }
    };

    let bundle_budget_bytes: usize = 240_000;
    let mut parts = vec![
        String::from("# Cross-Audit Bundle"),
        format!("SCOPE_REV={scope_rev}"),
        String::new(),
        String::from("## Diff Summary"),
        String::from("```"),
        diff_stat_text.trim_end_matches('\n').to_owned(),
        String::from("```"),
        String::new(),
        String::from("## Diff Body"),
        String::from("```diff"),
        diff_git_text.trim_end_matches('\n').to_owned(),
        String::from("```"),
        String::new(),
        String::from("## Verification Logs"),
    ];
    for lf in &verify_logs {
        let raw_bytes = fs::read(lf).unwrap_or_default();
        let raw_log = String::from_utf8_lossy(&raw_bytes);
        let name = lf.file_name().and_then(|n| n.to_str()).unwrap_or("log");
        parts.push(String::new());
        parts.push(format!("### {name}"));
        parts.push(String::from("```"));
        parts.push(raw_log.trim_end_matches('\n').to_owned());
        parts.push(String::from("```"));
    }

    let bundle_text = format!("{}\n", parts.join("\n"));
    let bundle_bytes = bundle_text.len();
    let bundle_error = if bundle_bytes > bundle_budget_bytes {
        let msg = format!(
            "bundle_budget_exceeded: full diff + mandatory verification logs = {bundle_bytes} bytes (limit {bundle_budget_bytes} bytes); refusing to silently truncate or drop evidence"
        );
        eprintln!("ERROR: {msg}");
        Some(msg)
    } else {
        None
    };

    let bundle_file = run_dir.join("cross-audit-bundle.md");
    if let Err(err) = write_file_plain(&bundle_file, bundle_text.as_bytes()) {
        eprintln!("ERROR: {err}");
        return 1;
    }
    let attention_file = run_dir.join("cross-audit-attention.md");
    if attention_file.exists() {
        let _ = fs::remove_file(&attention_file);
    }

    let manifest = json!({
        "workflow": "kiln-cross-audit",
        "run_dir": run_dir.to_string_lossy(),
        "repo_root": repo.to_string_lossy(),
        "scope_rev": scope_rev,
        "decisions_tsv": decisions_tsv.to_string_lossy(),
        "trusted_tools_dir": trusted_tools_dir.to_string_lossy(),
        "decision_log_bin": decision_log_bin.to_string_lossy(),
        "underclass_bin": underclass_bin.to_string_lossy(),
        "trusted_prompt": trusted_prompt.to_string_lossy(),
        "bundle_file": bundle_file.to_string_lossy(),
        "bundle_bytes": bundle_bytes,
        "bundle_budget_bytes": bundle_budget_bytes,
        "bundle_error": bundle_error,
        "attention_file": attention_file.to_string_lossy(),
        "review_rc": Value::Null,
    });
    if let Err(err) =
        write_canonical_json_file(&run_dir.join("cross-audit-context.json"), &manifest, None)
    {
        eprintln!("ERROR: {err}");
        return 1;
    }
    if standalone {
        let env_txt = format!(
            "RUN_DIR={}\nSCOPE_REV={scope_rev}\nDECISIONS_TSV={}\n",
            run_dir.display(),
            decisions_tsv.display()
        );
        let _ = write_file_plain(&run_dir.join("context.env"), env_txt.as_bytes());
    }

    println!("RUN_DIR={}", run_dir.display());
    println!("SCOPE_REV={scope_rev}");
    println!("DECISIONS_TSV={}", decisions_tsv.display());
    println!("TRUSTED_TOOLS_DIR={}", trusted_tools_dir.display());
    0
}

fn resolve_evidence_paths(run_dir: &Path, manifest_arg: &str) -> Result<Vec<PathBuf>, String> {
    if !manifest_arg.is_empty() {
        let mp = Path::new(manifest_arg);
        if !is_non_symlink_file(mp) {
            return Err(format!(
                "EVIDENCE_MANIFEST missing or invalid: {}",
                mp.display()
            ));
        }
        let raw_bytes = fs::read(mp).map_err(|err| format!("failed to read manifest: {err}"))?;
        let raw_m = String::from_utf8_lossy(&raw_bytes).trim().to_owned();
        let mut declared: Vec<String> = Vec::new();
        if raw_m.starts_with('{') || raw_m.starts_with('[') {
            let parsed: Value = serde_json::from_str(&raw_m)
                .map_err(|err| format!("invalid JSON EVIDENCE_MANIFEST: {err}"))?;
            match parsed {
                Value::Array(arr) => {
                    for item in arr {
                        if let Some(s) = item.as_str() {
                            declared.push(s.to_owned());
                        } else {
                            declared.push(item.to_string());
                        }
                    }
                }
                Value::Object(obj) => {
                    for key in [
                        "required_logs",
                        "required_files",
                        "files",
                        "artifacts",
                        "logs",
                        "evidence",
                    ] {
                        if let Some(Value::Array(arr)) = obj.get(key) {
                            for item in arr {
                                if let Some(s) = item.as_str() {
                                    declared.push(s.to_owned());
                                } else if let Some(s) = item.get("path").and_then(Value::as_str) {
                                    declared.push(s.to_owned());
                                }
                            }
                            break;
                        }
                    }
                }
                _ => {}
            }
        } else {
            for line in raw_m.lines() {
                let t = line.trim();
                if !t.is_empty() {
                    declared.push(t.to_owned());
                }
            }
        }
        if declared.is_empty() {
            return Err(format!(
                "EVIDENCE_MANIFEST declared zero files: {}",
                mp.display()
            ));
        }
        let mut resolved = Vec::new();
        for entry in declared {
            let p = PathBuf::from(&entry);
            let ep = if p.is_absolute() { p } else { run_dir.join(p) };
            if !is_non_symlink_nonempty_file(&ep) {
                return Err(format!(
                    "mandatory evidence artifact missing or empty: {}",
                    ep.display()
                ));
            }
            resolved.push(fs::canonicalize(&ep).unwrap_or(ep));
        }
        return Ok(resolved);
    }

    const MANDATORY_KNOWN: &[&str] = &[
        "post-gc-verify.log",
        "conformance-baseline.log",
        "cargo-check-after.log",
        "slice-verify.log",
        "blast-radius-proof.log",
        "score-delta.json",
    ];
    const EXCLUDED: &[&str] = &[
        "cross-audit-bundle.md",
        "cross-audit-attention.md",
        "cross-audit-review.log",
        "cross-audit-verify.log",
        "kiln-cross-audit.verdict",
    ];

    let mut found_known: Vec<PathBuf> = Vec::new();
    let mut known_set: BTreeSet<PathBuf> = BTreeSet::new();
    for name in MANDATORY_KNOWN {
        let p = run_dir.join(name);
        if is_non_symlink_nonempty_file(&p) {
            let rp = fs::canonicalize(&p).unwrap_or(p);
            known_set.insert(rp.clone());
            found_known.push(rp);
        }
    }
    if found_known.is_empty() {
        return Err(format!(
            "no mandatory verification logs found in {} (expected EVIDENCE_MANIFEST or one of {:?})",
            run_dir.display(),
            MANDATORY_KNOWN
        ));
    }

    let mut entries: Vec<PathBuf> = fs::read_dir(run_dir)
        .map_err(|err| format!("failed to list {}: {err}", run_dir.display()))?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .collect();
    entries.sort();

    for p in entries {
        if !is_non_symlink_nonempty_file(&p) {
            continue;
        }
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if EXCLUDED.contains(&name) {
            continue;
        }
        let rp = fs::canonicalize(&p).unwrap_or(p.clone());
        if known_set.contains(&rp) {
            continue;
        }
        let is_extra = name.ends_with(".log")
            || name.ends_with(".verdict")
            || name.ends_with("-report.md")
            || name.starts_with("score-");
        if is_extra {
            found_known.push(rp);
        }
    }

    Ok(found_known)
}

pub fn cross_audit_review(raw_stdin: &str) -> i32 {
    let Some(run_dir_val) = find_kv_in_text(raw_stdin, "RUN_DIR") else {
        eprintln!("ERROR: missing RUN_DIR from Node 0");
        return 1;
    };
    let run_dir = match fs::canonicalize(&run_dir_val) {
        Ok(d) => d,
        Err(err) => {
            eprintln!("ERROR: invalid RUN_DIR {run_dir_val}: {err}");
            return 1;
        }
    };
    let ctx_path = run_dir.join("cross-audit-context.json");
    let mut ctx: Value = match fs::read_to_string(&ctx_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
    {
        Some(v) => v,
        None => {
            eprintln!("ERROR: failed to read {}", ctx_path.display());
            return 1;
        }
    };

    if let Some(err_str) = ctx.get("bundle_error").and_then(Value::as_str)
        && !err_str.is_empty()
    {
        eprintln!("skipping underclass review: {err_str}");
        if let Some(obj) = ctx.as_object_mut() {
            obj.insert(String::from("review_rc"), json!(2));
        }
        let _ = write_canonical_json_file(&ctx_path, &ctx, None);
        println!("RUN_DIR={}", run_dir.display());
        return 0;
    }

    let underclass_bin = ctx
        .get("underclass_bin")
        .and_then(Value::as_str)
        .unwrap_or("");
    let trusted_prompt = ctx
        .get("trusted_prompt")
        .and_then(Value::as_str)
        .unwrap_or("");
    let decisions_tsv = ctx
        .get("decisions_tsv")
        .and_then(Value::as_str)
        .unwrap_or("");
    let bundle_file = ctx.get("bundle_file").and_then(Value::as_str).unwrap_or("");
    let attention_file = ctx
        .get("attention_file")
        .and_then(Value::as_str)
        .unwrap_or("");
    let repo_root = ctx.get("repo_root").and_then(Value::as_str).unwrap_or("");

    let mut cmd = tool_command(Path::new(underclass_bin));
    if !repo_root.is_empty() {
        cmd.env("KILN_REPO_ROOT", repo_root);
    }
    cmd.args([
        "--model",
        "gpt-6.2-astra",
        "--require-complete",
        "--require-model-attribution",
        "--max-bytes",
        "262144",
        "--prompt-file",
        trusted_prompt,
        "--input",
        decisions_tsv,
        "--input",
        bundle_file,
        "--out",
        attention_file,
    ]);

    let (rc, stdout, stderr) = match cmd.output() {
        Ok(out) => (
            out.status.code().unwrap_or(1),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        ),
        Err(err) => (
            1,
            String::new(),
            format!("failed to spawn {underclass_bin}: {err}"),
        ),
    };

    let log_body = format!("rc={rc}\n--- stdout ---\n{stdout}\n--- stderr ---\n{stderr}\n");
    let _ = write_file_plain(&run_dir.join("cross-audit-review.log"), log_body.as_bytes());
    if rc != 0 {
        eprintln!("cross-audit review command exited {rc}: {}", stderr.trim());
    }

    if let Some(obj) = ctx.as_object_mut() {
        obj.insert(String::from("review_rc"), json!(rc));
    }
    let _ = write_canonical_json_file(&ctx_path, &ctx, None);
    println!("RUN_DIR={}", run_dir.display());
    0
}

pub fn cross_audit_verify(raw_stdin: &str) -> i32 {
    let Some(run_dir_val) = find_kv_in_text(raw_stdin, "RUN_DIR") else {
        eprintln!("cross-audit verify error: missing RUN_DIR");
        println!("AUDIT_VERDICT=FAIL");
        return 0;
    };
    let run_dir = match validate_owner_private_dir(Path::new(&run_dir_val), true) {
        Ok(d) => d,
        Err(err) => {
            eprintln!("cross-audit verify error: {err}");
            println!("AUDIT_VERDICT=FAIL");
            return 0;
        }
    };

    let ctx_path = run_dir.join("cross-audit-context.json");
    let verdict_path = run_dir.join("kiln-cross-audit.verdict");
    let log_path = run_dir.join("cross-audit-verify.log");

    let emit = |verdict: &str, detail: &str| -> i32 {
        let _ = write_file_plain(&log_path, format!("{verdict}\n{detail}\n").as_bytes());
        let _ = write_file_plain(&verdict_path, format!("{verdict}\n").as_bytes());
        eprintln!("{detail}");
        println!("{verdict}");
        0
    };

    if !ctx_path.is_file() {
        return emit("AUDIT_VERDICT=FAIL", "missing cross-audit-context.json");
    }
    let ctx: Value = match fs::read_to_string(&ctx_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
    {
        Some(v) => v,
        None => return emit("AUDIT_VERDICT=FAIL", "invalid cross-audit-context.json"),
    };

    if let Some(berr) = ctx.get("bundle_error").and_then(Value::as_str)
        && !berr.is_empty()
    {
        return emit("AUDIT_VERDICT=FAIL", berr);
    }
    if ctx.get("review_rc").and_then(Value::as_i64) != Some(0) {
        return emit(
            "AUDIT_VERDICT=FAIL",
            &format!(
                "underclass review failed with rc={:?}",
                ctx.get("review_rc")
            ),
        );
    }

    let attn_path = PathBuf::from(
        ctx.get("attention_file")
            .and_then(Value::as_str)
            .unwrap_or(""),
    );
    if !attn_path.is_file() {
        return emit(
            "AUDIT_VERDICT=FAIL",
            &format!("missing attention file: {}", attn_path.display()),
        );
    }

    let raw_bytes = fs::read(&attn_path).unwrap_or_default();
    let raw = String::from_utf8_lossy(&raw_bytes);
    let raw_lines: Vec<&str> = raw.split('\n').collect();
    let first_line = raw_lines
        .first()
        .copied()
        .unwrap_or("")
        .trim_end_matches('\r');
    if first_line != "reviewed by gpt-6.2-astra" {
        return emit(
            "AUDIT_VERDICT=FAIL",
            &format!("line 1 exact attribution mismatch: got={first_line:?}"),
        );
    }

    let non_empty: Vec<&str> = raw_lines
        .iter()
        .map(|l| l.trim_end_matches('\r').trim())
        .filter(|l| !l.is_empty())
        .collect();
    let verdict_lines: Vec<&str> = non_empty
        .iter()
        .copied()
        .filter(|l| l.contains("AUDIT_VERDICT="))
        .collect();
    if verdict_lines.len() != 1 {
        return emit(
            "AUDIT_VERDICT=FAIL",
            &format!(
                "expected exactly 1 AUDIT_VERDICT= line, found {}",
                verdict_lines.len()
            ),
        );
    }

    let vline = verdict_lines.first().copied().unwrap_or("");
    let last_line = non_empty.last().copied().unwrap_or("");
    if last_line != vline {
        return emit(
            "AUDIT_VERDICT=FAIL",
            &format!("AUDIT_VERDICT line is not the final non-empty line: last={last_line:?}"),
        );
    }

    if vline == "AUDIT_VERDICT=PASS" {
        emit(
            "AUDIT_VERDICT=PASS",
            "reviewer=gpt-6.2-astra verified=strict",
        )
    } else {
        emit(
            "AUDIT_VERDICT=FAIL",
            &format!("reviewer verdict was {vline:?}"),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disposition_parser_accepts_plain_and_backtick_paths() {
        assert_eq!(
            parse_disposition_line("- TARGET: `crates/foo/src/lib.rs` -> CLEAN"),
            Some((String::from("crates/foo/src/lib.rs"), String::from("CLEAN")))
        );
        assert_eq!(
            parse_disposition_line("  - TARGET: crates/bar/src/main.rs -> MUST_KILL"),
            Some((
                String::from("crates/bar/src/main.rs"),
                String::from("MUST_KILL")
            ))
        );
        assert_eq!(parse_disposition_line("- TARGET: a.rs -> UNKNOWN"), None);
    }
}
