//! Local `<1s` zero-network `pre-commit-vein-gate` CLI subcommand.
//!
//! Shifts `kiln_review_core::VeinMergeTrainGate` left to local pre-commit
//! execution: evaluates offline Vein / Octet semantic drift reports and
//! Kamacite proof-certificate receipts (or invokes a local `--vein-bin`
//! directly with zero network), renders deterministic JSON or crisp
//! human-readable diagnostics, and optionally writes
//! `kiln.mneme-playbook-entry.v1` failure payloads for `mneme playbook`.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

use kiln_review_core::{
    CompiledMnemeGuardPack, DriftConfidence, DriftRelation, MNEME_PLAYBOOK_ENTRY_SCHEMA_V1,
    MnemeGuardViolation, MnemePlaybookFailureEntry, OctetSeamDriftReport, ProofCertGateConfig,
    VeinGateRejectionReason, VeinMergeTrainGate, VeinMergeTrainGateInput,
    build_mneme_playbook_entries, evaluate_compiled_guards, merge_playbook_entries,
    parse_kamacite_receipt_json, parse_vein_drift_report_json,
};
use serde::{Deserialize, Serialize};

use crate::base::atomic_file::{AtomicPublishSpec, DEFAULT_STAGE_ATTEMPTS, publish_atomic_bytes};

/// Schema identifier for `kiln-fleet pre-commit-vein-gate --json` output.
pub const PRE_COMMIT_VEIN_GATE_SCHEMA_V1: &str = "kiln.pre-commit-vein-gate.v1";

const DEFAULT_DIFF_BASE: &str = "HEAD";
const FALLBACK_HEAD_SHA: &str = "0000000000000000000000000000000000000000";
const MAX_INPUT_FILE_BYTES: usize = 16 * 1024 * 1024;
const MAX_PLAYBOOK_PAYLOAD_BYTES: usize = 4 * 1024 * 1024;
const MAX_SUBPROCESS_OUTPUT_BYTES: usize = 16 * 1024 * 1024;
const SUBPROCESS_POLL_MS: u64 = 10;
const GIT_MAX_POLLS: usize = 300;
const VEIN_BIN_MAX_POLLS: usize = 3_000;
const OCTET_BIN_MAX_POLLS: usize = 3_000;
const MNEME_BIN_MAX_POLLS: usize = 300;
const MAX_VEIN_GUARD_FILES: usize = 32;
const MAX_MNEME_GUARD_FILES: usize = 256;
const PLAYBOOK_FILE_MODE: u32 = 0o644;

const PRE_COMMIT_USAGE: &str = "usage:
  kiln-fleet pre-commit-vein-gate [--repo PATH] [--diff-base REV] [--changed-files PATH...] [--vein-report PATH] [--octet-report PATH] [--kamacite-receipt PATH]... [--vein-bin PATH] [--fleet-index PATH] [--octet-bin PATH] [--octet-cache-dir PATH] [--mneme-guards PATH] [--emit-playbook PATH] [--ingest-mneme PATH] [--mneme-bin PATH] [--json]";

/// Parsed CLI options for `kiln-fleet pre-commit-vein-gate`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PreCommitVeinGateOptions {
    pub repo: PathBuf,
    pub diff_base: String,
    pub changed_files: Vec<String>,
    pub vein_report: Option<PathBuf>,
    pub octet_report: Option<PathBuf>,
    pub kamacite_receipts: Vec<PathBuf>,
    pub vein_bin: Option<PathBuf>,
    pub fleet_index: Option<PathBuf>,
    pub octet_bin: Option<PathBuf>,
    pub octet_cache_dir: Option<PathBuf>,
    pub mneme_guards: Option<PathBuf>,
    pub emit_playbook: Option<PathBuf>,
    pub ingest_mneme: Option<PathBuf>,
    pub mneme_bin: Option<PathBuf>,
    pub json: bool,
}

/// Deterministic `kiln.mneme-playbook-entry.v1` payload emitted by `--emit-playbook`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MnemePlaybookPayloadV1 {
    pub schema: String,
    pub gate_digest: String,
    pub diff_base: String,
    pub entry_count: usize,
    pub entries: Vec<MnemePlaybookFailureEntry>,
}

/// Deterministic JSON verdict emitted by `kiln-fleet pre-commit-vein-gate --json`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreCommitVeinGateOutput {
    pub schema: String,
    pub passed: bool,
    pub gate_digest: String,
    pub diff_base: String,
    pub changed_files: Vec<String>,
    pub touched_cert_files: Vec<String>,
    pub verified_cert_paths: Vec<String>,
    pub violations: Vec<VeinGateRejectionReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mneme_guards_path: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mneme_guard_violations: Vec<MnemeGuardViolation>,
    pub playbook_entries: Vec<MnemePlaybookFailureEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playbook_written_to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playbook_store_path: Option<String>,
    #[serde(default)]
    pub mneme_ingested: bool,
    pub elapsed_ms: u64,
}

/// Entry point wired from `kiln_fleet::cli::dispatch`.
pub(super) fn handle(arguments: &[String]) -> Result<i32, super::args::Usage> {
    if arguments
        .first()
        .is_some_and(|arg| matches!(arg.as_str(), "--help" | "-h" | "help"))
    {
        println!("{PRE_COMMIT_USAGE}");
        return Ok(super::EXIT_OK);
    }

    let options = parse_options(arguments)?;
    let mut stdout = std::io::stdout().lock();
    let mut stderr = std::io::stderr().lock();
    Ok(execute(&options, &mut stdout, &mut stderr))
}

fn parse_options(arguments: &[String]) -> Result<PreCommitVeinGateOptions, super::args::Usage> {
    let mut repo: Option<PathBuf> = None;
    let mut diff_base: Option<String> = None;
    let mut changed_files: Vec<String> = Vec::new();
    let mut vein_report: Option<PathBuf> = None;
    let mut octet_report: Option<PathBuf> = None;
    let mut kamacite_receipts: Vec<PathBuf> = Vec::new();
    let mut vein_bin: Option<PathBuf> = None;
    let mut fleet_index: Option<PathBuf> = None;
    let mut octet_bin: Option<PathBuf> = None;
    let mut octet_cache_dir: Option<PathBuf> = None;
    let mut mneme_guards: Option<PathBuf> = None;
    let mut emit_playbook: Option<PathBuf> = None;
    let mut ingest_mneme: Option<PathBuf> = None;
    let mut mneme_bin: Option<PathBuf> = None;
    let mut json = false;

    let mut index = 0usize;
    while let Some(arg) = arguments.get(index) {
        index = index.saturating_add(1);
        match arg.as_str() {
            "--repo" => {
                let value = next_value(arguments, &mut index, "--repo")?;
                if repo.replace(PathBuf::from(value)).is_some() {
                    return Err(super::args::Usage("--repo is repeated".to_owned()));
                }
            }
            "--diff-base" => {
                let value = next_value(arguments, &mut index, "--diff-base")?;
                if diff_base.replace(value.to_owned()).is_some() {
                    return Err(super::args::Usage("--diff-base is repeated".to_owned()));
                }
            }
            "--changed-files" => {
                let first = next_value(arguments, &mut index, "--changed-files")?;
                push_changed_paths(&mut changed_files, first);
                while let Some(peek) = arguments.get(index) {
                    if peek.starts_with("--") {
                        break;
                    }
                    push_changed_paths(&mut changed_files, peek);
                    index = index.saturating_add(1);
                }
            }
            "--vein-report" => {
                let value = next_value(arguments, &mut index, "--vein-report")?;
                if vein_report.replace(PathBuf::from(value)).is_some() {
                    return Err(super::args::Usage("--vein-report is repeated".to_owned()));
                }
            }
            "--octet-report" => {
                let value = next_value(arguments, &mut index, "--octet-report")?;
                if octet_report.replace(PathBuf::from(value)).is_some() {
                    return Err(super::args::Usage("--octet-report is repeated".to_owned()));
                }
            }
            "--kamacite-receipt" => {
                let value = next_value(arguments, &mut index, "--kamacite-receipt")?;
                kamacite_receipts.push(PathBuf::from(value));
            }
            "--vein-bin" => {
                let value = next_value(arguments, &mut index, "--vein-bin")?;
                if vein_bin.replace(PathBuf::from(value)).is_some() {
                    return Err(super::args::Usage("--vein-bin is repeated".to_owned()));
                }
            }
            "--fleet-index" => {
                let value = next_value(arguments, &mut index, "--fleet-index")?;
                if fleet_index.replace(PathBuf::from(value)).is_some() {
                    return Err(super::args::Usage("--fleet-index is repeated".to_owned()));
                }
            }
            "--octet-bin" => {
                let value = next_value(arguments, &mut index, "--octet-bin")?;
                if octet_bin.replace(PathBuf::from(value)).is_some() {
                    return Err(super::args::Usage("--octet-bin is repeated".to_owned()));
                }
            }
            "--octet-cache-dir" => {
                let value = next_value(arguments, &mut index, "--octet-cache-dir")?;
                if octet_cache_dir.replace(PathBuf::from(value)).is_some() {
                    return Err(super::args::Usage(
                        "--octet-cache-dir is repeated".to_owned(),
                    ));
                }
            }
            "--mneme-guards" => {
                let value = next_value(arguments, &mut index, "--mneme-guards")?;
                if mneme_guards.replace(PathBuf::from(value)).is_some() {
                    return Err(super::args::Usage("--mneme-guards is repeated".to_owned()));
                }
            }
            "--emit-playbook" => {
                let value = next_value(arguments, &mut index, "--emit-playbook")?;
                if emit_playbook.replace(PathBuf::from(value)).is_some() {
                    return Err(super::args::Usage("--emit-playbook is repeated".to_owned()));
                }
            }
            "--ingest-mneme" => {
                let value = next_value(arguments, &mut index, "--ingest-mneme")?;
                if ingest_mneme.replace(PathBuf::from(value)).is_some() {
                    return Err(super::args::Usage("--ingest-mneme is repeated".to_owned()));
                }
            }
            "--mneme-bin" => {
                let value = next_value(arguments, &mut index, "--mneme-bin")?;
                if mneme_bin.replace(PathBuf::from(value)).is_some() {
                    return Err(super::args::Usage("--mneme-bin is repeated".to_owned()));
                }
            }
            "--json" => {
                json = true;
            }
            other => {
                return Err(super::args::Usage(format!("unknown argument {other}")));
            }
        }
    }

    Ok(PreCommitVeinGateOptions {
        repo: repo.unwrap_or_else(|| PathBuf::from(".")),
        diff_base: diff_base.unwrap_or_else(|| DEFAULT_DIFF_BASE.to_owned()),
        changed_files,
        vein_report,
        octet_report,
        kamacite_receipts,
        vein_bin,
        fleet_index,
        octet_bin,
        octet_cache_dir,
        mneme_guards,
        emit_playbook,
        ingest_mneme,
        mneme_bin,
        json,
    })
}

fn next_value<'a>(
    arguments: &'a [String],
    index: &mut usize,
    flag: &str,
) -> Result<&'a str, super::args::Usage> {
    let value = arguments
        .get(*index)
        .ok_or_else(|| super::args::Usage(format!("{flag} needs a value")))?;
    if value.starts_with("--") {
        return Err(super::args::Usage(format!("{flag} needs a value")));
    }
    *index = index.saturating_add(1);
    Ok(value.as_str())
}

fn push_changed_paths(dest: &mut Vec<String>, raw: &str) {
    for part in raw.split(',') {
        let trimmed = part.trim();
        if !trimmed.is_empty() {
            dest.push(trimmed.to_owned());
        }
    }
}

/// Executes the local zero-network pre-commit Vein gate and writes output to `stdout`/`stderr`.
pub fn execute(
    options: &PreCommitVeinGateOptions,
    stdout: &mut dyn std::io::Write,
    stderr: &mut dyn std::io::Write,
) -> i32 {
    let start_ms = crate::runtime::now_monotonic_ms();
    match evaluate_local(options, start_ms) {
        Ok(output) => {
            if options.json {
                match serde_json::to_string_pretty(&output) {
                    Ok(rendered) => {
                        if writeln!(stdout, "{rendered}").is_err() {
                            return super::EXIT_REFUSED;
                        }
                    }
                    Err(err) => {
                        let _ =
                            writeln!(stderr, "pre-commit-vein-gate: failed to render JSON: {err}");
                        return super::EXIT_REFUSED;
                    }
                }
            } else if output.passed {
                let _ = write_human_report(&output, stdout);
            } else {
                let _ = write_human_report(&output, stderr);
            }
            if output.passed {
                super::EXIT_OK
            } else {
                super::EXIT_REFUSED
            }
        }
        Err(error) => {
            if options.json {
                let payload = serde_json::json!({
                    "schema": PRE_COMMIT_VEIN_GATE_SCHEMA_V1,
                    "passed": false,
                    "error": error,
                    "elapsed_ms": crate::runtime::now_monotonic_ms().saturating_sub(start_ms),
                });
                let _ = writeln!(stderr, "{payload}");
            } else {
                let _ = writeln!(stderr, "pre-commit-vein-gate: error: {error}");
            }
            super::EXIT_REFUSED
        }
    }
}

fn evaluate_local(
    options: &PreCommitVeinGateOptions,
    start_ms: u64,
) -> Result<PreCommitVeinGateOutput, String> {
    let mut config = ProofCertGateConfig::default_strict();
    config.diff_base = options.diff_base.clone();

    let initial_changed_files = resolve_initial_changed_files(options);
    let drift_report = load_drift_report(options, initial_changed_files.as_deref())?;

    let mut raw_receipts = Vec::new();
    for receipt_path in &options.kamacite_receipts {
        raw_receipts.push((receipt_path.clone(), read_bounded_utf8(receipt_path)?));
    }

    let changed_files =
        finalize_changed_files(initial_changed_files, drift_report.as_ref(), &raw_receipts);
    let touched_certs: Vec<String> = changed_files
        .iter()
        .filter(|path| config.is_proof_cert_path(path))
        .cloned()
        .collect();

    let mut proof_receipts = Vec::with_capacity(raw_receipts.len());
    for (receipt_path, raw_json) in &raw_receipts {
        let cert_hint = infer_receipt_cert_path(raw_json, &touched_certs);
        let parsed = parse_kamacite_receipt_json(&cert_hint, raw_json).map_err(|err| {
            format!(
                "failed to parse kamacite receipt {}: {err}",
                receipt_path.display()
            )
        })?;
        proof_receipts.push(parsed);
    }

    let head_sha = detect_head_sha(&options.repo).unwrap_or_else(|| FALLBACK_HEAD_SHA.to_owned());

    let input = VeinMergeTrainGateInput {
        pr_number: 0,
        head_sha,
        changed_files: changed_files.clone(),
        drift_report,
        proof_receipts,
    };

    let verdict = VeinMergeTrainGate::new(config).evaluate(&input);
    let playbook_entries = build_mneme_playbook_entries(&verdict);

    // Gate #5 (`mneme_compiled_guards`): `<5ms` deterministic source evaluation
    // against compiled bug-immunity guard packs (`--mneme-guards` or default cache).
    let (mneme_guards_path, mneme_guard_violations) =
        evaluate_mneme_compiled_guards_gate(options, &changed_files)?;
    let has_blocking_mneme_violation = mneme_guard_violations
        .iter()
        .any(MnemeGuardViolation::is_error);
    let passed = verdict.admitted && !has_blocking_mneme_violation;

    let mut playbook_written_to = None;
    let mut playbook_store_path = None;
    let mut mneme_ingested = false;

    if !verdict.admitted {
        let single_payload = MnemePlaybookPayloadV1 {
            schema: MNEME_PLAYBOOK_ENTRY_SCHEMA_V1.to_owned(),
            gate_digest: verdict.gate_digest.clone(),
            diff_base: options.diff_base.clone(),
            entry_count: playbook_entries.len(),
            entries: playbook_entries.clone(),
        };

        if let Some(ref playbook_path) = options.emit_playbook {
            write_playbook_payload(playbook_path, &single_payload)?;
            playbook_written_to = Some(playbook_path.display().to_string());
        }

        let store_payload = if let Some(ref store_path) = options.ingest_mneme {
            let merged_payload = ingest_rolling_playbook_store(
                store_path,
                &verdict.gate_digest,
                &options.diff_base,
                &playbook_entries,
            )?;
            playbook_store_path = Some(store_path.display().to_string());
            Some(merged_payload)
        } else {
            None
        };

        if let Some(ref mneme_bin) = options.mneme_bin {
            let payload_for_bin = store_payload.as_ref().unwrap_or(&single_payload);
            let file_hint = options
                .ingest_mneme
                .as_deref()
                .or(options.emit_playbook.as_deref());
            mneme_ingested = invoke_mneme_bin_best_effort(mneme_bin, file_hint, payload_for_bin);
        } else if playbook_store_path.is_some() {
            mneme_ingested = true;
        }
    }

    let elapsed_ms = crate::runtime::now_monotonic_ms().saturating_sub(start_ms);

    Ok(PreCommitVeinGateOutput {
        schema: PRE_COMMIT_VEIN_GATE_SCHEMA_V1.to_owned(),
        passed,
        gate_digest: verdict.gate_digest,
        diff_base: options.diff_base.clone(),
        changed_files,
        touched_cert_files: verdict.touched_cert_files,
        verified_cert_paths: verdict.verified_cert_paths,
        violations: verdict.rejections,
        mneme_guards_path,
        mneme_guard_violations,
        playbook_entries,
        playbook_written_to,
        playbook_store_path,
        mneme_ingested,
        elapsed_ms,
    })
}

fn evaluate_mneme_compiled_guards_gate(
    options: &PreCommitVeinGateOptions,
    changed_files: &[String],
) -> Result<(Option<String>, Vec<MnemeGuardViolation>), String> {
    let loaded: Option<(PathBuf, CompiledMnemeGuardPack)> =
        if let Some(ref explicit_path) = options.mneme_guards {
            let pack = super::mneme_guards::load_compiled_guard_pack(explicit_path)?;
            Some((explicit_path.clone(), pack))
        } else if let Some(default_path) = super::mneme_guards::default_mneme_guards_path()
            && default_path.is_file()
        {
            let pack = super::mneme_guards::load_compiled_guard_pack(&default_path)?;
            Some((default_path, pack))
        } else {
            None
        };

    let Some((pack_path, pack)) = loaded else {
        return Ok((None, Vec::new()));
    };

    let mut files_with_contents: Vec<(String, String)> = Vec::new();
    for rel_path in changed_files.iter().take(MAX_MNEME_GUARD_FILES) {
        let full_path = options.repo.join(rel_path);
        if !full_path.is_file() {
            continue;
        }
        // Skip binary/non-UTF-8 files cleanly while reading bounded UTF-8 text.
        if let Ok(contents) = read_bounded_utf8(&full_path) {
            files_with_contents.push((rel_path.clone(), contents));
        }
    }

    let violations = evaluate_compiled_guards(&pack, &files_with_contents);
    let path_label = if options.mneme_guards.is_some() || !violations.is_empty() {
        Some(pack_path.display().to_string())
    } else {
        None
    };
    Ok((path_label, violations))
}

fn load_drift_report(
    options: &PreCommitVeinGateOptions,
    initial_changed_files: Option<&[String]>,
) -> Result<Option<OctetSeamDriftReport>, String> {
    let mut reports = Vec::new();
    if let Some(ref path) = options.vein_report {
        let raw = read_bounded_utf8(path)?;
        reports.push(parse_offline_drift_report(&options.diff_base, &raw, path)?);
    }
    if let Some(ref path) = options.octet_report {
        let raw = read_bounded_utf8(path)?;
        reports.push(parse_offline_drift_report(&options.diff_base, &raw, path)?);
    }

    let changed_slice = initial_changed_files.unwrap_or(&[]);
    let has_rs = changed_slice.iter().any(|path| is_rust_path(path));
    let has_ncl = changed_slice.iter().any(|path| is_nickel_path(path));

    if options.vein_report.is_none()
        && let Some(ref vein_bin) = options.vein_bin
    {
        if changed_slice.is_empty() {
            if reports.is_empty() {
                reports.push(clean_drift_report(&options.diff_base));
            }
        } else {
            // Gate 1: per-file `vein guard` on changed `.rs`/`.ncl` files (bounded, skipping deleted files).
            for rel_path in changed_slice
                .iter()
                .filter(|path| is_rust_path(path) || is_nickel_path(path))
                .take(MAX_VEIN_GUARD_FILES)
            {
                let full_path = options.repo.join(rel_path);
                if !full_path.is_file() {
                    continue;
                }
                reports.push(run_local_vein_guard(
                    vein_bin,
                    &options.repo,
                    rel_path,
                    &full_path,
                    options.fleet_index.as_deref(),
                    &options.diff_base,
                )?);
            }

            // Gate 2: repo-level Nickel-vs-Nickel drift filtered to changed `.ncl` files.
            if has_ncl {
                let changed_ncl: BTreeSet<String> = changed_slice
                    .iter()
                    .filter(|path| is_nickel_path(path))
                    .cloned()
                    .collect();
                reports.push(run_local_vein_nickel_drift(
                    vein_bin,
                    &options.repo,
                    &options.diff_base,
                    &changed_ncl,
                )?);
            }

            // Gate 3: diff-scoped Rust semantic drift when `.rs` files changed.
            if has_rs {
                reports.push(run_local_vein_bin(
                    vein_bin,
                    &options.repo,
                    &options.diff_base,
                )?);
            }

            if !has_rs && !has_ncl && reports.is_empty() {
                reports.push(clean_drift_report(&options.diff_base));
            }
        }
    }

    // Gate 4: offline `cargo-octet seams` on changed `.rs` files.
    if options.octet_report.is_none()
        && let Some(ref octet_bin) = options.octet_bin
    {
        if has_rs {
            reports.push(run_local_octet_bin(
                octet_bin,
                &options.repo,
                &options.diff_base,
                options.octet_cache_dir.as_deref(),
            )?);
        } else if reports.is_empty() {
            reports.push(clean_drift_report(&options.diff_base));
        }
    }

    let mut iter = reports.into_iter();
    let Some(mut merged) = iter.next() else {
        return Ok(None);
    };
    for next in iter {
        merged.command_passed = merged.command_passed && next.command_passed;
        merged.strictly_weaker_count = merged
            .strictly_weaker_count
            .saturating_add(next.strictly_weaker_count);
        merged.findings.extend(next.findings);
    }
    Ok(Some(merged))
}

fn clean_drift_report(diff_base: &str) -> OctetSeamDriftReport {
    OctetSeamDriftReport {
        diff_base: diff_base.to_owned(),
        command_passed: true,
        strictly_weaker_count: 0,
        findings: Vec::new(),
    }
}

fn is_rust_path(path: &str) -> bool {
    Path::new(path)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("rs"))
}

fn is_nickel_path(path: &str) -> bool {
    Path::new(path)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("ncl"))
}

fn parse_offline_drift_report(
    diff_base: &str,
    raw_json: &str,
    source_path: &Path,
) -> Result<OctetSeamDriftReport, String> {
    if let Ok(direct) = serde_json::from_str::<OctetSeamDriftReport>(raw_json) {
        return Ok(direct);
    }

    let value: serde_json::Value = serde_json::from_str(raw_json)
        .map_err(|err| format!("invalid drift report {}: {err}", source_path.display()))?;
    let explicit_command_passed = value
        .get("command_passed")
        .and_then(serde_json::Value::as_bool);

    let mut parsed =
        parse_vein_drift_report_json(diff_base, explicit_command_passed.unwrap_or(true), raw_json)
            .map_err(|err| {
                format!(
                    "failed to parse drift report {}: {err}",
                    source_path.display()
                )
            })?;
    if explicit_command_passed.is_none() && parsed.strictly_weaker_count > 0 {
        parsed.command_passed = false;
    }
    Ok(parsed)
}

fn run_bounded_json_command(
    bin: &Path,
    args: &[OsString],
    max_polls: usize,
    label: &str,
) -> Result<(std::process::ExitStatus, String), String> {
    let mut child = std::process::Command::new(bin)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|err| format!("failed to spawn {label} {}: {err}", bin.display()))?;

    let stdout_pipe = child
        .stdout
        .take()
        .ok_or_else(|| format!("{label} subprocess missing stdout pipe"))?;
    let stderr_pipe = child
        .stderr
        .take()
        .ok_or_else(|| format!("{label} subprocess missing stderr pipe"))?;

    let status = wait_bounded(&mut child, max_polls)
        .ok_or_else(|| format!("{label} {} timed out", bin.display()))?;

    let stdout = read_pipe_bounded(stdout_pipe)?;
    let stderr = read_pipe_bounded(stderr_pipe)?;

    if stdout.trim().is_empty() {
        return Err(format!(
            "{label} {} exited with status {} and empty stdout (stderr: {})",
            bin.display(),
            status,
            stderr.trim()
        ));
    }

    Ok((status, stdout))
}

fn run_local_vein_guard(
    vein_bin: &Path,
    repo: &Path,
    rel_path: &str,
    full_path: &Path,
    fleet_index: Option<&Path>,
    diff_base: &str,
) -> Result<OctetSeamDriftReport, String> {
    let mut args = vec![
        OsString::from("guard"),
        full_path.as_os_str().to_os_string(),
    ];
    if let Some(index_path) = fleet_index {
        args.push(OsString::from("--fleet-index"));
        args.push(index_path.as_os_str().to_os_string());
    }
    args.push(OsString::from("--json"));

    let (status, stdout) =
        run_bounded_json_command(vein_bin, &args, VEIN_BIN_MAX_POLLS, "local vein guard")?;
    let mut report =
        parse_vein_drift_report_json(diff_base, status.success(), &stdout).map_err(|err| {
            format!(
                "failed to parse JSON from local vein guard {}: {err}",
                vein_bin.display()
            )
        })?;

    let full_str = full_path.display().to_string();
    let repo_prefix = format!("{}/", repo.display().to_string().trim_end_matches('/'));
    for finding in &mut report.findings {
        if finding.file_path == full_str || finding.file_path == "<unknown>" {
            finding.file_path = rel_path.to_owned();
        } else if let Some(stripped) = finding.file_path.strip_prefix(&repo_prefix) {
            finding.file_path = normalize_path(stripped);
        }
    }
    if report.strictly_weaker_count > 0 {
        report.command_passed = false;
    }
    Ok(report)
}

fn run_local_vein_nickel_drift(
    vein_bin: &Path,
    repo: &Path,
    diff_base: &str,
    changed_ncl: &BTreeSet<String>,
) -> Result<OctetSeamDriftReport, String> {
    let args = vec![
        OsString::from("--find-nickel-drift"),
        OsString::from("--json"),
        repo.as_os_str().to_os_string(),
    ];
    let (status, stdout) = run_bounded_json_command(
        vein_bin,
        &args,
        VEIN_BIN_MAX_POLLS,
        "local vein nickel-drift",
    )?;
    let mut report =
        parse_vein_drift_report_json(diff_base, status.success(), &stdout).map_err(|err| {
            format!(
                "failed to parse JSON from local vein nickel-drift {}: {err}",
                vein_bin.display()
            )
        })?;

    let repo_prefix = format!("{}/", repo.display().to_string().trim_end_matches('/'));
    report.findings.retain_mut(|finding| {
        if let Some(stripped) = finding.file_path.strip_prefix(&repo_prefix) {
            finding.file_path = normalize_path(stripped);
        } else {
            finding.file_path = normalize_path(&finding.file_path);
        }
        matches_changed_path(&finding.file_path, changed_ncl)
    });
    report.strictly_weaker_count = report
        .findings
        .iter()
        .filter(|finding| {
            finding.relation == DriftRelation::StrictlyWeaker
                && (finding.confidence == DriftConfidence::High
                    || finding.full_input_witness.is_some())
        })
        .count();
    report.command_passed = status.success() && report.strictly_weaker_count == 0;
    Ok(report)
}

fn matches_changed_path(finding_path: &str, changed_set: &BTreeSet<String>) -> bool {
    if changed_set.contains(finding_path) {
        return true;
    }
    changed_set
        .iter()
        .any(|changed| finding_path.ends_with(&format!("/{changed}")))
}

fn run_local_vein_bin(
    vein_bin: &Path,
    repo: &Path,
    diff_base: &str,
) -> Result<OctetSeamDriftReport, String> {
    let args = vec![
        OsString::from("--find-semantic-drift"),
        OsString::from("--diff-base"),
        OsString::from(diff_base),
        OsString::from("--json"),
        repo.as_os_str().to_os_string(),
    ];
    let (status, stdout) =
        run_bounded_json_command(vein_bin, &args, VEIN_BIN_MAX_POLLS, "local vein binary")?;
    let mut report =
        parse_vein_drift_report_json(diff_base, status.success(), &stdout).map_err(|err| {
            format!(
                "failed to parse JSON from local vein binary {}: {err}",
                vein_bin.display()
            )
        })?;
    if report.strictly_weaker_count > 0 {
        report.command_passed = false;
    }
    Ok(report)
}

fn run_local_octet_bin(
    octet_bin: &Path,
    repo: &Path,
    diff_base: &str,
    cache_dir: Option<&Path>,
) -> Result<OctetSeamDriftReport, String> {
    let mut args = vec![
        OsString::from("seams"),
        OsString::from("--diff-base"),
        OsString::from(diff_base),
        OsString::from("--changed-only"),
        OsString::from("--ban-raw-domain-validators"),
        OsString::from("--ban-raw-domain-strings"),
        OsString::from("--output-format"),
        OsString::from("json"),
    ];
    if let Some(dir) = cache_dir {
        args.push(OsString::from("--cache-dir"));
        args.push(dir.as_os_str().to_os_string());
    }
    args.push(repo.as_os_str().to_os_string());

    let (status, stdout) =
        run_bounded_json_command(octet_bin, &args, OCTET_BIN_MAX_POLLS, "local octet binary")?;
    let mut report =
        parse_vein_drift_report_json(diff_base, status.success(), &stdout).map_err(|err| {
            format!(
                "failed to parse JSON from local octet binary {}: {err}",
                octet_bin.display()
            )
        })?;
    if report.strictly_weaker_count > 0 {
        report.command_passed = false;
    }
    Ok(report)
}

fn resolve_initial_changed_files(options: &PreCommitVeinGateOptions) -> Option<Vec<String>> {
    if !options.changed_files.is_empty() {
        let deduped: BTreeSet<String> = options
            .changed_files
            .iter()
            .map(|path| normalize_path(path))
            .filter(|path| !path.is_empty())
            .collect();
        return Some(deduped.into_iter().collect());
    }

    run_git_diff_name_only(&options.repo, &options.diff_base)
}

fn finalize_changed_files(
    initial: Option<Vec<String>>,
    drift_report: Option<&OctetSeamDriftReport>,
    raw_receipts: &[(PathBuf, String)],
) -> Vec<String> {
    if let Some(files) = initial {
        return files;
    }

    let mut derived = BTreeSet::new();
    if let Some(report) = drift_report {
        for finding in &report.findings {
            let normalized = normalize_path(&finding.file_path);
            if !normalized.is_empty() && !(normalized.starts_with('<') && normalized.ends_with('>'))
            {
                derived.insert(normalized);
            }
        }
    }
    for (_, raw_json) in raw_receipts {
        if let Some(path) = extract_receipt_cert_path(raw_json) {
            let normalized = normalize_path(&path);
            if !normalized.is_empty() {
                derived.insert(normalized);
            }
        }
    }
    derived.into_iter().collect()
}

fn normalize_path(raw: &str) -> String {
    let trimmed = raw.trim();
    trimmed.strip_prefix("./").unwrap_or(trimmed).to_owned()
}

fn infer_receipt_cert_path(raw_json: &str, touched_certs: &[String]) -> String {
    if let Some(explicit) = extract_receipt_cert_path(raw_json) {
        return explicit;
    }
    if let Some(first) = touched_certs.first() {
        return first.clone();
    }
    "EquivCerts.lean".to_owned()
}

fn extract_receipt_cert_path(raw_json: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(raw_json).ok()?;
    value
        .get("cert_path")
        .and_then(serde_json::Value::as_str)
        .or_else(|| {
            value
                .get("receipt")
                .and_then(|receipt| receipt.get("cert_path"))
                .and_then(serde_json::Value::as_str)
        })
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(ToOwned::to_owned)
}

fn run_git_diff_name_only(repo: &Path, diff_base: &str) -> Option<Vec<String>> {
    let output = run_git_query(repo, &["diff", "--name-only", diff_base])?;
    let files: BTreeSet<String> = output
        .lines()
        .map(normalize_path)
        .filter(|line| !line.is_empty())
        .collect();
    Some(files.into_iter().collect())
}

fn detect_head_sha(repo: &Path) -> Option<String> {
    let sha = run_git_query(repo, &["rev-parse", "HEAD"])?;
    let trimmed = sha.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn run_git_query(repo: &Path, args: &[&str]) -> Option<String> {
    let mut child = std::process::Command::new("git")
        .args(args)
        .current_dir(repo)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take()?;
    let status = wait_bounded(&mut child, GIT_MAX_POLLS)?;
    if !status.success() {
        return None;
    }
    read_pipe_bounded(stdout).ok()
}

fn wait_bounded(
    child: &mut std::process::Child,
    max_polls: usize,
) -> Option<std::process::ExitStatus> {
    for _ in 0..max_polls {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(SUBPROCESS_POLL_MS)),
            Err(_) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    None
}

fn read_pipe_bounded(mut reader: impl std::io::Read) -> Result<String, String> {
    let limit = u64::try_from(MAX_SUBPROCESS_OUTPUT_BYTES).unwrap_or(u64::MAX);
    let mut bytes = Vec::new();
    reader
        .by_ref()
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|err| format!("failed to read subprocess output: {err}"))?;
    if bytes.len() > MAX_SUBPROCESS_OUTPUT_BYTES {
        return Err(format!(
            "subprocess output exceeds {MAX_SUBPROCESS_OUTPUT_BYTES} byte bound"
        ));
    }
    String::from_utf8(bytes).map_err(|_| "subprocess output is not valid UTF-8".to_owned())
}

fn read_bounded_utf8(path: &Path) -> Result<String, String> {
    let file = std::fs::File::open(path)
        .map_err(|err| format!("failed to open {}: {err}", path.display()))?;
    let limit = u64::try_from(MAX_INPUT_FILE_BYTES).unwrap_or(u64::MAX);
    let mut bytes = Vec::new();
    file.take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|err| format!("failed to read {}: {err}", path.display()))?;
    if bytes.len() > MAX_INPUT_FILE_BYTES {
        return Err(format!(
            "{} exceeds {MAX_INPUT_FILE_BYTES} byte bound",
            path.display()
        ));
    }
    String::from_utf8(bytes).map_err(|_| format!("{} is not valid UTF-8", path.display()))
}

pub(super) fn write_playbook_payload(
    path: &Path,
    payload: &MnemePlaybookPayloadV1,
) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|err| format!("failed to create {}: {err}", parent.display()))?;
    }
    let mut encoded = serde_json::to_string_pretty(payload)
        .map_err(|err| format!("failed to serialize playbook payload: {err}"))?;
    encoded.push('\n');

    let spec = AtomicPublishSpec {
        stage_prefix: ".pre-commit-playbook",
        stage_seq: None,
        file_mode: PLAYBOOK_FILE_MODE,
        stage_attempts: DEFAULT_STAGE_ATTEMPTS,
        max_payload_bytes: MAX_PLAYBOOK_PAYLOAD_BYTES,
        max_payload_label: u64::try_from(MAX_PLAYBOOK_PAYLOAD_BYTES).unwrap_or(u64::MAX),
        invalid_leaf_prefix: "playbook path",
        open_dir_prefix: "failed to open playbook directory",
        prepare_dir_prefix: "failed to prepare playbook directory",
        persist_prefix: "failed to persist playbook payload",
    };
    publish_atomic_bytes(path, encoded.as_bytes(), &spec)
}

fn ingest_rolling_playbook_store(
    store_path: &Path,
    gate_digest: &str,
    diff_base: &str,
    incoming: &[MnemePlaybookFailureEntry],
) -> Result<MnemePlaybookPayloadV1, String> {
    let existing = if store_path.exists() {
        let raw = read_bounded_utf8(store_path)?;
        if raw.trim().is_empty() {
            Vec::new()
        } else if let Ok(payload) = serde_json::from_str::<MnemePlaybookPayloadV1>(&raw) {
            payload.entries
        } else {
            serde_json::from_str::<Vec<MnemePlaybookFailureEntry>>(&raw).map_err(|err| {
                format!(
                    "failed to parse existing playbook store {}: {err}",
                    store_path.display()
                )
            })?
        }
    } else {
        Vec::new()
    };

    let merged_entries = merge_playbook_entries(&existing, incoming);
    let payload = MnemePlaybookPayloadV1 {
        schema: MNEME_PLAYBOOK_ENTRY_SCHEMA_V1.to_owned(),
        gate_digest: gate_digest.to_owned(),
        diff_base: diff_base.to_owned(),
        entry_count: merged_entries.len(),
        entries: merged_entries,
    };
    write_playbook_payload(store_path, &payload)?;
    Ok(payload)
}

fn invoke_mneme_bin_best_effort(
    mneme_bin: &Path,
    file_hint: Option<&Path>,
    payload: &MnemePlaybookPayloadV1,
) -> bool {
    let mut command = std::process::Command::new(mneme_bin);
    command.args(["playbook", "ingest"]);
    let write_stdin = match file_hint {
        Some(path) => {
            command.arg("--input").arg(path);
            command.stdin(std::process::Stdio::null());
            false
        }
        None => {
            command.arg("--stdin");
            command.stdin(std::process::Stdio::piped());
            true
        }
    };
    command
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());

    let Ok(mut child) = command.spawn() else {
        return false;
    };

    if write_stdin {
        let Ok(encoded) = serde_json::to_vec(payload) else {
            let _ = child.kill();
            let _ = child.wait();
            return false;
        };
        if let Some(mut stdin) = child.stdin.take()
            && stdin.write_all(&encoded).is_err()
        {
            let _ = child.kill();
            let _ = child.wait();
            return false;
        }
    }

    wait_bounded(&mut child, MNEME_BIN_MAX_POLLS).is_some_and(|status| status.success())
}

fn write_human_report(
    output: &PreCommitVeinGateOutput,
    writer: &mut dyn std::io::Write,
) -> std::io::Result<()> {
    let short_digest = output.gate_digest.get(..12).unwrap_or(&output.gate_digest);
    if output.passed {
        writeln!(
            writer,
            "pre-commit-vein-gate: PASS ({}ms, {} changed file(s), {} verified cert(s), digest={short_digest})",
            output.elapsed_ms,
            output.changed_files.len(),
            output.verified_cert_paths.len()
        )?;
        for violation in &output.mneme_guard_violations {
            write_mneme_guard_violation_human(violation, writer)?;
        }
        return Ok(());
    }

    let mneme_error_count = output
        .mneme_guard_violations
        .iter()
        .filter(|v| v.is_error())
        .count();
    let total_violations = output.violations.len().saturating_add(mneme_error_count);
    writeln!(
        writer,
        "pre-commit-vein-gate: FAIL ({total_violations} violation(s), {}ms, digest={short_digest})",
        output.elapsed_ms
    )?;
    for entry in &output.playbook_entries {
        writeln!(
            writer,
            "  [{}] {}: {}",
            entry.severity.as_str(),
            entry.rule,
            entry.title
        )?;
        if !entry.affected_files.is_empty() {
            writeln!(writer, "    file: {}", entry.affected_files.join(", "))?;
        }
        if let Some(ref witness) = entry.failing_input_witness {
            writeln!(writer, "    witness: {witness}")?;
        }
        writeln!(writer, "    detail: {}", entry.summary)?;
        writeln!(writer, "    fix: {}", entry.remediation)?;
    }
    for violation in &output.mneme_guard_violations {
        write_mneme_guard_violation_human(violation, writer)?;
    }
    if let Some(ref path) = output.playbook_written_to {
        writeln!(
            writer,
            "  playbook: wrote {} ({} entries, schema={})",
            path,
            output.playbook_entries.len(),
            MNEME_PLAYBOOK_ENTRY_SCHEMA_V1
        )?;
    }
    if let Some(ref path) = output.playbook_store_path {
        writeln!(
            writer,
            "  playbook-store: updated {} (mneme_ingested={}, schema={})",
            path, output.mneme_ingested, MNEME_PLAYBOOK_ENTRY_SCHEMA_V1
        )?;
    }
    Ok(())
}

fn write_mneme_guard_violation_human(
    violation: &MnemeGuardViolation,
    writer: &mut dyn std::io::Write,
) -> std::io::Result<()> {
    writeln!(
        writer,
        "  [{}] mneme_compiled_guards::{}: {}",
        violation.severity, violation.rule_id, violation.rationale
    )?;
    writeln!(
        writer,
        "    file: {}:{}",
        violation.file_path, violation.line
    )?;
    writeln!(writer, "    pattern: {}", violation.matched_pattern)?;
    if let Some(ref hint) = violation.replacement_hint {
        writeln!(writer, "    fix: {hint}")?;
    }
    Ok(())
}
