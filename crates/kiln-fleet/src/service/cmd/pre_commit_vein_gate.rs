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
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use kiln_review_core::merge_train::vein_gate::{
    NegativeDenyPromotionPolicy, NegativeDenyPromotionVerdict,
    evaluate_security_gate_negative_deny_promotion, parse_negative_deny_receipt_json,
};
use kiln_review_core::merge_train::{
    ProofCertVerificationBindings, parse_kamacite_receipt_with_bindings_json,
};
use kiln_review_core::{
    CompiledMnemeGuardPack, DriftRelation, MNEME_PLAYBOOK_ENTRY_SCHEMA_V1, MnemeGuardViolation,
    MnemePlaybookFailureEntry, OctetSeamDriftReport, ProofCertGateConfig, VeinGateRejectionReason,
    VeinMergeTrainGate, VeinMergeTrainGateInput, build_mneme_playbook_entries,
    evaluate_compiled_guards, merge_playbook_entries, parse_vein_drift_report_json,
};
use serde::{Deserialize, Serialize};

use crate::base::atomic_file::{AtomicPublishSpec, DEFAULT_STAGE_ATTEMPTS, publish_atomic_bytes};

static STAGED_SNAPSHOT_SEQ: AtomicU64 = AtomicU64::new(1);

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
  kiln-fleet pre-commit-vein-gate [--repo PATH] [--diff-base REV] [--changed-files PATH...] [--vein-report PATH] [--octet-report PATH] [--kamacite-receipt PATH]... [--verifier-pubkey 64-HEX]... [--negative-deny-receipt PATH]... [--require-negative-deny] [--vein-bin PATH] [--fleet-index PATH] [--octet-bin PATH] [--octet-cache-dir PATH] [--mneme-guards PATH] [--emit-playbook PATH] [--ingest-mneme PATH] [--mneme-bin PATH] [--json]";

/// Parsed CLI options for `kiln-fleet pre-commit-vein-gate`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PreCommitVeinGateOptions {
    pub repo: PathBuf,
    pub diff_base: String,
    pub changed_files: Vec<String>,
    pub vein_report: Option<PathBuf>,
    pub octet_report: Option<PathBuf>,
    pub kamacite_receipts: Vec<PathBuf>,
    pub verifier_pubkeys: Vec<String>,
    pub negative_deny_receipts: Vec<PathBuf>,
    pub require_negative_deny: bool,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub negative_deny_verdict: Option<NegativeDenyPromotionVerdict>,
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
    let mut verifier_pubkeys: Vec<String> = Vec::new();
    let mut negative_deny_receipts: Vec<PathBuf> = Vec::new();
    let mut require_negative_deny = false;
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
            "--verifier-pubkey" => {
                let value = next_value(arguments, &mut index, "--verifier-pubkey")?;
                verifier_pubkeys.push(value.to_owned());
            }
            "--negative-deny-receipt" => {
                let value = next_value(arguments, &mut index, "--negative-deny-receipt")?;
                negative_deny_receipts.push(PathBuf::from(value));
            }
            "--require-negative-deny" => {
                require_negative_deny = true;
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
        verifier_pubkeys,
        negative_deny_receipts,
        require_negative_deny,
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

use super::args::next_value;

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
    if !options.verifier_pubkeys.is_empty() {
        config.trusted_verifier_pubkeys = options.verifier_pubkeys.clone();
    }

    let initial_changed_files = resolve_initial_changed_files(options)?;
    let drift_report = load_drift_report(options, initial_changed_files.as_deref())?;

    let mut raw_receipts = Vec::new();
    for receipt_path in &options.kamacite_receipts {
        raw_receipts.push((receipt_path.clone(), read_bounded_utf8(receipt_path)?));
    }

    let changed_files =
        finalize_changed_files(initial_changed_files, drift_report.as_ref(), &raw_receipts)?;
    for rel_path in &changed_files {
        let _validated = validate_safe_repo_rel_path(&options.repo, rel_path)?;
    }

    let touched_certs: Vec<String> = changed_files
        .iter()
        .filter(|path| config.is_proof_cert_path(path))
        .cloned()
        .collect();

    let mut bindings = ProofCertVerificationBindings::default();
    for cert_path in &touched_certs {
        if let Some(cert_bytes) = read_staged_or_disk_bytes(&options.repo, cert_path)? {
            let actual_blake3 = blake3::hash(&cert_bytes).to_hex().to_string();
            bindings
                .cert_content_blake3
                .insert(cert_path.clone(), actual_blake3);
        }
    }

    let mut proof_receipts = Vec::with_capacity(raw_receipts.len());
    for (receipt_path, raw_json) in &raw_receipts {
        let cert_hint = infer_receipt_cert_path(raw_json, &touched_certs);
        let (parsed, sig_binding) = parse_kamacite_receipt_with_bindings_json(&cert_hint, raw_json)
            .map_err(|err| {
                format!(
                    "failed to parse kamacite receipt {}: {err}",
                    receipt_path.display()
                )
            })?;
        if let Some(sig) = sig_binding {
            bindings
                .receipt_signatures
                .insert(normalize_path(&parsed.cert_path), sig);
        }
        proof_receipts.push(parsed);
    }

    let head_sha = detect_head_sha(&options.repo)?.unwrap_or_else(|| FALLBACK_HEAD_SHA.to_owned());

    let input = VeinMergeTrainGateInput {
        pr_number: 0,
        head_sha: head_sha.clone(),
        changed_files: changed_files.clone(),
        drift_report,
        proof_receipts,
    };

    let verdict = VeinMergeTrainGate::new(config).evaluate_with_bindings(&input, &bindings);
    let playbook_entries = build_mneme_playbook_entries(&verdict);

    // Gate #5 (`mneme_compiled_guards`): `<5ms` deterministic source evaluation
    // against compiled bug-immunity guard packs (`--mneme-guards` or default cache).
    let (mneme_guards_path, mneme_guard_violations) =
        evaluate_mneme_compiled_guards_gate(options, &changed_files)?;
    let has_blocking_mneme_violation = mneme_guard_violations
        .iter()
        .any(MnemeGuardViolation::is_error);

    // Gate #6 (Octet Anti-Theater Ban 5): require verified production-entrypoint
    // negative DENY integration tests for touched security gates before promotion.
    let negative_deny_verdict = if options.require_negative_deny
        || !options.negative_deny_receipts.is_empty()
    {
        let mut parsed_nd_receipts = Vec::with_capacity(options.negative_deny_receipts.len());
        for receipt_path in &options.negative_deny_receipts {
            let raw = read_bounded_utf8(receipt_path)?;
            let parsed = parse_negative_deny_receipt_json(&raw).map_err(|err| {
                format!(
                    "failed to parse negative-DENY receipt {}: {err}",
                    receipt_path.display()
                )
            })?;
            parsed_nd_receipts.push(parsed);
        }
        let policy = NegativeDenyPromotionPolicy::strict_default();
        Some(evaluate_security_gate_negative_deny_promotion(
            &policy,
            &head_sha,
            &changed_files,
            &parsed_nd_receipts,
        ))
    } else {
        None
    };
    let negative_deny_passed = negative_deny_verdict
        .as_ref()
        .is_none_or(|nd| nd.eligible);

    let passed = verdict.admitted && !has_blocking_mneme_violation && negative_deny_passed;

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
        negative_deny_verdict,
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
            // Gate 1: per-file `vein guard` on changed `.rs`/`.ncl` files (fail-closed if > cap).
            let guard_targets: Vec<&String> = changed_slice
                .iter()
                .filter(|path| is_rust_path(path) || is_nickel_path(path))
                .collect();
            if guard_targets.len() > MAX_VEIN_GUARD_FILES {
                return Err(format!(
                    "TooManyChangedFiles: {} changed .rs/.ncl files exceed maximum guard cap of {MAX_VEIN_GUARD_FILES}; split the commit into smaller units",
                    guard_targets.len()
                ));
            }
            for rel_path in guard_targets {
                let validated_rel = validate_safe_repo_rel_path(&options.repo, rel_path)?;
                let full_path = options.repo.join(&validated_rel);
                let staged_snapshot =
                    materialize_staged_guard_target(&options.repo, &validated_rel, &full_path)?;
                let Some(guard_target) = staged_snapshot else {
                    continue;
                };
                reports.push(run_local_vein_guard(
                    vein_bin,
                    &options.repo,
                    &validated_rel,
                    guard_target.path(),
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

fn run_command_draining_pipes(
    cmd: &mut std::process::Command,
    max_polls: usize,
    label: &str,
) -> Result<(std::process::ExitStatus, Vec<u8>, Vec<u8>), String> {
    let mut child = cmd
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|err| format!("failed to spawn {label}: {err}"))?;

    let stdout_pipe = child
        .stdout
        .take()
        .ok_or_else(|| format!("{label} subprocess missing stdout pipe"))?;
    let stderr_pipe = child
        .stderr
        .take()
        .ok_or_else(|| format!("{label} subprocess missing stderr pipe"))?;

    // Drain stdout and stderr concurrently BEFORE waiting so >64 KiB output never deadlocks pipes.
    let stdout_thread = std::thread::spawn(move || read_pipe_bytes_bounded(stdout_pipe));
    let stderr_thread = std::thread::spawn(move || read_pipe_bytes_bounded(stderr_pipe));

    let Some(status) = wait_bounded(&mut child, max_polls) else {
        let _ = stdout_thread.join();
        let _ = stderr_thread.join();
        return Err(format!("{label} timed out"));
    };

    let stdout = stdout_thread
        .join()
        .map_err(|_| format!("{label} stdout reader thread panicked"))??;
    let stderr = stderr_thread
        .join()
        .map_err(|_| format!("{label} stderr reader thread panicked"))??;

    Ok((status, stdout, stderr))
}

fn run_bounded_json_command(
    bin: &Path,
    args: &[OsString],
    max_polls: usize,
    label: &str,
) -> Result<(std::process::ExitStatus, String), String> {
    let mut cmd = std::process::Command::new(bin);
    cmd.args(args);
    let full_label = format!("{label} {}", bin.display());
    let (status, stdout_bytes, stderr_bytes) =
        run_command_draining_pipes(&mut cmd, max_polls, &full_label)?;

    let stdout = String::from_utf8(stdout_bytes)
        .map_err(|_| format!("{full_label} emitted non-UTF-8 stdout"))?;
    let stderr = String::from_utf8_lossy(&stderr_bytes);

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
        .filter(|finding| finding.relation == DriftRelation::StrictlyWeaker)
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

enum StagedGuardTarget {
    Worktree(PathBuf),
    TempSnapshot { path: PathBuf, dir: PathBuf },
}

impl StagedGuardTarget {
    fn path(&self) -> &Path {
        match self {
            Self::Worktree(p) => p,
            Self::TempSnapshot { path, .. } => path,
        }
    }
}

impl Drop for StagedGuardTarget {
    fn drop(&mut self) {
        if let Self::TempSnapshot { dir, .. } = self {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

fn materialize_staged_guard_target(
    repo: &Path,
    rel_path: &str,
    full_path: &Path,
) -> Result<Option<StagedGuardTarget>, String> {
    let staged_spec = format!(":{rel_path}");
    match run_git_bytes_query(repo, &["show", &staged_spec]) {
        GitBytesOutcome::Success(staged_bytes) => {
            if full_path.is_file()
                && let Ok(disk_bytes) = read_bounded_bytes(full_path)
                && disk_bytes == staged_bytes
            {
                return Ok(Some(StagedGuardTarget::Worktree(full_path.to_path_buf())));
            }
            let seq = STAGED_SNAPSHOT_SEQ.fetch_add(1, Ordering::Relaxed);
            let snap_dir = std::env::temp_dir().join(format!(
                "kiln-pre-commit-staged-{}-{seq}",
                std::process::id()
            ));
            let file_name = Path::new(rel_path)
                .file_name()
                .ok_or_else(|| format!("invalid staged file name '{rel_path}'"))?;
            std::fs::create_dir_all(&snap_dir).map_err(|err| {
                format!(
                    "failed to create staged snapshot dir {}: {err}",
                    snap_dir.display()
                )
            })?;
            let snap_path = snap_dir.join(file_name);
            if let Err(err) = std::fs::write(&snap_path, &staged_bytes) {
                let _ = std::fs::remove_dir_all(&snap_dir);
                return Err(format!(
                    "failed to write staged snapshot {}: {err}",
                    snap_path.display()
                ));
            }
            Ok(Some(StagedGuardTarget::TempSnapshot {
                path: snap_path,
                dir: snap_dir,
            }))
        }
        GitBytesOutcome::NotFoundOrNotGitRepo => {
            if full_path.is_file() {
                Ok(Some(StagedGuardTarget::Worktree(full_path.to_path_buf())))
            } else {
                Ok(None)
            }
        }
        GitBytesOutcome::Failed(err) => Err(err),
    }
}

fn read_staged_or_disk_bytes(repo: &Path, rel_path: &str) -> Result<Option<Vec<u8>>, String> {
    let validated = validate_safe_repo_rel_path(repo, rel_path)?;
    let staged_spec = format!(":{validated}");
    match run_git_bytes_query(repo, &["show", &staged_spec]) {
        GitBytesOutcome::Success(bytes) => Ok(Some(bytes)),
        GitBytesOutcome::NotFoundOrNotGitRepo => {
            let full_path = repo.join(&validated);
            if full_path.is_file() {
                Ok(Some(read_bounded_bytes(&full_path)?))
            } else {
                Ok(None)
            }
        }
        GitBytesOutcome::Failed(err) => Err(err),
    }
}

fn validate_safe_repo_rel_path(repo: &Path, raw: &str) -> Result<String, String> {
    let normalized = normalize_path(raw);
    if normalized.is_empty() {
        return Err("changed path must not be empty".to_owned());
    }
    if normalized.contains('\0')
        || normalized.contains('\\')
        || normalized.chars().any(char::is_control)
    {
        return Err(format!(
            "changed path '{raw}' contains forbidden control character or backslash"
        ));
    }
    let path = Path::new(&normalized);
    if path.is_absolute() {
        return Err(format!(
            "changed path '{raw}' must be repository-relative, not absolute"
        ));
    }
    for component in path.components() {
        match component {
            Component::Normal(_) => {}
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!(
                    "changed path '{raw}' escapes repository root via traversal or root component"
                ));
            }
        }
    }
    // If both repo and joined target exist on disk, verify canonical confinement (kills symlink escapes).
    if repo.exists()
        && let Ok(canon_repo) = std::fs::canonicalize(repo)
    {
        let joined = repo.join(&normalized);
        if joined.exists() || std::fs::symlink_metadata(&joined).is_ok() {
            if let Ok(canon_target) = std::fs::canonicalize(&joined) {
                if !canon_target.starts_with(&canon_repo) {
                    return Err(format!(
                        "changed path '{raw}' resolves outside repository root '{}'",
                        canon_repo.display()
                    ));
                }
            } else if std::fs::symlink_metadata(&joined)
                .is_ok_and(|meta| meta.file_type().is_symlink())
            {
                return Err(format!(
                    "changed path '{raw}' is a dangling or escaping symlink"
                ));
            }
        }
    }
    Ok(normalized)
}

fn resolve_initial_changed_files(
    options: &PreCommitVeinGateOptions,
) -> Result<Option<Vec<String>>, String> {
    if !options.changed_files.is_empty() {
        let mut deduped = BTreeSet::new();
        for raw in &options.changed_files {
            let validated = validate_safe_repo_rel_path(&options.repo, raw)?;
            deduped.insert(validated);
        }
        return Ok(Some(deduped.into_iter().collect()));
    }

    let has_offline_report = options.vein_report.is_some() || options.octet_report.is_some();
    match run_git_staged_diff_name_only(&options.repo, &options.diff_base)? {
        Some(files) => Ok(Some(files)),
        None if has_offline_report => Ok(None),
        None => Err(format!(
            "repository {} is not a git repository; pass --changed-files or initialize git",
            options.repo.display()
        )),
    }
}

fn finalize_changed_files(
    initial: Option<Vec<String>>,
    drift_report: Option<&OctetSeamDriftReport>,
    raw_receipts: &[(PathBuf, String)],
) -> Result<Vec<String>, String> {
    if let Some(files) = initial {
        return Ok(files);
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
    Ok(derived.into_iter().collect())
}

fn normalize_path(raw: &str) -> String {
    let mut trimmed = raw.trim();
    while let Some(stripped) = trimmed.strip_prefix("./") {
        trimmed = stripped;
    }
    trimmed.to_owned()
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

enum GitQueryOutcome {
    Success(String),
    NotAGitRepo,
    UnbornHead,
    Failed(String),
}

enum GitBytesOutcome {
    Success(Vec<u8>),
    NotFoundOrNotGitRepo,
    Failed(String),
}

fn run_git_staged_diff_name_only(
    repo: &Path,
    diff_base: &str,
) -> Result<Option<Vec<String>>, String> {
    // Check repository presence explicitly first so `git diff --cached` never falls back to
    // `--no-index` usage errors outside a git repository.
    match run_git_query_outcome(repo, &["rev-parse", "--git-dir"], false) {
        GitQueryOutcome::Success(_) => {}
        GitQueryOutcome::NotAGitRepo => return Ok(None),
        GitQueryOutcome::UnbornHead => {}
        GitQueryOutcome::Failed(err) => return Err(err),
    }

    // In pre-commit mode, scan the staged git index (`git diff --cached --name-only`) to avoid
    // worktree/index TOCTOU. When `diff_base == "HEAD"`, omitting the rev also works cleanly on
    // unborn HEAD (first commit in a fresh repository). Custom `--diff-base` values MUST NOT be
    // silently misclassified as unborn HEAD when invalid.
    let is_head_base = diff_base == DEFAULT_DIFF_BASE;
    let outcome = if is_head_base {
        run_git_query_outcome(repo, &["diff", "--cached", "--name-only"], true)
    } else {
        run_git_query_outcome(repo, &["diff", "--cached", "--name-only", diff_base], false)
    };
    match outcome {
        GitQueryOutcome::Success(output) => {
            let mut files = BTreeSet::new();
            for line in output.lines() {
                let normalized = normalize_path(line);
                if !normalized.is_empty() {
                    let validated = validate_safe_repo_rel_path(repo, &normalized)?;
                    files.insert(validated);
                }
            }
            Ok(Some(files.into_iter().collect()))
        }
        GitQueryOutcome::NotAGitRepo => Ok(None),
        GitQueryOutcome::UnbornHead => {
            // Unborn HEAD fallback (only reachable when `diff_base == "HEAD"`): diff cached against empty tree.
            match run_git_query_outcome(repo, &["diff", "--cached", "--name-only"], true) {
                GitQueryOutcome::Success(output) => {
                    let mut files = BTreeSet::new();
                    for line in output.lines() {
                        let normalized = normalize_path(line);
                        if !normalized.is_empty() {
                            let validated = validate_safe_repo_rel_path(repo, &normalized)?;
                            files.insert(validated);
                        }
                    }
                    Ok(Some(files.into_iter().collect()))
                }
                GitQueryOutcome::NotAGitRepo => Ok(None),
                GitQueryOutcome::UnbornHead => Ok(Some(Vec::new())),
                GitQueryOutcome::Failed(err) => Err(err),
            }
        }
        GitQueryOutcome::Failed(err) => Err(err),
    }
}

fn detect_head_sha(repo: &Path) -> Result<Option<String>, String> {
    match run_git_query_outcome(repo, &["rev-parse", "--verify", "HEAD"], true) {
        GitQueryOutcome::Success(sha) => {
            let trimmed = sha.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                Ok(Some(trimmed.to_owned()))
            }
        }
        GitQueryOutcome::NotAGitRepo | GitQueryOutcome::UnbornHead => Ok(None),
        GitQueryOutcome::Failed(err) => Err(err),
    }
}

fn is_not_a_git_repo_stderr(stderr_lower: &str) -> bool {
    stderr_lower.contains("not a git repository")
}

fn is_unborn_head_stderr(stderr_lower: &str) -> bool {
    stderr_lower.contains("needed a single revision")
        || stderr_lower.contains("unknown revision")
        || stderr_lower.contains("bad revision 'head'")
        || stderr_lower.contains("ambiguous argument 'head'")
}

fn run_git_query_outcome(repo: &Path, args: &[&str], allow_unborn_head: bool) -> GitQueryOutcome {
    let mut cmd = std::process::Command::new("git");
    cmd.args(args).current_dir(repo);
    let label = format!("git {}", args.join(" "));
    match run_command_draining_pipes(&mut cmd, GIT_MAX_POLLS, &label) {
        Ok((status, stdout_bytes, stderr_bytes)) => {
            let stderr_text = String::from_utf8_lossy(&stderr_bytes);
            if !status.success() {
                let lower = stderr_text.to_ascii_lowercase();
                if is_not_a_git_repo_stderr(&lower) {
                    return GitQueryOutcome::NotAGitRepo;
                }
                if allow_unborn_head && is_unborn_head_stderr(&lower) {
                    return GitQueryOutcome::UnbornHead;
                }
                return GitQueryOutcome::Failed(format!(
                    "{label} failed with status {status}: {}",
                    stderr_text.trim()
                ));
            }
            match String::from_utf8(stdout_bytes) {
                Ok(text) => GitQueryOutcome::Success(text),
                Err(_) => GitQueryOutcome::Failed(format!("{label} emitted non-UTF-8 stdout")),
            }
        }
        Err(err) => GitQueryOutcome::Failed(err),
    }
}

fn run_git_bytes_query(repo: &Path, args: &[&str]) -> GitBytesOutcome {
    let mut cmd = std::process::Command::new("git");
    cmd.args(args).current_dir(repo);
    let label = format!("git {}", args.join(" "));
    match run_command_draining_pipes(&mut cmd, GIT_MAX_POLLS, &label) {
        Ok((status, stdout_bytes, stderr_bytes)) => {
            if status.success() {
                return GitBytesOutcome::Success(stdout_bytes);
            }
            let stderr_text = String::from_utf8_lossy(&stderr_bytes);
            let lower = stderr_text.to_ascii_lowercase();
            if is_not_a_git_repo_stderr(&lower)
                || lower.contains("does not exist")
                || lower.contains("exists on disk, but not in")
                || lower.contains("path '")
                || lower.contains("invalid object name")
            {
                return GitBytesOutcome::NotFoundOrNotGitRepo;
            }
            GitBytesOutcome::Failed(format!(
                "{label} failed with status {status}: {}",
                stderr_text.trim()
            ))
        }
        Err(err) => GitBytesOutcome::Failed(err),
    }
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

fn read_pipe_bytes_bounded(mut reader: impl std::io::Read) -> Result<Vec<u8>, String> {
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
    Ok(bytes)
}

fn read_bounded_bytes(path: &Path) -> Result<Vec<u8>, String> {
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
    Ok(bytes)
}

fn read_bounded_utf8(path: &Path) -> Result<String, String> {
    let bytes = read_bounded_bytes(path)?;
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
    let ban5_denial_count = output
        .negative_deny_verdict
        .as_ref()
        .map_or(0, |nd| nd.denials.len());
    let total_violations = output
        .violations
        .len()
        .saturating_add(mneme_error_count)
        .saturating_add(ban5_denial_count);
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
    if let Some(ref nd) = output.negative_deny_verdict {
        for denial in &nd.denials {
            writeln!(writer, "  [error] anti_theater.ban5: {denial}")?;
        }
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

#[cfg(test)]
mod ban5_entrypoint_tests {
    use super::*;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    #[test]
    fn cli_entrypoint_enforces_ban5_negative_deny_receipts_fail_closed() -> TestResult {
        let dir = tempfile::tempdir()?;
        let drift_path = dir.path().join("clean-drift.json");
        std::fs::write(
            &drift_path,
            r#"{"diff_base":"HEAD","command_passed":true,"strictly_weaker_count":0,"findings":[]}"#,
        )?;
        let gate_file = "crates/kiln-fleet-core/src/rising_tide_gate.rs";
        let receipt_digest = "a".repeat(64);

        // 1. Missing receipt when --require-negative-deny is set on a security gate change -> EXIT_REFUSED.
        let missing_opts = parse_options(&[
            "--repo".to_owned(),
            dir.path().display().to_string(),
            "--changed-files".to_owned(),
            gate_file.to_owned(),
            "--vein-report".to_owned(),
            drift_path.display().to_string(),
            "--require-negative-deny".to_owned(),
            "--json".to_owned(),
        ])
        .map_err(|e| e.0)?;
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = execute(&missing_opts, &mut out, &mut err);
        assert_eq!(code, super::super::EXIT_REFUSED);
        let parsed: PreCommitVeinGateOutput = serde_json::from_slice(&out)?;
        assert!(!parsed.passed);
        assert!(parsed.negative_deny_verdict.is_some_and(|v| !v.eligible));

        // 2. Helper-only unit test receipt -> EXIT_REFUSED.
        let helper_receipt_path = dir.path().join("helper-only.json");
        std::fs::write(
            &helper_receipt_path,
            serde_json::json!({
                "schema": "kiln.security-gate-negative-deny-receipt.v1",
                "receipt_blake3": receipt_digest,
                "head_sha": FALLBACK_HEAD_SHA,
                "evidence": [{
                    "gate_path": gate_file,
                    "test_name": "internal_helper_only",
                    "entrypoint_kind": "helper_unit_only",
                    "entrypoint_symbol": "validate_policy",
                    "adversarial_input_summary": "empty classes",
                    "observed_verdict": "deny",
                    "passed": true
                }]
            })
            .to_string(),
        )?;
        let helper_opts = parse_options(&[
            "--repo".to_owned(),
            dir.path().display().to_string(),
            "--changed-files".to_owned(),
            gate_file.to_owned(),
            "--vein-report".to_owned(),
            drift_path.display().to_string(),
            "--negative-deny-receipt".to_owned(),
            helper_receipt_path.display().to_string(),
            "--require-negative-deny".to_owned(),
            "--json".to_owned(),
        ])
        .map_err(|e| e.0)?;
        let mut out2 = Vec::new();
        let mut err2 = Vec::new();
        assert_eq!(
            execute(&helper_opts, &mut out2, &mut err2),
            super::super::EXIT_REFUSED
        );

        // 3. Passing production-entrypoint negative DENY receipt -> EXIT_OK + bound digest.
        let valid_receipt_path = dir.path().join("valid-nd.json");
        std::fs::write(
            &valid_receipt_path,
            serde_json::json!({
                "schema": "kiln.security-gate-negative-deny-receipt.v1",
                "receipt_blake3": receipt_digest,
                "head_sha": FALLBACK_HEAD_SHA,
                "evidence": [{
                    "gate_path": gate_file,
                    "test_name": "http_and_mcp_canary_plan_enforce_rising_tide_preflight_gate_fail_closed",
                    "entrypoint_kind": "http_router",
                    "entrypoint_symbol": "POST /v1/fleet/canary-plan",
                    "adversarial_input_summary": "synthetic loopback receipt submitted for live fleet policy",
                    "observed_verdict": "deny",
                    "passed": true
                }]
            })
            .to_string(),
        )?;
        let valid_opts = parse_options(&[
            "--repo".to_owned(),
            dir.path().display().to_string(),
            "--changed-files".to_owned(),
            gate_file.to_owned(),
            "--vein-report".to_owned(),
            drift_path.display().to_string(),
            "--negative-deny-receipt".to_owned(),
            valid_receipt_path.display().to_string(),
            "--require-negative-deny".to_owned(),
            "--json".to_owned(),
        ])
        .map_err(|e| e.0)?;
        let mut out3 = Vec::new();
        let mut err3 = Vec::new();
        assert_eq!(
            execute(&valid_opts, &mut out3, &mut err3),
            super::super::EXIT_OK
        );
        let ok_parsed: PreCommitVeinGateOutput = serde_json::from_slice(&out3)?;
        assert!(ok_parsed.passed);
        assert_eq!(
            ok_parsed
                .negative_deny_verdict
                .as_ref()
                .map(|v| v.bound_receipt_digests.as_slice()),
            Some([receipt_digest].as_slice())
        );
        Ok(())
    }
}
