//! Pure-Rust helpers for `kiln-blast-radius` and `kiln-unslop-prose`.

use crate::gc_tools::util::{
    canonicalize_safe_repo_file, find_kv_in_text, is_non_symlink_file, parse_cargo_test_summary,
    parse_kv_or_json_context, parse_merge_arms, path_to_posix, resolve_jj_commit_id,
    resolve_or_create_run_dir, run_cargo_capture, run_cmd_capture, sha256_hex,
    validate_owner_private_dir, write_canonical_json_file, write_file_plain,
};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

fn is_allowed_doc_path(rel: &str) -> bool {
    if matches!(rel, "README.md" | "CHANGELOG.md" | "AGENTS.md") {
        return true;
    }
    let parts: Vec<&str> = rel.split('/').filter(|p| !p.is_empty()).collect();
    parts.len() >= 2
        && parts.first().copied() == Some("docs")
        && rel.ends_with(".md")
        && !parts.contains(&"..")
}

fn is_high_risk_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    const PATTERNS: &[&str] = &[
        "kiln-types",
        "wire",
        "protocol",
        "serde",
        "api",
        "http",
        "migration",
        "schema",
        "sqlite",
        "sql",
        "store",
        "db",
        "claim",
        "lease",
        "fence",
        "ttl",
        "carve",
        "nickel",
        "state",
        "transition",
        "fsm",
        "machine",
        "lifecycle",
        "dispatch",
        "handoff",
    ];
    lower.ends_with(".ncl") || PATTERNS.iter().any(|p| lower.contains(p))
}

pub fn blast_radius_init(repo_arg: &str, raw_stdin: &str) -> i32 {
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
    let (run_dir, standalone) = match resolve_or_create_run_dir(&ctx, "kiln-blast-radius.") {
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

    let names_out = if !from_rev.is_empty() && !to_rev.is_empty() {
        match run_cmd_capture(
            "jj",
            &["diff", "--from", &from_rev, "--to", &to_rev, "--name-only"],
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
        }
    } else {
        match run_cmd_capture(
            "jj",
            &["diff", "-r", &scope_rev, "--name-only"],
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
        }
    };

    let touched_set: BTreeSet<String> = names_out
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect();
    let touched: Vec<String> = touched_set.into_iter().collect();

    let diff_git_text = if !parent_diff_file.is_empty() {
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
                eprintln!("ERROR: jj diff --git failed: {}", err.trim());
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
                eprintln!("ERROR: jj diff --git failed: {}", err.trim());
                return 1;
            }
            Err(err) => {
                eprintln!("ERROR: {err}");
                return 1;
            }
        }
    };

    if !diff_git_text.trim().is_empty() && touched.is_empty() {
        eprintln!(
            "ERROR: DIFF_FILE/diff is non-empty ({} bytes) but authoritative jj diff --name-only for {scope_rev} returned 0 touched paths",
            diff_git_text.len()
        );
        return 1;
    }

    let scope_empty = if touched.is_empty() { 1 } else { 0 };
    let docs_only = if !touched.is_empty() && touched.iter().all(|f| is_allowed_doc_path(f)) {
        1
    } else {
        0
    };

    let (meta_rc, meta_out, meta_err) = match run_cmd_capture(
        "cargo",
        &["metadata", "--no-deps", "--format-version", "1"],
        Some(&repo),
    ) {
        Ok(res) => res,
        Err(err) => {
            eprintln!("ERROR: {err}");
            return 1;
        }
    };
    if meta_rc != 0 {
        eprintln!("ERROR: cargo metadata failed: {}", meta_err.trim());
        return 1;
    }
    let meta: Value = match serde_json::from_str(&meta_out) {
        Ok(v) => v,
        Err(err) => {
            eprintln!("ERROR: invalid cargo metadata JSON: {err}");
            return 1;
        }
    };

    let mut pkg_dirs: BTreeMap<String, String> = BTreeMap::new();
    let mut workspace_set: BTreeSet<String> = BTreeSet::new();
    let mut rev_deps: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    if let Some(pkgs) = meta.get("packages").and_then(Value::as_array) {
        for pkg in pkgs {
            let Some(pname) = pkg.get("name").and_then(Value::as_str) else {
                continue;
            };
            let Some(mpath) = pkg.get("manifest_path").and_then(Value::as_str) else {
                continue;
            };
            let mdir = fs::canonicalize(mpath)
                .ok()
                .and_then(|p| p.parent().map(Path::to_path_buf));
            let Some(mdir) = mdir else {
                continue;
            };
            let Ok(rel_dir) = mdir.strip_prefix(&repo) else {
                continue;
            };
            pkg_dirs.insert(pname.to_owned(), path_to_posix(rel_dir));
            workspace_set.insert(pname.to_owned());
            rev_deps.entry(pname.to_owned()).or_default();
        }
        for pkg in pkgs {
            let Some(pname) = pkg.get("name").and_then(Value::as_str) else {
                continue;
            };
            if !workspace_set.contains(pname) {
                continue;
            }
            if let Some(deps) = pkg.get("dependencies").and_then(Value::as_array) {
                for dep in deps {
                    if let Some(dname) = dep.get("name").and_then(Value::as_str)
                        && workspace_set.contains(dname)
                        && dname != pname
                    {
                        rev_deps
                            .entry(dname.to_owned())
                            .or_default()
                            .insert(pname.to_owned());
                    }
                }
            }
        }
    }

    let workspace_crates: Vec<String> = workspace_set.iter().cloned().collect();
    let mut direct_affected: BTreeSet<String> = BTreeSet::new();
    let mut workspace_level_edit = false;
    for rel in &touched {
        if is_allowed_doc_path(rel) {
            continue;
        }
        let matched = pkg_dirs
            .iter()
            .find(|(_, rel_dir)| rel == *rel_dir || rel.starts_with(&format!("{rel_dir}/")))
            .map(|(pname, _)| pname.clone());
        if let Some(pkg) = matched {
            direct_affected.insert(pkg);
        } else {
            workspace_level_edit = true;
        }
    }

    let allowed_crates: Vec<String> = if workspace_level_edit
        || (direct_affected.is_empty() && scope_empty == 0 && docs_only == 0)
    {
        workspace_crates
    } else {
        let mut closure: BTreeSet<String> = direct_affected.clone();
        let mut stack: Vec<String> = direct_affected.iter().cloned().collect();
        while let Some(cur) = stack.pop() {
            if let Some(rdeps) = rev_deps.get(&cur) {
                for rdep in rdeps {
                    if closure.insert(rdep.clone()) {
                        stack.push(rdep.clone());
                    }
                }
            }
        }
        closure.into_iter().collect()
    };

    let high_risk: Vec<String> = touched
        .iter()
        .filter(|f| is_high_risk_path(f))
        .cloned()
        .collect();

    let diff_file = run_dir.join("blast-radius-diff.txt");
    let mut diff_parts = vec![String::from(
        "=== High-Risk Files (wire types, SQLite migrations, claim leases, Nickel schemas, state machines) ===",
    )];
    if high_risk.is_empty() {
        diff_parts.push(String::from("(none matched high-risk patterns)"));
    } else {
        diff_parts.extend(high_risk);
    }
    diff_parts.push(String::new());
    diff_parts.push(String::from(
        "=== Allowed Proof Crates (affected + reverse dependents) ===",
    ));
    if allowed_crates.is_empty() {
        diff_parts.push(String::from("(none)"));
    } else {
        diff_parts.extend(allowed_crates.clone());
    }
    diff_parts.push(String::new());
    diff_parts.push(String::from("=== All Authoritative Touched Files ==="));
    if touched.is_empty() {
        diff_parts.push(String::from("(none)"));
    } else {
        diff_parts.extend(touched.clone());
    }
    diff_parts.push(String::new());
    diff_parts.push(String::from("=== Full Diff ==="));
    diff_parts.push(diff_git_text);

    if let Err(err) = write_file_plain(
        &diff_file,
        format!("{}\n", diff_parts.join("\n")).as_bytes(),
    ) {
        eprintln!("ERROR: {err}");
        return 1;
    }

    let report_file = run_dir.join("blast-radius-report.md");
    let proof_log = run_dir.join("blast-radius-proof.log");
    let direct_vec: Vec<String> = direct_affected.into_iter().collect();
    let manifest = json!({
        "workflow": "kiln-blast-radius",
        "run_dir": run_dir.to_string_lossy(),
        "scope_rev": scope_rev,
        "scope_empty": scope_empty,
        "docs_only": docs_only,
        "workspace_level_edit": workspace_level_edit,
        "direct_affected_crates": direct_vec,
        "allowed_crates": allowed_crates,
        "touched_files": touched,
        "diff_file": diff_file.to_string_lossy(),
        "report_file": report_file.to_string_lossy(),
        "proof_log": proof_log.to_string_lossy(),
    });
    if let Err(err) =
        write_canonical_json_file(&run_dir.join("blast-radius-context.json"), &manifest, None)
    {
        eprintln!("ERROR: {err}");
        return 1;
    }
    if standalone {
        let env_txt = format!(
            "RUN_DIR={}\nSCOPE_REV={scope_rev}\nSCOPE_EMPTY={scope_empty}\nDOCS_ONLY={docs_only}\n",
            run_dir.display()
        );
        let _ = write_file_plain(&run_dir.join("context.env"), env_txt.as_bytes());
    }

    println!("RUN_DIR={}", run_dir.display());
    println!("SCOPE_REV={scope_rev}");
    println!("SCOPE_EMPTY={scope_empty}");
    println!("DOCS_ONLY={docs_only}");
    println!("ALLOWED_CRATES={}", allowed_crates.join(","));
    println!("DIFF_FILE={}", diff_file.display());
    println!("REPORT_FILE={}", report_file.display());
    0
}

fn is_valid_proof_filter(filter: &str) -> bool {
    let mut chars = filter.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphanumeric() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | ':' | '.' | '-'))
}

fn contains_status_unproven(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let mut offset = 0usize;
    while let Some(pos) = lower.get(offset..).and_then(|s| s.find("status")) {
        let abs = offset.saturating_add(pos);
        let rest = lower
            .get(abs.saturating_add("status".len())..)
            .unwrap_or("")
            .trim_start();
        if let Some(after_colon) = rest.strip_prefix(':') {
            let after = after_colon.trim_start();
            if let Some(tail) = after.strip_prefix("unproven") {
                let boundary = tail
                    .chars()
                    .next()
                    .is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
                if boundary {
                    return true;
                }
            }
        }
        offset = abs.saturating_add(1);
    }
    false
}

pub fn blast_radius_verify(repo_arg: &str, raw_stdin: &str) -> i32 {
    let repo = match fs::canonicalize(repo_arg) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("blast-radius verify error: invalid --repo {repo_arg}: {err}");
            println!("BLAST_RADIUS_VERDICT=FAIL");
            return 0;
        }
    };

    let arms = match parse_merge_arms(raw_stdin) {
        Ok(a) => a,
        Err(err) => {
            eprintln!("blast-radius verify error: {err}");
            println!("BLAST_RADIUS_VERDICT=FAIL");
            return 0;
        }
    };
    let Some(trusted_text) = arms.get("trusted_context") else {
        eprintln!("blast-radius verify error: missing trusted_context arm in merge payload");
        println!("BLAST_RADIUS_VERDICT=FAIL");
        return 0;
    };
    let agent_text = arms.get("agent_output").map(String::as_str).unwrap_or("");

    let Some(run_dir_val) = find_kv_in_text(trusted_text, "RUN_DIR") else {
        eprintln!("blast-radius verify error: missing RUN_DIR in trusted_context");
        println!("BLAST_RADIUS_VERDICT=FAIL");
        return 0;
    };
    let run_dir = match validate_owner_private_dir(Path::new(&run_dir_val), true) {
        Ok(d) => d,
        Err(err) => {
            eprintln!("blast-radius verify error: {err}");
            println!("BLAST_RADIUS_VERDICT=FAIL");
            return 0;
        }
    };

    let ctx_path = run_dir.join("blast-radius-context.json");
    let verdict_path = run_dir.join("kiln-blast-radius.verdict");
    if !is_non_symlink_file(&ctx_path) {
        eprintln!(
            "blast-radius verify error: missing trusted context {}",
            ctx_path.display()
        );
        let _ = write_file_plain(&verdict_path, b"BLAST_RADIUS_VERDICT=FAIL\n");
        println!("BLAST_RADIUS_VERDICT=FAIL");
        return 0;
    }

    let ctx: Value = match fs::read_to_string(&ctx_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
    {
        Some(v) => v,
        None => {
            let _ = write_file_plain(&verdict_path, b"BLAST_RADIUS_VERDICT=FAIL\n");
            println!("BLAST_RADIUS_VERDICT=FAIL");
            return 0;
        }
    };
    if ctx.get("workflow").and_then(Value::as_str) != Some("kiln-blast-radius")
        || ctx.get("run_dir").and_then(Value::as_str) != Some(&run_dir.to_string_lossy())
    {
        eprintln!("blast-radius verify error: context run_dir/workflow mismatch");
        let _ = write_file_plain(&verdict_path, b"BLAST_RADIUS_VERDICT=FAIL\n");
        println!("BLAST_RADIUS_VERDICT=FAIL");
        return 0;
    }

    let report_path = PathBuf::from(ctx.get("report_file").and_then(Value::as_str).unwrap_or(""));
    let proof_log_path = PathBuf::from(ctx.get("proof_log").and_then(Value::as_str).unwrap_or(""));

    let emit = |verdict: &str, detail: &str, log_extra: &str| -> i32 {
        let mut body = format!("{verdict}\n{detail}\n");
        if !log_extra.is_empty() {
            body.push('\n');
            body.push_str(log_extra);
        }
        let _ = write_file_plain(&proof_log_path, body.as_bytes());
        let _ = write_file_plain(&verdict_path, format!("{verdict}\n").as_bytes());
        eprintln!("{detail}");
        println!("{verdict}");
        0
    };

    let text = agent_text.trim();
    if text.is_empty() {
        return emit("BLAST_RADIUS_VERDICT=FAIL", "empty agent_output", "");
    }
    let _ = write_file_plain(&report_path, format!("{text}\n").as_bytes());

    let scope_rev = ctx.get("scope_rev").and_then(Value::as_str).unwrap_or("");
    let rev_matches: Vec<&str> = text
        .lines()
        .filter_map(|l| l.strip_prefix("SCOPE_REV=").map(str::trim))
        .collect();
    if rev_matches.len() != 1 || rev_matches.first().copied() != Some(scope_rev) {
        return emit(
            "BLAST_RADIUS_VERDICT=FAIL",
            &format!("SCOPE_REV mismatch: got={rev_matches:?} expected={scope_rev}"),
            "",
        );
    }

    let crate_matches: Vec<&str> = text
        .lines()
        .filter_map(|l| l.strip_prefix("PROOF_CRATE=").map(str::trim))
        .collect();
    let filter_matches: Vec<&str> = text
        .lines()
        .filter_map(|l| l.strip_prefix("PROOF_TEST_FILTER=").map(str::trim))
        .collect();
    if crate_matches.len() != 1 || filter_matches.len() != 1 {
        return emit(
            "BLAST_RADIUS_VERDICT=FAIL",
            &format!(
                "expected single PROOF_CRATE and PROOF_TEST_FILTER, got crates={crate_matches:?} filters={filter_matches:?}"
            ),
            "",
        );
    }

    let proof_crate = crate_matches.first().copied().unwrap_or("");
    let proof_filter = filter_matches.first().copied().unwrap_or("");

    if proof_crate == "NO_RELEVANT_PROOF" {
        return emit(
            "BLAST_RADIUS_VERDICT=FAIL",
            "agent reported NO_RELEVANT_PROOF (no existing test covers load-bearing safety fact)",
            "",
        );
    }
    if contains_status_unproven(text) {
        return emit(
            "BLAST_RADIUS_VERDICT=FAIL",
            "load-bearing safety fact marked unproven",
            "",
        );
    }

    let scope_empty = ctx.get("scope_empty").and_then(Value::as_u64).unwrap_or(0);
    let docs_only = ctx.get("docs_only").and_then(Value::as_u64).unwrap_or(0);
    if proof_crate == "NONE" {
        if scope_empty == 1 || docs_only == 1 {
            if proof_filter != "NONE" {
                return emit(
                    "BLAST_RADIUS_VERDICT=FAIL",
                    &format!(
                        "PROOF_CRATE=NONE requires PROOF_TEST_FILTER=NONE, got {proof_filter:?}"
                    ),
                    "",
                );
            }
            return emit(
                "BLAST_RADIUS_VERDICT=PASS",
                &format!("scope_empty={scope_empty} docs_only={docs_only} proof=NONE"),
                "",
            );
        }
        return emit(
            "BLAST_RADIUS_VERDICT=FAIL",
            "PROOF_CRATE=NONE is not allowed for non-empty non-doc diffs",
            "",
        );
    }

    let allowed_crates: BTreeSet<String> = ctx
        .get("allowed_crates")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    if !allowed_crates.contains(proof_crate) {
        return emit(
            "BLAST_RADIUS_VERDICT=FAIL",
            &format!(
                "PROOF_CRATE {proof_crate:?} is not in affected/reverse-dep allowlist {:?}",
                allowed_crates
            ),
            "",
        );
    }
    if !is_valid_proof_filter(proof_filter) {
        return emit(
            "BLAST_RADIUS_VERDICT=FAIL",
            &format!("PROOF_TEST_FILTER {proof_filter:?} failed safe identifier validation"),
            "",
        );
    }

    let args = [
        "test",
        "--locked",
        "-p",
        proof_crate,
        proof_filter,
        "--",
        "--nocapture",
    ];
    let (rc, stdout, stderr) = match run_cargo_capture(&args, &repo, &repo) {
        Ok(res) => res,
        Err(err) => return emit("BLAST_RADIUS_VERDICT=FAIL", &err, ""),
    };
    let combined = format!(
        "$ cargo {}\nrc={rc}\n--- stdout ---\n{stdout}\n--- stderr ---\n{stderr}\n",
        args.join(" ")
    );
    let summary = parse_cargo_test_summary(&format!("{stdout}\n{stderr}"));
    if rc == 0
        && summary.total_passed >= 1
        && summary.total_failed == 0
        && !summary.any_failed_status
    {
        emit(
            "BLAST_RADIUS_VERDICT=PASS",
            &format!(
                "crate={proof_crate} filter={proof_filter} passed={}",
                summary.total_passed
            ),
            &combined,
        )
    } else {
        emit(
            "BLAST_RADIUS_VERDICT=FAIL",
            &format!(
                "crate={proof_crate} filter={proof_filter} rc={rc} passed={} failed={}",
                summary.total_passed, summary.total_failed
            ),
            &combined,
        )
    }
}

fn match_open_fence(line: &str) -> Option<(char, usize)> {
    let leading = line
        .bytes()
        .take_while(|b| *b == b' ' || *b == b'\t')
        .count();
    if leading > 3 {
        return None;
    }
    let rest = line.get(leading..)?;
    let first = rest.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let marker_len = rest.chars().take_while(|c| *c == first).count();
    if marker_len < 3 {
        return None;
    }
    let info = rest.get(marker_len..).unwrap_or("");
    if first == '`' && info.contains('`') {
        return None;
    }
    Some((first, marker_len))
}

fn match_close_fence(line: &str, fence_char: char, fence_len: usize) -> bool {
    let leading = line
        .bytes()
        .take_while(|b| *b == b' ' || *b == b'\t')
        .count();
    if leading > 3 {
        return false;
    }
    let Some(rest) = line.get(leading..) else {
        return false;
    };
    let count = rest.chars().take_while(|c| *c == fence_char).count();
    if count < fence_len {
        return false;
    }
    rest.get(count..).is_some_and(|t| t.trim().is_empty())
}

pub fn extract_fenced_digests(content: &str) -> Vec<String> {
    let mut digests = Vec::new();
    let mut in_fence = false;
    let mut fence_char = '`';
    let mut fence_len = 0usize;
    let mut buf: Vec<&str> = Vec::new();
    for raw in content.lines() {
        if !in_fence {
            if let Some((ch, len)) = match_open_fence(raw) {
                in_fence = true;
                fence_char = ch;
                fence_len = len;
                buf.clear();
                buf.push(raw);
            }
        } else {
            buf.push(raw);
            if match_close_fence(raw, fence_char, fence_len) {
                digests.push(sha256_hex(buf.join("\n").as_bytes()));
                in_fence = false;
                buf.clear();
            }
        }
    }
    if in_fence && !buf.is_empty() {
        digests.push(sha256_hex(buf.join("\n").as_bytes()));
    }
    digests
}

fn stat_repo_entry(repo: &Path, rel_path: &str) -> Value {
    let p = repo.join(rel_path);
    let Ok(meta) = fs::symlink_metadata(&p) else {
        return json!({"kind": "missing", "mode": Value::Null, "sha256": Value::Null});
    };
    if meta.file_type().is_symlink() {
        let target = fs::read_link(&p)
            .map(|t| t.to_string_lossy().into_owned())
            .unwrap_or_default();
        return json!({"kind": "symlink", "target": target, "mode": Value::Null, "sha256": Value::Null});
    }
    let readonly = meta.permissions().readonly();
    if meta.is_file() {
        let digest = fs::read(&p).map(|b| sha256_hex(&b)).unwrap_or_default();
        json!({"kind": "file", "readonly": readonly, "sha256": digest})
    } else {
        json!({"kind": "other", "readonly": readonly, "sha256": Value::Null})
    }
}

pub fn unslop_init(repo_arg: &str, raw_stdin: &str) -> i32 {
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
        "SCOPE_FILES",
        "DECISIONS_TSV",
        "TRUSTED_TOOLS_DIR",
    ];
    let ctx = parse_kv_or_json_context(raw_stdin, ALLOWED);
    let (run_dir, standalone) = match resolve_or_create_run_dir(&ctx, "kiln-unslop-prose.") {
        Ok(pair) => pair,
        Err(err) => {
            eprintln!("ERROR: {err}");
            return 1;
        }
    };

    let pre_agent_rev = match resolve_jj_commit_id(&repo, "@") {
        Ok(id) => id,
        Err(err) => {
            eprintln!("ERROR: {err}");
            return 1;
        }
    };
    let target_rev = ctx
        .get("TARGET_REV")
        .filter(|s| !s.is_empty())
        .cloned()
        .unwrap_or_else(|| pre_agent_rev.clone());

    let names_out = match run_cmd_capture(
        "jj",
        &["diff", "-r", &target_rev, "--name-only"],
        Some(&repo),
    ) {
        Ok((0, out, _)) => out,
        Ok((_, _, err)) => {
            eprintln!(
                "ERROR: jj diff -r {target_rev} --name-only failed: {}",
                err.trim()
            );
            return 1;
        }
        Err(err) => {
            eprintln!("ERROR: {err}");
            return 1;
        }
    };

    let wc_out = match run_cmd_capture("jj", &["diff", "--name-only"], Some(&repo)) {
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

    let include_prompts = std::env::var("UNSLOP_INCLUDE_PROMPTS").as_deref() == Ok("1");
    let cand_names: Vec<String> = if let Some(sf) = ctx.get("SCOPE_FILES").filter(|s| !s.is_empty())
    {
        let sf_path = Path::new(sf);
        if !is_non_symlink_file(sf_path) {
            eprintln!("ERROR: SCOPE_FILES does not exist: {}", sf_path.display());
            return 1;
        }
        match fs::read_to_string(sf_path) {
            Ok(t) => t
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_owned)
                .collect(),
            Err(err) => {
                eprintln!("ERROR: failed to read SCOPE_FILES: {err}");
                return 1;
            }
        }
    } else {
        names_out
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_owned)
            .collect()
    };

    let mut sorted_cands = cand_names;
    sorted_cands.sort();
    let mut targets: Vec<String> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for raw_rel in sorted_cands {
        let Some(canon) = canonicalize_safe_repo_file(&repo, &raw_rel) else {
            continue;
        };
        if !canon.ends_with(".md") {
            continue;
        }
        if !include_prompts
            && (canon == "workflows/prompts" || canon.starts_with("workflows/prompts/"))
        {
            continue;
        }
        if seen.insert(canon.clone()) {
            targets.push(canon);
        }
    }

    let targets_file = run_dir.join("unslop-targets.txt");
    let targets_body = if targets.is_empty() {
        String::new()
    } else {
        format!("{}\n", targets.join("\n"))
    };
    if let Err(err) = write_file_plain(&targets_file, targets_body.as_bytes()) {
        eprintln!("ERROR: {err}");
        return 1;
    }

    let wc_paths: BTreeSet<String> = wc_out
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect();
    let mut non_target_entries = Map::new();
    for rel in wc_paths {
        if !seen.contains(&rel) {
            non_target_entries.insert(rel.clone(), stat_repo_entry(&repo, &rel));
        }
    }

    let mut target_snapshots = Map::new();
    for rel in &targets {
        let fp = repo.join(rel);
        let raw_bytes = match fs::read(&fp) {
            Ok(b) => b,
            Err(err) => {
                eprintln!("ERROR: failed to read target {rel}: {err}");
                return 1;
            }
        };
        let text = match String::from_utf8(raw_bytes.clone()) {
            Ok(s) => s,
            Err(err) => {
                eprintln!("ERROR: non-UTF-8 target {rel}: {err}");
                return 1;
            }
        };
        let readonly = fs::metadata(&fp)
            .map(|m| m.permissions().readonly())
            .unwrap_or(false);
        target_snapshots.insert(
            rel.clone(),
            json!({
                "readonly": readonly,
                "sha256": sha256_hex(&raw_bytes),
                "nonempty": !text.trim().is_empty(),
                "fenced_digests": extract_fenced_digests(&text),
            }),
        );
    }

    let snapshot = json!({
        "pre_agent_rev": pre_agent_rev,
        "targets": targets,
        "target_snapshots": Value::Object(target_snapshots),
        "non_target_entries": Value::Object(non_target_entries),
    });
    let snapshot_file = run_dir.join("unslop-pre-snapshot.json");
    if let Err(err) = write_canonical_json_file(&snapshot_file, &snapshot, None) {
        eprintln!("ERROR: {err}");
        return 1;
    }

    let manifest = json!({
        "workflow": "kiln-unslop-prose",
        "run_dir": run_dir.to_string_lossy(),
        "target_rev": target_rev,
        "targets_file": targets_file.to_string_lossy(),
        "snapshot_file": snapshot_file.to_string_lossy(),
        "target_count": targets.len(),
    });
    if let Err(err) =
        write_canonical_json_file(&run_dir.join("unslop-prose-context.json"), &manifest, None)
    {
        eprintln!("ERROR: {err}");
        return 1;
    }
    if standalone {
        let env_txt = format!(
            "RUN_DIR={}\nTARGET_REV={target_rev}\nTARGET_COUNT={}\n",
            run_dir.display(),
            targets.len()
        );
        let _ = write_file_plain(&run_dir.join("context.env"), env_txt.as_bytes());
    }

    println!("RUN_DIR={}", run_dir.display());
    println!("TARGET_REV={target_rev}");
    println!("TARGETS_FILE={}", targets_file.display());
    println!("TARGET_COUNT={}", targets.len());
    0
}

fn strip_inline_code(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let n = chars.len();
    let mut out = String::with_capacity(line.len());
    let mut i = 0usize;
    while i < n {
        if chars.get(i) == Some(&'`') {
            let mut j = i;
            while chars.get(j) == Some(&'`') {
                j = j.saturating_add(1);
            }
            let ticks = j.saturating_sub(i);
            let mut close = None;
            let mut k = j;
            while k.saturating_add(ticks) <= n {
                let mut matched = true;
                for t in 0..ticks {
                    if chars.get(k.saturating_add(t)) != Some(&'`') {
                        matched = false;
                        break;
                    }
                }
                if matched {
                    close = Some(k);
                    break;
                }
                k = k.saturating_add(1);
            }
            if let Some(cpos) = close {
                i = cpos.saturating_add(ticks);
                continue;
            }
            for idx in i..j {
                if let Some(&ch) = chars.get(idx) {
                    out.push(ch);
                }
            }
            i = j;
        } else {
            if let Some(&ch) = chars.get(i) {
                out.push(ch);
            }
            i = i.saturating_add(1);
        }
    }
    out
}

fn find_word_boundary_matches_ci(line: &str, needle: &str) -> Vec<String> {
    let lower = line.to_ascii_lowercase();
    let mut matches = Vec::new();
    let mut offset = 0usize;
    while let Some(pos) = lower.get(offset..).and_then(|s| s.find(needle)) {
        let abs = offset.saturating_add(pos);
        let end = abs.saturating_add(needle.len());
        let before_ok = abs == 0
            || lower
                .get(..abs)
                .and_then(|s| s.chars().next_back())
                .is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
        let after_ok = lower
            .get(end..)
            .and_then(|s| s.chars().next())
            .is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
        if before_ok && after_ok {
            let orig = line.get(abs..end).unwrap_or(needle);
            matches.push(orig.to_owned());
        }
        offset = abs.saturating_add(1);
    }
    matches
}

pub fn unslop_verify(repo_arg: &str, raw_stdin: &str) -> i32 {
    let repo = match fs::canonicalize(repo_arg) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("unslop lint error: invalid --repo {repo_arg}: {err}");
            println!("UNSLOP_VERDICT=FAIL");
            return 0;
        }
    };
    let arms = match parse_merge_arms(raw_stdin) {
        Ok(a) => a,
        Err(err) => {
            eprintln!("unslop lint error: {err}");
            println!("UNSLOP_VERDICT=FAIL");
            return 0;
        }
    };
    let Some(trusted_text) = arms.get("trusted_context") else {
        eprintln!("unslop lint error: missing trusted_context arm in merge payload");
        println!("UNSLOP_VERDICT=FAIL");
        return 0;
    };
    let Some(run_dir_val) = find_kv_in_text(trusted_text, "RUN_DIR") else {
        eprintln!("unslop lint error: missing RUN_DIR in trusted_context");
        println!("UNSLOP_VERDICT=FAIL");
        return 0;
    };
    let run_dir = match validate_owner_private_dir(Path::new(&run_dir_val), true) {
        Ok(d) => d,
        Err(err) => {
            eprintln!("unslop lint error: {err}");
            println!("UNSLOP_VERDICT=FAIL");
            return 0;
        }
    };

    let ctx_path = run_dir.join("unslop-prose-context.json");
    let log_path = run_dir.join("unslop-lint.log");
    let verdict_path = run_dir.join("kiln-unslop-prose.verdict");

    let emit = |verdict: &str, lines: &[String]| -> i32 {
        let log_body = if lines.is_empty() {
            String::new()
        } else {
            format!("{}\n", lines.join("\n"))
        };
        let _ = write_file_plain(&log_path, log_body.as_bytes());
        let _ = write_file_plain(&verdict_path, format!("{verdict}\n").as_bytes());
        if !log_body.is_empty() {
            eprintln!("{}", log_body.trim_end_matches('\n'));
        }
        println!("{verdict}");
        0
    };

    if !is_non_symlink_file(&ctx_path) {
        return emit(
            "UNSLOP_VERDICT=FAIL",
            &[format!("missing trusted context: {}", ctx_path.display())],
        );
    }

    let ctx: Value = match fs::read_to_string(&ctx_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
    {
        Some(v) => v,
        None => {
            return emit(
                "UNSLOP_VERDICT=FAIL",
                &[String::from("invalid context JSON")],
            );
        }
    };
    if ctx.get("workflow").and_then(Value::as_str) != Some("kiln-unslop-prose")
        || ctx.get("run_dir").and_then(Value::as_str) != Some(&run_dir.to_string_lossy())
    {
        return emit(
            "UNSLOP_VERDICT=FAIL",
            &[String::from("context run_dir/workflow mismatch")],
        );
    }

    let snapshot_path = PathBuf::from(
        ctx.get("snapshot_file")
            .and_then(Value::as_str)
            .unwrap_or(""),
    );
    if !snapshot_path.is_file() {
        return emit(
            "UNSLOP_VERDICT=FAIL",
            &[format!(
                "missing pre-agent snapshot: {}",
                snapshot_path.display()
            )],
        );
    }
    let snap: Value = match fs::read_to_string(&snapshot_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
    {
        Some(v) => v,
        None => {
            return emit(
                "UNSLOP_VERDICT=FAIL",
                &[String::from("invalid snapshot JSON")],
            );
        }
    };

    let pre_agent_rev = snap
        .get("pre_agent_rev")
        .and_then(Value::as_str)
        .unwrap_or("");
    if pre_agent_rev.is_empty() {
        return emit(
            "UNSLOP_VERDICT=FAIL",
            &[String::from("missing pre_agent_rev in pre-agent snapshot")],
        );
    }
    let targets: Vec<String> = snap
        .get("targets")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let target_set: BTreeSet<String> = targets.iter().cloned().collect();
    let pre_non_target_entries = snap
        .get("non_target_entries")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let target_snapshots = snap
        .get("target_snapshots")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    let mut issues: Vec<String> = Vec::new();

    match run_cmd_capture(
        "jj",
        &["diff", "--from", pre_agent_rev, "--to", "@", "--name-only"],
        Some(&repo),
    ) {
        Ok((0, out, _)) => {
            let changed: BTreeSet<String> = out
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_owned)
                .collect();
            for rel in changed {
                if !target_set.contains(&rel) {
                    issues.push(format!(
                        "SCOPE_VIOLATION: non-target changed since PRE_AGENT_REV ({pre_agent_rev}): {rel}"
                    ));
                }
            }
        }
        Ok((_, _, err)) => {
            return emit(
                "UNSLOP_VERDICT=FAIL",
                &[format!(
                    "jj diff --from {pre_agent_rev} --to @ --name-only failed: {}",
                    err.trim()
                )],
            );
        }
        Err(err) => return emit("UNSLOP_VERDICT=FAIL", &[err]),
    }

    let post_wc: BTreeSet<String> =
        match run_cmd_capture("jj", &["diff", "--name-only"], Some(&repo)) {
            Ok((0, out, _)) => out
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_owned)
                .collect(),
            Ok((_, _, err)) => {
                return emit(
                    "UNSLOP_VERDICT=FAIL",
                    &[format!("jj diff --name-only failed: {}", err.trim())],
                );
            }
            Err(err) => return emit("UNSLOP_VERDICT=FAIL", &[err]),
        };

    let mut union_non_target: BTreeSet<String> = pre_non_target_entries.keys().cloned().collect();
    for rel in &post_wc {
        if !target_set.contains(rel) {
            union_non_target.insert(rel.clone());
        }
    }
    for rel in union_non_target {
        match pre_non_target_entries.get(&rel) {
            None => {
                issues.push(format!(
                    "SCOPE_VIOLATION: file modified outside unslop-targets.txt: {rel}"
                ));
            }
            Some(pre_entry) => {
                let cur_entry = stat_repo_entry(&repo, &rel);
                if &cur_entry != pre_entry {
                    issues.push(format!(
                        "SCOPE_VIOLATION: non-target file content or mode changed during unslop run: {rel}"
                    ));
                }
            }
        }
    }

    const BANNED_WORDS: &[&str] = &[
        "additionally",
        "crucial",
        "delve",
        "enduring",
        "enhance",
        "fostering",
        "garner",
        "interplay",
        "intricate",
        "pivotal",
        "showcase",
        "tapestry",
        "testament",
        "underscore",
        "vibrant",
        "substrate",
        "wedge",
        "vector",
        "nexus",
        "primitive",
        "harness",
        "scaffolding",
        "paradigm",
        "ratchet",
        "flywheel",
    ];
    const BANNED_PHRASES: &[&str] = &["in order to", "it is important to note", "north star"];

    for rel in &targets {
        let fp = repo.join(rel);
        if !is_non_symlink_file(&fp) {
            issues.push(format!("TARGET_MISSING: {rel}"));
            continue;
        }
        let content = match fs::read_to_string(&fp) {
            Ok(c) => c,
            Err(err) => {
                issues.push(format!("TARGET_UNREADABLE: {rel}: {err}"));
                continue;
            }
        };

        let pre_info = target_snapshots.get(rel).and_then(Value::as_object);
        let cur_readonly = fs::metadata(&fp)
            .map(|m| m.permissions().readonly())
            .unwrap_or(false);
        if let Some(pre_ro) = pre_info
            .and_then(|o| o.get("readonly"))
            .and_then(Value::as_bool)
            && cur_readonly != pre_ro
        {
            issues.push(format!(
                "TARGET_MODE_CHANGED: {rel} (before readonly={pre_ro}, after readonly={cur_readonly})"
            ));
        }
        if pre_info
            .and_then(|o| o.get("nonempty"))
            .and_then(Value::as_bool)
            == Some(true)
            && content.trim().is_empty()
        {
            issues.push(format!("TARGET_TRUNCATED_EMPTY: {rel}"));
            continue;
        }

        let mut in_fence = false;
        let mut fence_char = '`';
        let mut fence_len = 0usize;
        let mut fence_buf: Vec<&str> = Vec::new();
        let mut post_fenced_digests: Vec<String> = Vec::new();

        for (idx, raw) in content.lines().enumerate() {
            let lineno = idx.saturating_add(1);
            if !in_fence {
                if let Some((ch, len)) = match_open_fence(raw) {
                    in_fence = true;
                    fence_char = ch;
                    fence_len = len;
                    fence_buf.clear();
                    fence_buf.push(raw);
                    continue;
                }
            } else {
                fence_buf.push(raw);
                if match_close_fence(raw, fence_char, fence_len) {
                    post_fenced_digests.push(sha256_hex(fence_buf.join("\n").as_bytes()));
                    in_fence = false;
                    fence_buf.clear();
                }
                continue;
            }

            let prose = strip_inline_code(raw);
            for w in BANNED_WORDS {
                for matched in find_word_boundary_matches_ci(&prose, w) {
                    issues.push(format!("{rel}:{lineno}: banned word '{matched}'"));
                }
            }
            for p in BANNED_PHRASES {
                for matched in find_word_boundary_matches_ci(&prose, p) {
                    issues.push(format!("{rel}:{lineno}: banned phrase '{matched}'"));
                }
            }
            if prose.contains('\u{2013}') || prose.contains('\u{2014}') {
                issues.push(format!("{rel}:{lineno}: em/en dash in prose (Rule 13)"));
            }
        }

        if in_fence && !fence_buf.is_empty() {
            post_fenced_digests.push(sha256_hex(fence_buf.join("\n").as_bytes()));
        }

        let expected_fenced: Vec<String> = pre_info
            .and_then(|o| o.get("fenced_digests"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        if post_fenced_digests != expected_fenced {
            issues.push(format!(
                "FENCED_CODE_MUTATED: {rel} (before={} blocks, after={} blocks)",
                expected_fenced.len(),
                post_fenced_digests.len()
            ));
        }
    }

    if issues.is_empty() {
        emit(
            "UNSLOP_VERDICT=PASS",
            &[format!("files_checked={} violations=0", targets.len())],
        )
    } else {
        emit("UNSLOP_VERDICT=FAIL", &issues)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fenced_digests_and_inline_code_stripping() {
        let md = "Prose with `delve` and ``ratchet``.\n```rust\nfn delve() {}\n```\nClean line.\n";
        let digests = extract_fenced_digests(md);
        assert_eq!(digests.len(), 1);
        let stripped = strip_inline_code("Prose with `delve` and ``ratchet`` here.");
        assert!(!stripped.contains("delve"));
        assert!(!stripped.contains("ratchet"));
        assert!(stripped.contains("Prose with"));
    }

    #[test]
    fn allowed_doc_path_is_strict_positive_allowlist() {
        assert!(is_allowed_doc_path("README.md"));
        assert!(is_allowed_doc_path("AGENTS.md"));
        assert!(is_allowed_doc_path("docs/guide/foo.md"));
        assert!(!is_allowed_doc_path("notes.md"));
        assert!(!is_allowed_doc_path("docs/../README.md"));
        assert!(!is_allowed_doc_path("crates/a/README.md"));
    }
}
