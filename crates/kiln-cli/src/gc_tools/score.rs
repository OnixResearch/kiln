//! Deterministic garbage-collection scorecard (`kiln-gc-score`).

use crate::gc_tools::score_lexer::{
    count_cargo_dead_code_warnings, count_rust_allow_expect_attributes,
};
use crate::gc_tools::util::{
    canonical_json, has_symlink_component, path_to_posix, posix_normpath, resolve_vein_bin,
    sha256_hex, strict_u64, write_file_plain,
};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const GOD_FILE_LINE_THRESHOLD: usize = 1500;
const VEIN_MAX_MATCHES: usize = 100_000;
const VEIN_TIMEOUT_SECS: u64 = 120;

const SKIP_DIRS: &[&str] = &[
    ".git",
    ".jj",
    ".direnv",
    ".worktrees",
    ".cargo",
    ".cairn",
    "target",
    "vendor",
    "vendor-cargo-deps",
    "node_modules",
    "result",
];

const REQUIRED_SCORE_KEYS: &[&str] = &[
    "vein_status",
    "vein_matches",
    "vein_dup_lines",
    "prod_allow_suppressions",
    "god_files_over_1500_loc",
    "dead_code_warnings",
    "prod_loc",
    "work_done",
    "scope_mode",
    "scope_digest",
];

const USAGE: &str = "\
usage: kiln-gc-score <subcommand> ...

subcommands:
  measure [--repo <dir>] [--out <file>] [--scope-files <file>] [--vein-bin <bin>] [--cargo-log <file>] [--skip-vein]
  compare <before> <after> [--strict] [--allow-no-op] [--allow-loc-increase-if-vein-drops]
";

#[derive(Debug, Default)]
struct MeasureArgs {
    repo: String,
    out: Option<String>,
    scope_files: Option<String>,
    vein_bin: Option<String>,
    cargo_log: Option<String>,
    skip_vein: bool,
}

#[derive(Debug, Default)]
struct CompareArgs {
    before: String,
    after: String,
    strict: bool,
    allow_no_op: bool,
    allow_loc_increase_if_vein_drops: bool,
}

fn normalize_rel_path(path_str: &str, repo_root: Option<&Path>) -> String {
    let mut cleaned = path_str.trim().replace('\\', "/");
    if let Some(root) = repo_root {
        let resolved = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        let mut prefix = path_to_posix(&resolved);
        while prefix.ends_with('/') {
            prefix.pop();
        }
        prefix.push('/');
        if let Some(rest) = cleaned.strip_prefix(&prefix) {
            cleaned = rest.to_owned();
        }
    }
    while let Some(rest) = cleaned.strip_prefix("./") {
        cleaned = rest.to_owned();
    }
    if cleaned.is_empty() {
        return String::new();
    }
    let norm = posix_normpath(&cleaned);
    if norm == "." { String::new() } else { norm }
}

fn is_crate_rs(rel_posix: &str) -> bool {
    let parts: Vec<&str> = rel_posix.split('/').collect();
    parts.len() >= 2 && parts.first().copied() == Some("crates") && rel_posix.ends_with(".rs")
}

fn is_prod_crate_rs(rel_posix: &str) -> bool {
    is_crate_rs(rel_posix)
        && rel_posix.split('/').nth(2) == Some("src")
        && rel_posix.split('/').count() >= 4
}

fn walk_rs_files(repo_resolved: &Path, base_dir: &Path) -> (Vec<(String, PathBuf)>, usize) {
    let mut results = Vec::new();
    let mut errors = 0usize;

    match fs::symlink_metadata(base_dir) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return (results, 0),
        Err(err) => {
            eprintln!("kiln-gc-score: walk error on {}: {err}", base_dir.display());
            return (results, 1);
        }
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                eprintln!(
                    "kiln-gc-score: refusing symlinked directory: {}",
                    base_dir.display()
                );
                return (results, 1);
            }
            if !meta.is_dir() {
                eprintln!(
                    "kiln-gc-score: expected directory at {}",
                    base_dir.display()
                );
                return (results, 1);
            }
        }
    }

    let mut stack = vec![base_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = match fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(err) => {
                errors = errors.saturating_add(1);
                eprintln!("kiln-gc-score: walk error: {err}");
                continue;
            }
        };
        let mut subdirs = Vec::new();
        let mut files = Vec::new();
        for item in entries {
            let entry = match item {
                Ok(e) => e,
                Err(err) => {
                    errors = errors.saturating_add(1);
                    eprintln!("kiln-gc-score: walk error: {err}");
                    continue;
                }
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            let meta = match fs::symlink_metadata(&path) {
                Ok(m) => m,
                Err(err) => {
                    errors = errors.saturating_add(1);
                    eprintln!("kiln-gc-score: walk error: {err}");
                    continue;
                }
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                if !SKIP_DIRS.contains(&name.as_str()) {
                    subdirs.push((name, path));
                }
            } else if meta.is_file() && name.ends_with(".rs") {
                files.push((name, path));
            }
        }
        subdirs.sort_by(|a, b| a.0.cmp(&b.0));
        for (_, sub) in subdirs.into_iter().rev() {
            stack.push(sub);
        }
        files.sort_by(|a, b| a.0.cmp(&b.0));
        for (_, full_path) in files {
            if let Ok(rel) = full_path.strip_prefix(repo_resolved) {
                results.push((path_to_posix(rel), full_path));
            }
        }
    }

    results.sort_by(|a, b| a.0.cmp(&b.0));
    (results, errors)
}

fn load_scope_files(
    repo_resolved: &Path,
    scope_path: &Path,
) -> (Vec<(String, PathBuf)>, BTreeSet<String>, String, usize) {
    let mut errors = 0usize;
    let raw_bytes = match fs::read(scope_path) {
        Ok(b) => b,
        Err(err) => {
            eprintln!(
                "kiln-gc-score: failed to read --scope-files {}: {err}",
                scope_path.display()
            );
            return (Vec::new(), BTreeSet::new(), sha256_hex(b""), 1);
        }
    };
    let raw_text = String::from_utf8_lossy(&raw_bytes);
    let mut scope_set = BTreeSet::new();
    let mut rs_map: BTreeMap<String, PathBuf> = BTreeMap::new();

    for raw_line in raw_text.lines() {
        let stripped = raw_line.trim().replace('\\', "/");
        if stripped.is_empty() {
            continue;
        }
        if stripped.starts_with('/') {
            errors = errors.saturating_add(1);
            eprintln!("kiln-gc-score: absolute scope path rejected: {raw_line:?}");
            continue;
        }

        let raw_parts: Vec<&str> = stripped
            .split('/')
            .filter(|p| !p.is_empty() && *p != ".")
            .collect();
        if raw_parts.contains(&"..") {
            errors = errors.saturating_add(1);
            eprintln!("kiln-gc-score: scope path escapes repo root: {raw_line:?}");
            continue;
        }

        let rel = raw_parts.join("/");
        if rel.is_empty() {
            continue;
        }

        if has_symlink_component(repo_resolved, &rel) {
            errors = errors.saturating_add(1);
            eprintln!("kiln-gc-score: symlink component rejected in scope path: {rel}");
            continue;
        }

        let candidate = repo_resolved.join(&rel);
        if candidate.exists() {
            let Ok(resolved) = fs::canonicalize(&candidate) else {
                errors = errors.saturating_add(1);
                eprintln!("kiln-gc-score: failed to resolve scope path: {rel}");
                continue;
            };
            let Ok(rel_after) = resolved.strip_prefix(repo_resolved) else {
                errors = errors.saturating_add(1);
                eprintln!("kiln-gc-score: scope path escapes repo root after resolve: {rel}");
                continue;
            };
            let canonical_rel = path_to_posix(rel_after);
            if canonical_rel != rel {
                errors = errors.saturating_add(1);
                eprintln!("kiln-gc-score: symlink/alias path rejected: {rel} -> {canonical_rel}");
                continue;
            }
            scope_set.insert(canonical_rel.clone());
            if canonical_rel.ends_with(".rs") && resolved.is_file() {
                rs_map.insert(canonical_rel, resolved);
            }
        } else {
            scope_set.insert(rel);
        }
    }

    let joined: Vec<&str> = scope_set.iter().map(String::as_str).collect();
    let digest = sha256_hex(joined.join("\n").as_bytes());
    let rs_files = rs_map.into_iter().collect();
    (rs_files, scope_set, digest, errors)
}

fn parse_match_unit_lines(unit: &Map<String, Value>, side: &str) -> Result<u64, String> {
    if let Some(lc) = strict_u64(unit.get("line_count")) {
        return Ok(lc);
    }
    if let (Some(start), Some(end)) = (
        strict_u64(unit.get("start_line")),
        strict_u64(unit.get("end_line")),
    ) && end >= start
    {
        return Ok(end.saturating_sub(start).saturating_add(1));
    }
    Err(format!(
        "vein match {side} unit missing valid line_count or start_line/end_line"
    ))
}

fn parse_vein_match(item: &Value, repo_root: &Path) -> Result<(String, String, u64), String> {
    let Some(obj) = item.as_object() else {
        return Err(String::from("vein match entry must be an object"));
    };
    let (Some(left), Some(right)) = (
        obj.get("left").and_then(Value::as_object),
        obj.get("right").and_then(Value::as_object),
    ) else {
        return Err(String::from(
            "vein match missing dict 'left' or 'right' unit",
        ));
    };
    let Some(left_raw) = left
        .get("path")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    else {
        return Err(String::from(
            "vein match left.path must be a non-empty string",
        ));
    };
    let Some(right_raw) = right
        .get("path")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    else {
        return Err(String::from(
            "vein match right.path must be a non-empty string",
        ));
    };
    let left_path = normalize_rel_path(left_raw, Some(repo_root));
    let right_path = normalize_rel_path(right_raw, Some(repo_root));
    if left_path.is_empty() || right_path.is_empty() {
        return Err(String::from(
            "vein match left.path or right.path normalized to empty",
        ));
    }

    let dup_lines = if obj.contains_key("dup_lines") {
        strict_u64(obj.get("dup_lines"))
            .ok_or_else(|| String::from("vein match dup_lines must be a non-negative int"))?
    } else {
        let left_lines = parse_match_unit_lines(left, "left")?;
        let right_lines = parse_match_unit_lines(right, "right")?;
        left_lines.min(right_lines)
    };
    Ok((left_path, right_path, dup_lines))
}

fn run_command_with_timeout(
    program: &Path,
    args: &[String],
    timeout: Duration,
) -> Result<(i32, String, String), String> {
    let mut child = Command::new(program)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("{err}"))?;

    let mut child_stdout = child.stdout.take();
    let mut child_stderr = child.stderr.take();

    let out_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut r) = child_stdout {
            let _ = r.read_to_end(&mut buf);
        }
        buf
    });
    let err_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut r) = child_stderr {
            let _ = r.read_to_end(&mut buf);
        }
        buf
    });

    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if start.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = out_handle.join();
                    let _ = err_handle.join();
                    return Err(format!("timed out after {}s", timeout.as_secs()));
                }
                thread::sleep(Duration::from_millis(20));
            }
            Err(err) => {
                let _ = child.kill();
                let _ = out_handle.join();
                let _ = err_handle.join();
                return Err(format!("{err}"));
            }
        }
    };

    let stdout_bytes = out_handle.join().unwrap_or_default();
    let stderr_bytes = err_handle.join().unwrap_or_default();
    Ok((
        status.code().unwrap_or(1),
        String::from_utf8_lossy(&stdout_bytes).into_owned(),
        String::from_utf8_lossy(&stderr_bytes).into_owned(),
    ))
}

fn evaluate_vein_report_json(
    stdout: &str,
    repo_root: &Path,
    scope_set: Option<&BTreeSet<String>>,
) -> (&'static str, Option<u64>, Option<u64>, usize) {
    let report: Value = match serde_json::from_str(stdout) {
        Ok(v) => v,
        Err(err) => {
            eprintln!("kiln-gc-score: invalid JSON from vein: {err}");
            return ("error", None, None, 1);
        }
    };

    let Some(obj) = report.as_object() else {
        eprintln!("kiln-gc-score: vein report missing 'matches' list");
        return ("error", None, None, 1);
    };
    let Some(matches) = obj.get("matches").and_then(Value::as_array) else {
        eprintln!("kiln-gc-score: vein report missing 'matches' list");
        return ("error", None, None, 1);
    };

    for counter_key in [
        "files_indexed",
        "units_indexed",
        "files_skipped_parse_error",
    ] {
        if strict_u64(obj.get(counter_key)).is_none() {
            eprintln!(
                "kiln-gc-score: vein report missing or invalid non-negative int {counter_key:?}: {:?}",
                obj.get(counter_key)
            );
            return ("error", None, None, 1);
        }
    }

    let files_indexed = strict_u64(obj.get("files_indexed")).unwrap_or(0);
    if files_indexed < 1 {
        eprintln!("kiln-gc-score: vein reported files_indexed={files_indexed} (< 1)");
        return ("error", None, None, 1);
    }
    let files_skipped = strict_u64(obj.get("files_skipped_parse_error")).unwrap_or(0);
    if files_skipped != 0 {
        eprintln!("kiln-gc-score: vein reported files_skipped_parse_error={files_skipped} (> 0)");
        return ("error", None, None, 1);
    }

    let mut matched_count = 0u64;
    let mut dup_lines_total = 0u64;
    for item in matches {
        let (left_path, right_path, dup_lines) = match parse_vein_match(item, repo_root) {
            Ok(m) => m,
            Err(err) => {
                eprintln!("kiln-gc-score: malformed vein report: {err}");
                return ("error", None, None, 1);
            }
        };
        if let Some(scope) = scope_set
            && !scope.contains(&left_path)
            && !scope.contains(&right_path)
        {
            continue;
        }
        matched_count = matched_count.saturating_add(1);
        dup_lines_total = dup_lines_total.saturating_add(dup_lines);
    }

    ("ok", Some(matched_count), Some(dup_lines_total), 0)
}

fn run_vein_scan(
    repo_root: &Path,
    vein_bin_arg: Option<&str>,
    skip_vein: bool,
    scope_set: Option<&BTreeSet<String>>,
) -> (&'static str, Option<u64>, Option<u64>, usize) {
    if skip_vein {
        return ("skipped", None, None, 0);
    }

    let Some(vein_bin) = resolve_vein_bin(vein_bin_arg) else {
        eprintln!("kiln-gc-score: vein binary not found");
        return ("error", None, None, 1);
    };

    let args = vec![
        String::from("--json"),
        String::from("--min-jaccard"),
        String::from("0.40"),
        String::from("--max-matches"),
        VEIN_MAX_MATCHES.to_string(),
        repo_root.to_string_lossy().into_owned(),
    ];

    let (code, stdout, stderr) =
        match run_command_with_timeout(&vein_bin, &args, Duration::from_secs(VEIN_TIMEOUT_SECS)) {
            Ok(res) => res,
            Err(err) => {
                eprintln!("kiln-gc-score: vein execution failed: {err}");
                return ("error", None, None, 1);
            }
        };

    if code != 0 {
        eprintln!(
            "kiln-gc-score: vein exited with status {code}: {}",
            stderr.trim()
        );
        return ("error", None, None, 1);
    }

    evaluate_vein_report_json(&stdout, repo_root, scope_set)
}

fn cmd_measure(args: &MeasureArgs) -> i32 {
    let repo_root = match fs::canonicalize(&args.repo) {
        Ok(p) => p,
        Err(_) => {
            eprintln!("kiln-gc-score: repo path is not a directory: {}", args.repo);
            return 2;
        }
    };
    if !repo_root.is_dir() {
        eprintln!(
            "kiln-gc-score: repo path is not a directory: {}",
            repo_root.display()
        );
        return 2;
    }

    let mut errors = 0usize;
    let (scope_mode, scope_digest, scope_set, crate_rs_files, prod_files) =
        if let Some(ref scope_file) = args.scope_files {
            let (scoped_rs, set, digest, scope_errors) =
                load_scope_files(&repo_root, Path::new(scope_file));
            errors = errors.saturating_add(scope_errors);
            let crate_rs: Vec<(String, PathBuf)> = scoped_rs
                .iter()
                .filter(|(rel, _)| is_crate_rs(rel))
                .cloned()
                .collect();
            let prod: Vec<(String, PathBuf)> = scoped_rs
                .iter()
                .filter(|(rel, _)| is_prod_crate_rs(rel))
                .cloned()
                .collect();
            ("scoped", digest, Some(set), crate_rs, prod)
        } else {
            let (all_crate_rs, walk_errors) = walk_rs_files(&repo_root, &repo_root.join("crates"));
            errors = errors.saturating_add(walk_errors);
            let prod: Vec<(String, PathBuf)> = all_crate_rs
                .iter()
                .filter(|(rel, _)| is_prod_crate_rs(rel))
                .cloned()
                .collect();
            (
                "whole-repo",
                String::from("whole-repo"),
                None,
                all_crate_rs,
                prod,
            )
        };

    let mut unique_files: BTreeMap<String, PathBuf> = BTreeMap::new();
    for (rel, path) in &crate_rs_files {
        unique_files.insert(rel.clone(), path.clone());
    }
    for (rel, path) in &prod_files {
        unique_files.insert(rel.clone(), path.clone());
    }

    let mut file_text_cache: BTreeMap<String, String> = BTreeMap::new();
    let mut files_scanned = 0usize;
    for (rel, path) in unique_files {
        match fs::read(&path) {
            Ok(bytes) => {
                let text = String::from_utf8_lossy(&bytes).into_owned();
                file_text_cache.insert(rel, text);
                files_scanned = files_scanned.saturating_add(1);
            }
            Err(err) => {
                errors = errors.saturating_add(1);
                eprintln!("kiln-gc-score: failed to read {rel}: {err}");
            }
        }
    }

    if scope_mode == "whole-repo" && files_scanned == 0 {
        errors = errors.saturating_add(1);
        eprintln!(
            "kiln-gc-score: whole-repo scan found 0 Rust files under {}",
            repo_root.join("crates").display()
        );
    }

    let mut prod_allow_suppressions = 0usize;
    let mut prod_loc = 0usize;
    for (rel, _) in &prod_files {
        if let Some(text) = file_text_cache.get(rel) {
            prod_loc = prod_loc.saturating_add(text.lines().count());
            prod_allow_suppressions =
                prod_allow_suppressions.saturating_add(count_rust_allow_expect_attributes(text));
        }
    }

    let mut god_files_vec: Vec<(usize, String)> = Vec::new();
    for (rel, _) in &crate_rs_files {
        if let Some(text) = file_text_cache.get(rel) {
            let loc = text.lines().count();
            if loc > GOD_FILE_LINE_THRESHOLD {
                god_files_vec.push((loc, rel.clone()));
            }
        }
    }
    god_files_vec.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let god_files_json: Vec<Value> = god_files_vec
        .iter()
        .map(|(loc, path)| json!({"loc": *loc, "path": path}))
        .collect();

    let dead_code_warnings = if let Some(ref cargo_log) = args.cargo_log {
        let (dcw, log_errors) = count_cargo_dead_code_warnings(Path::new(cargo_log));
        errors = errors.saturating_add(log_errors);
        dcw
    } else {
        None
    };

    let (vein_status, vein_matches, vein_dup_lines, vein_errors) = run_vein_scan(
        &repo_root,
        args.vein_bin.as_deref(),
        args.skip_vein,
        scope_set.as_ref(),
    );
    errors = errors.saturating_add(vein_errors);

    let result = json!({
        "dead_code_warnings": dead_code_warnings,
        "god_files": god_files_json,
        "god_files_over_1500_loc": god_files_vec.len(),
        "prod_allow_suppressions": prod_allow_suppressions,
        "prod_loc": prod_loc,
        "scope_digest": scope_digest,
        "scope_mode": scope_mode,
        "vein_dup_lines": vein_dup_lines,
        "vein_matches": vein_matches,
        "vein_status": vein_status,
        "work_done": {
            "errors": errors,
            "files_scanned": files_scanned,
        },
    });

    let encoded = canonical_json(&result);
    if let Some(ref out) = args.out
        && let Err(err) = write_file_plain(Path::new(out), encoded.as_bytes())
    {
        eprintln!("kiln-gc-score: {err}");
        return 2;
    }

    print!("{encoded}");
    if vein_status == "error" || errors > 0 {
        2
    } else {
        0
    }
}

fn validate_score_doc(doc: &Map<String, Value>, label: &str) -> Result<(), String> {
    let missing: Vec<&str> = REQUIRED_SCORE_KEYS
        .iter()
        .copied()
        .filter(|k| !doc.contains_key(*k))
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "{label}: missing required keys: {}",
            missing.join(", ")
        ));
    }

    let Some(work_done) = doc.get("work_done").and_then(Value::as_object) else {
        return Err(format!("{label}: work_done must be an object"));
    };
    let (Some(wd_errors), Some(wd_files)) = (
        strict_u64(work_done.get("errors")),
        strict_u64(work_done.get("files_scanned")),
    ) else {
        return Err(format!(
            "{label}: work_done.errors and work_done.files_scanned must be non-negative ints"
        ));
    };
    if wd_errors > 0 {
        return Err(format!("{label}: work_done.errors is {wd_errors} (> 0)"));
    }

    let Some(vein_status) = doc.get("vein_status").and_then(Value::as_str) else {
        return Err(format!(
            "{label}: invalid vein_status {:?}",
            doc.get("vein_status")
        ));
    };
    if !matches!(vein_status, "ok" | "skipped" | "error") {
        return Err(format!("{label}: invalid vein_status {vein_status:?}"));
    }
    if vein_status == "error" {
        return Err(format!("{label}: vein_status is 'error'"));
    }
    if vein_status == "ok" {
        if strict_u64(doc.get("vein_matches")).is_none()
            || strict_u64(doc.get("vein_dup_lines")).is_none()
        {
            return Err(format!(
                "{label}: vein_matches and vein_dup_lines must be non-negative ints when vein_status='ok'"
            ));
        }
    } else if vein_status == "skipped"
        && (!doc.get("vein_matches").is_some_and(Value::is_null)
            || !doc.get("vein_dup_lines").is_some_and(Value::is_null))
    {
        return Err(format!(
            "{label}: vein_matches and vein_dup_lines must be null when vein_status='skipped'"
        ));
    }

    for key in [
        "prod_allow_suppressions",
        "god_files_over_1500_loc",
        "prod_loc",
    ] {
        if strict_u64(doc.get(key)).is_none() {
            return Err(format!("{label}: {key} must be a non-negative int"));
        }
    }

    if let Some(dcw) = doc.get("dead_code_warnings")
        && !dcw.is_null()
        && strict_u64(Some(dcw)).is_none()
    {
        return Err(format!(
            "{label}: dead_code_warnings must be a non-negative int or null"
        ));
    }

    let Some(scope_mode) = doc.get("scope_mode").and_then(Value::as_str) else {
        return Err(format!(
            "{label}: invalid scope_mode {:?}",
            doc.get("scope_mode")
        ));
    };
    if !matches!(scope_mode, "whole-repo" | "scoped") {
        return Err(format!("{label}: invalid scope_mode {scope_mode:?}"));
    }
    if scope_mode == "whole-repo" && wd_files == 0 {
        return Err(format!(
            "{label}: work_done.files_scanned must be > 0 in whole-repo mode"
        ));
    }

    let Some(scope_digest) = doc
        .get("scope_digest")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    else {
        return Err(format!("{label}: scope_digest must be a non-empty string"));
    };
    let _ = scope_digest;

    Ok(())
}

fn load_score_doc(path: &Path) -> Result<Map<String, Value>, String> {
    let raw = fs::read_to_string(path)
        .map_err(|err| format!("failed to read {}: {err}", path.display()))?;
    let val: Value = serde_json::from_str(&raw)
        .map_err(|err| format!("invalid JSON in {}: {err}", path.display()))?;
    val.as_object()
        .cloned()
        .ok_or_else(|| format!("{} must contain a JSON object", path.display()))
}

type ScorePair = (Map<String, Value>, Map<String, Value>);

fn load_and_validate_compare_pair(args: &CompareArgs) -> Result<ScorePair, String> {
    let before = load_score_doc(Path::new(&args.before))?;
    let after = load_score_doc(Path::new(&args.after))?;
    validate_score_doc(&before, "before")?;
    validate_score_doc(&after, "after")?;

    let b_vs = before
        .get("vein_status")
        .and_then(Value::as_str)
        .unwrap_or("");
    let a_vs = after
        .get("vein_status")
        .and_then(Value::as_str)
        .unwrap_or("");
    if b_vs != a_vs {
        return Err(format!(
            "mismatched vein_status: before={b_vs:?}, after={a_vs:?}"
        ));
    }
    let b_sm = before
        .get("scope_mode")
        .and_then(Value::as_str)
        .unwrap_or("");
    let a_sm = after
        .get("scope_mode")
        .and_then(Value::as_str)
        .unwrap_or("");
    if b_sm != a_sm {
        return Err(format!(
            "mismatched scope_mode: before={b_sm:?}, after={a_sm:?}"
        ));
    }
    let b_sd = before
        .get("scope_digest")
        .and_then(Value::as_str)
        .unwrap_or("");
    let a_sd = after
        .get("scope_digest")
        .and_then(Value::as_str)
        .unwrap_or("");
    if b_sd != a_sd {
        return Err(format!(
            "mismatched scope_digest: before={b_sd:?}, after={a_sd:?}"
        ));
    }
    let b_dcw_null = before.get("dead_code_warnings").is_some_and(Value::is_null);
    let a_dcw_null = after.get("dead_code_warnings").is_some_and(Value::is_null);
    if b_dcw_null != a_dcw_null {
        return Err(String::from(
            "asymmetric dead_code_warnings: one side is null and the other is measured",
        ));
    }
    Ok((before, after))
}

fn cmd_compare(args: &CompareArgs) -> i32 {
    let (before, after) = match load_and_validate_compare_pair(args) {
        Ok(pair) => pair,
        Err(err) => {
            eprintln!("kiln-gc-score: compare validation error: {err}");
            return 2;
        }
    };

    let numeric_keys = [
        "vein_matches",
        "vein_dup_lines",
        "prod_allow_suppressions",
        "god_files_over_1500_loc",
        "dead_code_warnings",
        "prod_loc",
    ];

    let mut deltas: BTreeMap<&str, Option<i64>> = BTreeMap::new();
    for key in numeric_keys {
        let b_opt = strict_u64(before.get(key));
        let a_opt = strict_u64(after.get(key));
        let delta = match (b_opt, a_opt) {
            (Some(b), Some(a)) => Some((a as i128).saturating_sub(b as i128) as i64),
            _ => None,
        };
        deltas.insert(key, delta);
    }

    let mut regressions: Vec<&str> = Vec::new();
    let mut excused_regressions: Vec<&str> = Vec::new();
    let mut improvements: Vec<&str> = Vec::new();

    for key in [
        "vein_matches",
        "vein_dup_lines",
        "prod_allow_suppressions",
        "god_files_over_1500_loc",
        "dead_code_warnings",
    ] {
        if let Some(Some(delta)) = deltas.get(key) {
            if *delta > 0 {
                regressions.push(key);
            } else if *delta < 0 {
                improvements.push(key);
            }
        }
    }

    let prod_loc_delta = deltas.get("prod_loc").and_then(|v| *v).unwrap_or(0);
    let vein_matches_delta = deltas.get("vein_matches").and_then(|v| *v);
    let b_vs = before
        .get("vein_status")
        .and_then(Value::as_str)
        .unwrap_or("");
    let a_vs = after
        .get("vein_status")
        .and_then(Value::as_str)
        .unwrap_or("");

    if prod_loc_delta > 0 {
        let can_excuse = args.allow_loc_increase_if_vein_drops
            && b_vs == "ok"
            && a_vs == "ok"
            && vein_matches_delta.is_some_and(|d| d < 0);
        if can_excuse {
            excused_regressions.push("prod_loc");
        } else {
            regressions.push("prod_loc");
        }
    } else if prod_loc_delta < 0 {
        improvements.push("prod_loc");
    }

    let strict_progress = regressions.is_empty() && (!improvements.is_empty() || args.allow_no_op);

    let mut deltas_map = Map::new();
    for (k, v) in deltas {
        deltas_map.insert(k.to_owned(), v.map_or(Value::Null, Value::from));
    }

    let verdict = json!({
        "allow_loc_increase_if_vein_drops": args.allow_loc_increase_if_vein_drops,
        "allow_no_op": args.allow_no_op,
        "deltas": Value::Object(deltas_map),
        "excused_regressions": excused_regressions,
        "improvements": improvements,
        "regressions": regressions,
        "strict": args.strict,
        "strict_progress": strict_progress,
    });

    print!("{}", canonical_json(&verdict));
    if args.strict && !strict_progress {
        1
    } else {
        0
    }
}

fn next_flag_value(args: &[String], i: &mut usize, flag: &str) -> Result<String, String> {
    let next_idx = i.saturating_add(1);
    let Some(val) = args.get(next_idx) else {
        return Err(format!("{flag} requires a value"));
    };
    *i = i.saturating_add(2);
    Ok(val.clone())
}

fn parse_measure_args(rest: &[String]) -> Result<MeasureArgs, String> {
    let mut parsed = MeasureArgs {
        repo: String::from("."),
        ..MeasureArgs::default()
    };
    let mut i = 0usize;
    while let Some(arg) = rest.get(i) {
        if arg == "--repo" {
            parsed.repo = next_flag_value(rest, &mut i, "--repo")?;
        } else if let Some(val) = arg.strip_prefix("--repo=") {
            parsed.repo = val.to_owned();
            i = i.saturating_add(1);
        } else if arg == "--out" {
            parsed.out = Some(next_flag_value(rest, &mut i, "--out")?);
        } else if let Some(val) = arg.strip_prefix("--out=") {
            parsed.out = Some(val.to_owned());
            i = i.saturating_add(1);
        } else if arg == "--scope-files" {
            parsed.scope_files = Some(next_flag_value(rest, &mut i, "--scope-files")?);
        } else if let Some(val) = arg.strip_prefix("--scope-files=") {
            parsed.scope_files = Some(val.to_owned());
            i = i.saturating_add(1);
        } else if arg == "--vein-bin" {
            parsed.vein_bin = Some(next_flag_value(rest, &mut i, "--vein-bin")?);
        } else if let Some(val) = arg.strip_prefix("--vein-bin=") {
            parsed.vein_bin = Some(val.to_owned());
            i = i.saturating_add(1);
        } else if arg == "--cargo-log" {
            parsed.cargo_log = Some(next_flag_value(rest, &mut i, "--cargo-log")?);
        } else if let Some(val) = arg.strip_prefix("--cargo-log=") {
            parsed.cargo_log = Some(val.to_owned());
            i = i.saturating_add(1);
        } else if arg == "--skip-vein" {
            parsed.skip_vein = true;
            i = i.saturating_add(1);
        } else {
            return Err(format!("unknown measure argument: {arg}"));
        }
    }
    Ok(parsed)
}

fn parse_compare_args(rest: &[String]) -> Result<CompareArgs, String> {
    let mut parsed = CompareArgs::default();
    let mut positional: Vec<String> = Vec::new();
    let mut i = 0usize;
    while let Some(arg) = rest.get(i) {
        if arg == "--strict" {
            parsed.strict = true;
        } else if arg == "--allow-no-op" {
            parsed.allow_no_op = true;
        } else if arg == "--allow-loc-increase-if-vein-drops" {
            parsed.allow_loc_increase_if_vein_drops = true;
        } else if arg.starts_with('-') {
            return Err(format!("unknown compare flag: {arg}"));
        } else {
            positional.push(arg.clone());
        }
        i = i.saturating_add(1);
    }
    if positional.len() != 2 {
        return Err(String::from(
            "compare requires exactly <before> and <after> positional paths",
        ));
    }
    parsed.before = positional.first().cloned().unwrap_or_default();
    parsed.after = positional.get(1).cloned().unwrap_or_default();
    Ok(parsed)
}

pub fn run(args: &[String]) -> i32 {
    let Some(subcommand) = args.first().map(String::as_str) else {
        eprint!("{USAGE}");
        return 2;
    };
    if matches!(subcommand, "-h" | "--help") {
        print!("{USAGE}");
        return 0;
    }
    let rest = args.get(1..).unwrap_or(&[]);
    if rest.first().is_some_and(|a| a == "-h" || a == "--help") {
        print!("{USAGE}");
        return 0;
    }

    match subcommand {
        "measure" => match parse_measure_args(rest) {
            Ok(parsed) => cmd_measure(&parsed),
            Err(err) => {
                eprintln!("kiln-gc-score: {err}");
                2
            }
        },
        "compare" => match parse_compare_args(rest) {
            Ok(parsed) => cmd_compare(&parsed),
            Err(err) => {
                eprintln!("kiln-gc-score: {err}");
                2
            }
        },
        other => {
            eprintln!("kiln-gc-score: unknown subcommand: {other}");
            eprint!("{USAGE}");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gc_tools::util::create_private_temp_dir;

    fn setup_fixture_repo() -> Result<(PathBuf, PathBuf), String> {
        let tmp = create_private_temp_dir("kiln-gc-score-test.")?;
        let repo = tmp.join("repo");
        fs::create_dir_all(repo.join("crates/alpha/src")).map_err(|e| e.to_string())?;
        fs::create_dir_all(repo.join("crates/alpha/tests")).map_err(|e| e.to_string())?;
        fs::create_dir_all(repo.join("crates/beta/src")).map_err(|e| e.to_string())?;

        let alpha_lib = [
            "#![allow(clippy::too_many_arguments)]",
            "// #[allow(dead_code)] should not be counted",
            "#[allow(dead_code)]",
            "pub fn alpha() -> usize {",
            "    #[expect(unused_variables)]",
            "    let x = 1;",
            "    42",
            "}",
        ]
        .join("\n")
            + "\n";
        fs::write(repo.join("crates/alpha/src/lib.rs"), alpha_lib).map_err(|e| e.to_string())?;
        fs::write(
            repo.join("crates/alpha/tests/it.rs"),
            "#[allow(dead_code)]\nfn helper() {}\n",
        )
        .map_err(|e| e.to_string())?;
        let huge = vec!["pub fn f() {}"; 1505].join("\n") + "\n";
        fs::write(repo.join("crates/beta/src/huge.rs"), huge).map_err(|e| e.to_string())?;
        Ok((tmp, repo))
    }

    fn valid_score_json(overrides: &[(&str, Value)]) -> Value {
        let mut map = json!({
            "dead_code_warnings": 4,
            "god_files": [],
            "god_files_over_1500_loc": 2,
            "prod_allow_suppressions": 10,
            "prod_loc": 5000,
            "scope_digest": "whole-repo",
            "scope_mode": "whole-repo",
            "vein_dup_lines": 120,
            "vein_matches": 5,
            "vein_status": "ok",
            "work_done": {"errors": 0, "files_scanned": 20},
        });
        if let Some(obj) = map.as_object_mut() {
            for (k, v) in overrides {
                obj.insert((*k).to_owned(), v.clone());
            }
        }
        map
    }

    #[test]
    fn rust_lexer_handles_comments_raw_strings_chars_lifetimes_and_multiline_attrs() {
        let src = [
            "/* #[allow(dead_code)] /* nested #[expect(unused)] */ #[allow(foo)] */",
            r##"const S1: &str = "#[allow(dead_code)]";"##,
            r###"const S2: &str = r#"#[expect(unused_variables)]"#;"###,
            "const C1: char = '#';",
            "pub fn borrow<'a>(x: &'a str) -> &'a str { x }",
            "#[allow(dead_code)] #[expect(unused_variables)]",
            "#[",
            "    allow (clippy::all)",
            "]",
            "# ! [ expect ( dead_code ) ]",
            "pub fn target() {}",
        ]
        .join("\n")
            + "\n";
        assert_eq!(count_rust_allow_expect_attributes(&src), 4);
    }

    #[test]
    fn measure_fixture_skip_vein_scoped_parity_cargo_log_and_symlink_rejection()
    -> Result<(), String> {
        let (tmp, repo) = setup_fixture_repo()?;
        let out_path = tmp.join("out/score.json");
        let rc = run(&[
            "measure".into(),
            "--repo".into(),
            repo.to_string_lossy().into_owned(),
            "--out".into(),
            out_path.to_string_lossy().into_owned(),
            "--skip-vein".into(),
        ]);
        assert_eq!(rc, 0);
        let raw = fs::read_to_string(&out_path).map_err(|e| e.to_string())?;
        let data: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
        assert_eq!(raw, canonical_json(&data));
        assert_eq!(data.get("vein_status"), Some(&json!("skipped")));
        assert_eq!(data.get("vein_matches"), Some(&Value::Null));
        assert_eq!(data.get("prod_allow_suppressions"), Some(&json!(3)));
        assert_eq!(data.get("god_files_over_1500_loc"), Some(&json!(1)));
        assert_eq!(data.get("prod_loc"), Some(&json!(8 + 1505)));
        assert_eq!(
            data.get("work_done"),
            Some(&json!({"errors": 0, "files_scanned": 3}))
        );

        let scope_file = tmp.join("scope.txt");
        fs::write(
            &scope_file,
            "crates/alpha/src/lib.rs\n./crates/alpha/src/lib.rs\ncrates/alpha/tests/it.rs\ncrates/deleted/src/gone.rs\nREADME.md\n",
        )
        .map_err(|e| e.to_string())?;
        let cargo_log = tmp.join("cargo.log");
        fs::write(
            &cargo_log,
            [
                "   Compiling alpha v0.1.0",
                "\x1b[1;33mwarning\x1b[0m: function `orphan` is never used",
                " --> crates/alpha/src/lib.rs:10:4",
                "  |",
                "  = note: `#[warn(dead_code)]` on by default",
                "",
                "warning: struct `Ghost` is never constructed",
                " --> crates/alpha/src/lib.rs:20:8",
                "",
                "warning: unused import: `std::fmt`",
                " --> crates/alpha/src/lib.rs:1:5",
                "  = note: `#[warn(unused_imports)]` on by default",
                "",
                "warning: `alpha` (lib) generated 3 warnings",
                "    Finished `dev` profile",
            ]
            .join("\n")
                + "\n",
        )
        .map_err(|e| e.to_string())?;

        let scoped_out = tmp.join("scoped.json");
        let rc2 = run(&[
            "measure".into(),
            "--repo".into(),
            repo.to_string_lossy().into_owned(),
            "--scope-files".into(),
            scope_file.to_string_lossy().into_owned(),
            "--cargo-log".into(),
            cargo_log.to_string_lossy().into_owned(),
            "--out".into(),
            scoped_out.to_string_lossy().into_owned(),
            "--skip-vein".into(),
        ]);
        assert_eq!(rc2, 0);
        let sdata: Value =
            serde_json::from_str(&fs::read_to_string(&scoped_out).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
        let expected_digest = sha256_hex(
            "README.md\ncrates/alpha/src/lib.rs\ncrates/alpha/tests/it.rs\ncrates/deleted/src/gone.rs"
                .as_bytes(),
        );
        assert_eq!(sdata.get("scope_digest"), Some(&json!(expected_digest)));
        assert_eq!(sdata.get("prod_allow_suppressions"), Some(&json!(3)));
        assert_eq!(sdata.get("prod_loc"), Some(&json!(8)));
        assert_eq!(sdata.get("dead_code_warnings"), Some(&json!(3)));
        assert_eq!(
            sdata.get("work_done"),
            Some(&json!({"errors": 0, "files_scanned": 2}))
        );

        // Escaping / absolute scope paths must be rejected and exit 2.
        let bad_scope = tmp.join("bad_scope.txt");
        fs::write(&bad_scope, "../outside.rs\n/abs/escape.rs\n").map_err(|e| e.to_string())?;
        let sym_out = tmp.join("sym.json");
        let rc_sym = run(&[
            "measure".into(),
            "--repo".into(),
            repo.to_string_lossy().into_owned(),
            "--scope-files".into(),
            bad_scope.to_string_lossy().into_owned(),
            "--out".into(),
            sym_out.to_string_lossy().into_owned(),
            "--skip-vein".into(),
        ]);
        assert_eq!(rc_sym, 2);

        let empty_repo = tmp.join("empty_repo");
        fs::create_dir_all(&empty_repo).map_err(|e| e.to_string())?;
        let rc_empty = run(&[
            "measure".into(),
            "--repo".into(),
            empty_repo.to_string_lossy().into_owned(),
            "--skip-vein".into(),
        ]);
        assert_eq!(rc_empty, 2);

        let _ = fs::remove_dir_all(&tmp);
        Ok(())
    }

    #[test]
    fn vein_report_evaluation_handles_ok_scoped_parse_errors_and_missing_counters()
    -> Result<(), String> {
        let (tmp, repo) = setup_fixture_repo()?;
        let ok_json = r#"{"files_indexed":2,"files_skipped_parse_error":0,"units_indexed":4,"matches":[{"left":{"path":"crates/alpha/src/lib.rs","line_count":30},"right":{"path":"crates/beta/src/huge.rs","line_count":25}},{"left":{"path":"crates/beta/src/huge.rs","line_count":40},"right":{"path":"crates/beta/src/huge.rs","line_count":42}}],"repeated_types":[]}"#;
        let (status, matches, dup_lines, errs) = evaluate_vein_report_json(ok_json, &repo, None);
        assert_eq!(
            (status, matches, dup_lines, errs),
            ("ok", Some(2), Some(65), 0)
        );

        let mut scope = BTreeSet::new();
        scope.insert(String::from("crates/alpha/src/lib.rs"));
        let (s2, m2, d2, e2) = evaluate_vein_report_json(ok_json, &repo, Some(&scope));
        assert_eq!((s2, m2, d2, e2), ("ok", Some(1), Some(25), 0));

        let parse_err_json =
            r#"{"files_indexed":2,"files_skipped_parse_error":1,"units_indexed":4,"matches":[]}"#;
        assert_eq!(
            evaluate_vein_report_json(parse_err_json, &repo, None),
            ("error", None, None, 1)
        );

        let missing_counters_json = r#"{"matches":[]}"#;
        assert_eq!(
            evaluate_vein_report_json(missing_counters_json, &repo, None),
            ("error", None, None, 1)
        );

        let malformed_match_json = r#"{"files_indexed":2,"files_skipped_parse_error":0,"units_indexed":4,"matches":[{"left":{"path":"crates/alpha/src/lib.rs"},"right":{"path":"crates/beta/src/huge.rs"}}]}"#;
        assert_eq!(
            evaluate_vein_report_json(malformed_match_json, &repo, None),
            ("error", None, None, 1)
        );

        // Missing vein binary exits 2.
        assert_eq!(
            run(&[
                "measure".into(),
                "--repo".into(),
                repo.to_string_lossy().into_owned(),
                "--vein-bin".into(),
                tmp.join("nonexistent-vein").to_string_lossy().into_owned(),
            ]),
            2
        );

        let _ = fs::remove_dir_all(&tmp);
        Ok(())
    }

    #[test]
    fn compare_validation_and_strict_gates() -> Result<(), String> {
        let tmp = create_private_temp_dir("kiln-gc-compare-test.")?;
        let write_doc = |name: &str, v: Value| -> Result<String, String> {
            let p = tmp.join(name);
            fs::write(&p, canonical_json(&v)).map_err(|e| e.to_string())?;
            Ok(p.to_string_lossy().into_owned())
        };

        let empty = write_doc("empty.json", json!({}))?;
        assert_eq!(
            run(&[
                "compare".into(),
                empty.clone(),
                empty,
                "--strict".into(),
                "--allow-no-op".into()
            ]),
            2
        );

        let before = write_doc("before.json", valid_score_json(&[]))?;
        let after_ok = write_doc(
            "after_ok.json",
            valid_score_json(&[
                ("prod_allow_suppressions", json!(8)),
                ("prod_loc", json!(4980)),
            ]),
        )?;
        assert_eq!(
            run(&[
                "compare".into(),
                before.clone(),
                after_ok,
                "--strict".into()
            ]),
            0
        );

        let after_reg = write_doc(
            "after_reg.json",
            valid_score_json(&[
                ("vein_matches", json!(3)),
                ("prod_allow_suppressions", json!(11)),
            ]),
        )?;
        assert_eq!(
            run(&[
                "compare".into(),
                before.clone(),
                after_reg,
                "--strict".into()
            ]),
            1
        );

        let after_noop = write_doc("after_noop.json", valid_score_json(&[]))?;
        assert_eq!(
            run(&[
                "compare".into(),
                before.clone(),
                after_noop.clone(),
                "--strict".into()
            ]),
            1
        );
        assert_eq!(
            run(&[
                "compare".into(),
                before.clone(),
                after_noop,
                "--strict".into(),
                "--allow-no-op".into()
            ]),
            0
        );

        let after_vein = write_doc(
            "after_vein.json",
            valid_score_json(&[
                ("vein_matches", json!(4)),
                ("vein_dup_lines", json!(100)),
                ("prod_loc", json!(5015)),
            ]),
        )?;
        assert_eq!(
            run(&[
                "compare".into(),
                before.clone(),
                after_vein.clone(),
                "--strict".into()
            ]),
            1
        );
        assert_eq!(
            run(&[
                "compare".into(),
                before.clone(),
                after_vein,
                "--strict".into(),
                "--allow-loc-increase-if-vein-drops".into()
            ]),
            0
        );

        let bad_vein_type = write_doc(
            "bad_vein_type.json",
            valid_score_json(&[("vein_status", json!(["ok"]))]),
        )?;
        assert_eq!(
            run(&[
                "compare".into(),
                before.clone(),
                bad_vein_type,
                "--strict".into()
            ]),
            2
        );

        let zero_files = write_doc(
            "zero_files.json",
            valid_score_json(&[("work_done", json!({"errors": 0, "files_scanned": 0}))]),
        )?;
        assert_eq!(
            run(&[
                "compare".into(),
                zero_files.clone(),
                zero_files,
                "--strict".into(),
                "--allow-no-op".into()
            ]),
            2
        );

        let _ = fs::remove_dir_all(&tmp);
        Ok(())
    }
}
