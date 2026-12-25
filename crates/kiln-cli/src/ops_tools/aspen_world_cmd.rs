//! CLI subcommand handler for `kiln aspen-world`:
//! - `kiln aspen-world verify-dag <generation-dir> [--json] [--write-proof <path>] [--sign-key-file <path>] [--host <name>] [--epoch <u64>] [--qemu-receipt-digest <64-hex>]`
//! - `kiln aspen-world verify-proof <proof-bundle.json> (--trusted-key <64-hex>... | --fleet <iroh-fleet.json> | --allow-unsigned-integrity-only) [--generation-dir <dir>] [--json]`
//! - `kiln aspen-world vault-plan --manifest <iroh-fleet.json> --host <name> [--epoch <u64>] [--world-head <64-hex>] [--json]`

use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use kiln_adapter_iroh::{
    FleetPromotionProofBundle, FleetWorldDeltaRequest, FleetWorldEpoch, GENESIS_WORLD_HEAD_BLAKE3,
    GenerationPreflightReport, PreflightOptions, VaultFailoverPlan, VaultQuorumMode,
    compute_generation_content_blake3, load_and_verify_promotion_proof_bundle,
    load_and_verify_promotion_proof_bundle_integrity_only, load_ed25519_signing_key_file,
    parse_strict_ed25519_public_key_hex, sign_promotion_proof_bundle,
    verify_generation_preflight_with_options,
};
use onix_fleet_wire_core::hex::is_canonical_blake3_hex;
use onix_fleet_wire_core::{MAX_FLEET_MANIFEST_BYTES, parse_fleet_manifest_json};
use serde::{Deserialize, Serialize};

/// Schema identifier for JSON output of `kiln aspen-world verify-proof`.
pub const VERIFY_PROOF_CLI_SCHEMA: &str = "kiln.aspen-world.verify-proof.v1";
/// Schema identifier for JSON output of `kiln aspen-world vault-plan`.
pub const VAULT_PLAN_CLI_SCHEMA: &str = "kiln.aspen-world.vault-plan.v1";

const EXIT_SUCCESS: i32 = 0;
const EXIT_FAILURE: i32 = 1;
const EXIT_USAGE: i32 = 2;

static PROOF_WRITE_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Usage text for `kiln aspen-world`.
pub const ASPEN_WORLD_USAGE: &str = "\
usage: kiln aspen-world <subcommand> [options]

Static systemd DAG deadlock verifier, content-bound Ed25519-authenticated generation
preflight proof emitter/verifier, and 5-node direct-LAN Iroh Aspen Vault failover planner.

subcommands:
  verify-dag <generation-dir> [--json] [--write-proof <path>] [--sign-key-file <path>]
             [--host <name>] [--epoch <u64>] [--qemu-receipt-digest <64-hex>]
      parse systemd units, drop-ins, aliases, templates, and /etc/fstab, run Tarjan/Kahn
      cycle detection, verify OnixOS preflight invariants, and emit a content-bound
      BLAKE3 (optionally Ed25519-signed) proof bundle (exits non-zero on failure)
  verify-proof <proof-bundle.json> (--trusted-key <64-hex>... | --fleet <iroh-fleet.json> |
               --allow-unsigned-integrity-only) [--generation-dir <dir>] [--json]
      authenticate a FleetPromotionProofBundle fail-closed via strict Ed25519 against
      trusted signer key(s); --allow-unsigned-integrity-only checks digest integrity ONLY
      and is always labeled INTEGRITY-ONLY (UNAUTHENTICATED)
  vault-plan --manifest <iroh-fleet.json> --host <name> [--epoch <u64>]
             [--world-head <64-hex>] [--json]
      construct ordered local loopback + direct-LAN Iroh /onix/vault/1 failover endpoints,
      verify quorum topology, and emit canonical FleetWorldEpoch delta requests
  -h, --help";

/// Output formatting choice for `kiln aspen-world`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OutputFormat {
    Human,
    Json,
}

/// Trust mode for `kiln aspen-world verify-proof`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum VerifyProofTrustMode {
    /// Fail-closed strict Ed25519 authentication against explicit trusted keys and/or fleet manifest.
    Authenticated {
        trusted_keys: Vec<String>,
        fleet_manifest: Option<PathBuf>,
    },
    /// Explicit unauthenticated digest-only check (`INTEGRITY-ONLY`).
    IntegrityOnlyUnauthenticated,
}

/// Structured execution outcome for `kiln aspen-world`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AspenWorldCliOutcome {
    pub stdout: Option<String>,
    pub stderr: Option<String>,
    pub exit_code: i32,
}

/// Parsed CLI command for `kiln aspen-world`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AspenWorldCommand {
    Help,
    VerifyDag {
        generation_dir: PathBuf,
        output_format: OutputFormat,
        write_proof: Option<PathBuf>,
        sign_key_file: Option<PathBuf>,
        options: PreflightOptions,
    },
    VerifyProof {
        proof_bundle_path: PathBuf,
        trust_mode: VerifyProofTrustMode,
        generation_dir: Option<PathBuf>,
        output_format: OutputFormat,
    },
    VaultPlan {
        manifest_path: PathBuf,
        host: String,
        from_epoch: FleetWorldEpoch,
        output_format: OutputFormat,
    },
}

/// JSON verdict payload rendered by `kiln aspen-world verify-proof --json`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct VerifyProofCliVerdict {
    pub schema: String,
    pub valid: bool,
    pub authenticated: bool,
    pub verification_mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle: Option<FleetPromotionProofBundle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// JSON report payload rendered by `kiln aspen-world vault-plan --json`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct VaultPlanCliReport {
    pub schema: String,
    pub plan: VaultFailoverPlan,
    pub world_delta_requests: Vec<FleetWorldDeltaRequest>,
}

fn next_flag_value(args: &[String], idx: &mut usize, flag: &str) -> Result<String, String> {
    *idx = idx.saturating_add(1);
    args.get(*idx)
        .cloned()
        .ok_or_else(|| format!("flag '{flag}' requires a value"))
}

/// Parse CLI arguments following `kiln aspen-world`.
///
/// # Errors
/// Returns a human-readable usage error string on unknown flags or missing required values.
pub fn parse_aspen_world_args(args: &[String]) -> Result<AspenWorldCommand, String> {
    let Some(subcommand) = args.first() else {
        return Ok(AspenWorldCommand::Help);
    };
    let rest = args.get(1..).unwrap_or(&[]);
    match subcommand.as_str() {
        "-h" | "--help" | "help" => Ok(AspenWorldCommand::Help),
        "verify-dag" => parse_verify_dag_args(rest),
        "verify-proof" => parse_verify_proof_args(rest),
        "vault-plan" => parse_vault_plan_args(rest),
        other => Err(format!(
            "unknown aspen-world subcommand '{other}' (expected verify-dag, verify-proof, or vault-plan)"
        )),
    }
}

fn parse_verify_dag_args(args: &[String]) -> Result<AspenWorldCommand, String> {
    let mut generation_dir: Option<PathBuf> = None;
    let mut output_format = OutputFormat::Human;
    let mut write_proof: Option<PathBuf> = None;
    let mut sign_key_file: Option<PathBuf> = None;
    let mut options = PreflightOptions::default();

    let mut idx = 0usize;
    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "-h" | "--help" => return Ok(AspenWorldCommand::Help),
            "--json" => output_format = OutputFormat::Json,
            "--write-proof" => {
                let raw = next_flag_value(args, &mut idx, "--write-proof")?;
                write_proof = Some(PathBuf::from(raw));
            }
            "--sign-key-file" => {
                let raw = next_flag_value(args, &mut idx, "--sign-key-file")?;
                sign_key_file = Some(PathBuf::from(raw));
            }
            "--host" => {
                let raw = next_flag_value(args, &mut idx, "--host")?;
                options.host_override = Some(raw);
            }
            "--epoch" => {
                let raw = next_flag_value(args, &mut idx, "--epoch")?;
                let parsed = raw
                    .parse::<u64>()
                    .map_err(|err| format!("invalid --epoch '{raw}': {err}"))?;
                options.epoch = parsed;
            }
            "--qemu-receipt-digest" => {
                let raw = next_flag_value(args, &mut idx, "--qemu-receipt-digest")?;
                if !is_canonical_blake3_hex(&raw) {
                    return Err(
                        "--qemu-receipt-digest must be a canonical lowercase 64-hex BLAKE3 digest"
                            .to_owned(),
                    );
                }
                options.qemu_gate_receipt_digest = Some(raw);
            }
            flag if flag.starts_with('-') => {
                return Err(format!("unknown verify-dag option '{flag}'"));
            }
            positional => {
                if generation_dir.is_some() {
                    return Err(format!(
                        "unexpected extra positional argument '{positional}'"
                    ));
                }
                generation_dir = Some(PathBuf::from(positional));
            }
        }
        idx = idx.saturating_add(1);
    }

    let Some(dir) = generation_dir else {
        return Err("missing required <generation-dir> argument".to_owned());
    };
    Ok(AspenWorldCommand::VerifyDag {
        generation_dir: dir,
        output_format,
        write_proof,
        sign_key_file,
        options,
    })
}

fn parse_verify_proof_args(args: &[String]) -> Result<AspenWorldCommand, String> {
    let mut proof_path: Option<PathBuf> = None;
    let mut trusted_keys: Vec<String> = Vec::new();
    let mut fleet_manifest: Option<PathBuf> = None;
    let mut generation_dir: Option<PathBuf> = None;
    let mut is_integrity_only = false;
    let mut output_format = OutputFormat::Human;

    let mut idx = 0usize;
    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "-h" | "--help" => return Ok(AspenWorldCommand::Help),
            "--json" => output_format = OutputFormat::Json,
            "--trusted-key" => {
                let raw = next_flag_value(args, &mut idx, "--trusted-key")?;
                let _vk = parse_strict_ed25519_public_key_hex(&raw, "--trusted-key")
                    .map_err(|err| err.to_string())?;
                trusted_keys.push(raw);
            }
            "--fleet" => {
                let raw = next_flag_value(args, &mut idx, "--fleet")?;
                fleet_manifest = Some(PathBuf::from(raw));
            }
            "--generation-dir" => {
                let raw = next_flag_value(args, &mut idx, "--generation-dir")?;
                generation_dir = Some(PathBuf::from(raw));
            }
            "--allow-unsigned-integrity-only" => {
                is_integrity_only = true;
            }
            flag if flag.starts_with('-') => {
                return Err(format!("unknown verify-proof option '{flag}'"));
            }
            positional => {
                if proof_path.is_some() {
                    return Err(format!(
                        "unexpected extra positional argument '{positional}'"
                    ));
                }
                proof_path = Some(PathBuf::from(positional));
            }
        }
        idx = idx.saturating_add(1);
    }

    let Some(path) = proof_path else {
        return Err("missing required <proof-bundle.json> argument".to_owned());
    };
    if is_integrity_only && (!trusted_keys.is_empty() || fleet_manifest.is_some()) {
        return Err(
            "--allow-unsigned-integrity-only cannot be combined with --trusted-key or --fleet"
                .to_owned(),
        );
    }
    let trust_mode = if is_integrity_only {
        VerifyProofTrustMode::IntegrityOnlyUnauthenticated
    } else if trusted_keys.is_empty() && fleet_manifest.is_none() {
        return Err(
            "verify-proof requires at least one --trusted-key <64-hex> or --fleet <iroh-fleet.json> (or explicit --allow-unsigned-integrity-only for unauthenticated digest check)"
                .to_owned(),
        );
    } else {
        VerifyProofTrustMode::Authenticated {
            trusted_keys,
            fleet_manifest,
        }
    };

    Ok(AspenWorldCommand::VerifyProof {
        proof_bundle_path: path,
        trust_mode,
        generation_dir,
        output_format,
    })
}

fn parse_vault_plan_args(args: &[String]) -> Result<AspenWorldCommand, String> {
    let mut manifest_path: Option<PathBuf> = None;
    let mut host: Option<String> = None;
    let mut epoch: u64 = 0;
    let mut world_head = GENESIS_WORLD_HEAD_BLAKE3.to_owned();
    let mut output_format = OutputFormat::Human;

    let mut idx = 0usize;
    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "-h" | "--help" => return Ok(AspenWorldCommand::Help),
            "--manifest" => {
                let raw = next_flag_value(args, &mut idx, "--manifest")?;
                manifest_path = Some(PathBuf::from(raw));
            }
            "--host" => {
                let raw = next_flag_value(args, &mut idx, "--host")?;
                host = Some(raw);
            }
            "--epoch" => {
                let raw = next_flag_value(args, &mut idx, "--epoch")?;
                epoch = raw
                    .parse::<u64>()
                    .map_err(|err| format!("invalid --epoch '{raw}': {err}"))?;
            }
            "--world-head" => {
                let raw = next_flag_value(args, &mut idx, "--world-head")?;
                if !is_canonical_blake3_hex(&raw) {
                    return Err(
                        "--world-head must be a canonical lowercase 64-hex BLAKE3 digest"
                            .to_owned(),
                    );
                }
                world_head = raw;
            }
            "--json" => output_format = OutputFormat::Json,
            other => return Err(format!("unexpected vault-plan argument '{other}'")),
        }
        idx = idx.saturating_add(1);
    }

    let Some(manifest_path) = manifest_path else {
        return Err("missing required --manifest <iroh-fleet.json>".to_owned());
    };
    let Some(host) = host else {
        return Err("missing required --host <name>".to_owned());
    };

    Ok(AspenWorldCommand::VaultPlan {
        manifest_path,
        host,
        from_epoch: FleetWorldEpoch {
            epoch,
            world_head_blake3: world_head,
        },
        output_format,
    })
}

fn read_declarative_config_utf8_bounded(path: &Path, max_bytes: u64) -> Result<String, String> {
    let pre_meta = fs::symlink_metadata(path)
        .map_err(|err| format!("failed to stat '{}': {err}", path.display()))?;
    if pre_meta.file_type().is_symlink() {
        let canonical = fs::canonicalize(path)
            .map_err(|err| format!("failed to canonicalize '{}': {err}", path.display()))?;
        if !canonical
            .to_str()
            .is_some_and(onix_fleet_wire_core::store_path::is_canonical_store_path_or_subpath)
        {
            return Err(format!(
                "refusing symlink '{}' resolving outside canonical store ('{}')",
                path.display(),
                canonical.display()
            ));
        }
        return read_regular_utf8_bounded(&canonical, max_bytes);
    }
    read_regular_utf8_bounded(path, max_bytes)
}

fn read_regular_utf8_bounded(path: &Path, max_bytes: u64) -> Result<String, String> {
    let pre_meta = fs::symlink_metadata(path)
        .map_err(|err| format!("failed to stat '{}': {err}", path.display()))?;
    if pre_meta.file_type().is_symlink() || !pre_meta.is_file() {
        return Err(format!(
            "refusing symlink or non-regular file '{}'",
            path.display()
        ));
    }
    let file =
        File::open(path).map_err(|err| format!("failed to open '{}': {err}", path.display()))?;
    let mut bytes = Vec::new();
    let mut limited = file.take(max_bytes.saturating_add(1));
    limited
        .read_to_end(&mut bytes)
        .map_err(|err| format!("failed to read '{}': {err}", path.display()))?;
    let Ok(len_u64) = u64::try_from(bytes.len()) else {
        return Err(format!(
            "file '{}' exceeds maximum size of {max_bytes} bytes",
            path.display()
        ));
    };
    if len_u64 > max_bytes {
        return Err(format!(
            "file '{}' exceeds maximum size of {max_bytes} bytes",
            path.display()
        ));
    }
    let post_meta = fs::symlink_metadata(path)
        .map_err(|err| format!("failed to re-stat '{}': {err}", path.display()))?;
    if post_meta.file_type().is_symlink() || !post_meta.is_file() {
        return Err(format!(
            "file '{}' changed to symlink or non-regular file during read",
            path.display()
        ));
    }
    String::from_utf8(bytes)
        .map_err(|err| format!("file '{}' is not valid UTF-8: {err}", path.display()))
}

fn write_atomic_symlink_safe(path: &Path, contents: &[u8]) -> Result<(), String> {
    if let Ok(meta) = fs::symlink_metadata(path)
        && (meta.file_type().is_symlink() || !meta.is_file())
    {
        return Err(format!(
            "refusing to overwrite symlink or non-regular path '{}'",
            path.display()
        ));
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let parent_meta = fs::symlink_metadata(parent).map_err(|err| {
        format!(
            "failed to stat parent directory '{}': {err}",
            parent.display()
        )
    })?;
    if parent_meta.file_type().is_symlink() || !parent_meta.is_dir() {
        return Err(format!(
            "refusing symlink or non-directory parent '{}'",
            parent.display()
        ));
    }
    let file_name = path
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .ok_or_else(|| format!("invalid target filename '{}'", path.display()))?;
    let seq = PROOF_WRITE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".{file_name}.tmp.{}.{seq}", std::process::id()));

    let mut tmp_file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp_path)
        .map_err(|err| format!("failed to create temp file '{}': {err}", tmp_path.display()))?;
    let write_res = tmp_file
        .write_all(contents)
        .and_then(|()| tmp_file.sync_all());
    drop(tmp_file);
    if let Err(err) = write_res {
        let _removed = fs::remove_file(&tmp_path);
        return Err(format!(
            "failed to write temp file '{}': {err}",
            tmp_path.display()
        ));
    }
    if let Ok(meta) = fs::symlink_metadata(path)
        && (meta.file_type().is_symlink() || !meta.is_file())
    {
        let _removed = fs::remove_file(&tmp_path);
        return Err(format!(
            "target '{}' became a symlink or non-regular file before rename",
            path.display()
        ));
    }
    if let Err(err) = fs::rename(&tmp_path, path) {
        let _removed = fs::remove_file(&tmp_path);
        return Err(format!(
            "failed to atomically rename '{}' -> '{}': {err}",
            tmp_path.display(),
            path.display()
        ));
    }
    if let Ok(dir) = File::open(parent) {
        let _synced = dir.sync_all();
    }
    Ok(())
}

fn render_verify_dag_human(report: &GenerationPreflightReport) -> String {
    let status = if report.passed { "PASS" } else { "FAIL" };
    let signed_tag = if report.proof_bundle.signature_ed25519.is_some() {
        "signed"
    } else {
        "unsigned"
    };
    let mut lines = Vec::new();
    lines.push(format!(
        "aspen-world verify-dag: {status} (host={}, units={}, fstab_mounts={}, cycles={}, content_blake3={}, bundle_blake3={}, proof={signed_tag})",
        report.host,
        report.dag_report.units_parsed,
        report.dag_report.fstab_mounts_parsed,
        report.dag_report.cycles.len(),
        report.proof_bundle.generation_content_blake3,
        report.proof_bundle.bundle_blake3
    ));
    for err in &report.dag_report.errors {
        lines.push(format!("  [FAIL] dag_error: {err}"));
    }
    for (idx, cycle) in report.dag_report.cycles.iter().enumerate() {
        lines.push(format!(
            "  [FAIL] cycle #{}: {}",
            idx.saturating_add(1),
            cycle.units.join(" -> ")
        ));
        for edge in &cycle.edges {
            lines.push(format!(
                "         {} -> {} ({})",
                edge.from, edge.to, edge.reason
            ));
        }
    }
    for check in &report.checks {
        let tag = if check.passed { "PASS" } else { "FAIL" };
        lines.push(format!("  [{tag}] {}: {}", check.check_id, check.detail));
    }
    lines.join("\n")
}

fn render_vault_plan_human(report: &VaultPlanCliReport) -> String {
    let quorum_summary = match &report.plan.quorum {
        VaultQuorumMode::OddRaftVoterQuorum {
            voters,
            quorum_threshold,
            total_replicas,
        } => format!(
            "odd_raft_voters(voters={voters}, threshold={quorum_threshold}, replicas={total_replicas})"
        ),
        VaultQuorumMode::LocalPlusPeerReplicas {
            total_replicas,
            remote_peers,
        } => format!("local_plus_peer_replicas(replicas={total_replicas}, remote={remote_peers})"),
    };
    let mut lines = Vec::new();
    lines.push(format!(
        "aspen-world vault-plan: host={} lan={} alpn={} port={} quorum={} plan_blake3={}",
        report.plan.local_host,
        report.plan.local_lan_ipv4,
        report.plan.vault_alpn,
        report.plan.vault_iroh_port,
        quorum_summary,
        report.plan.plan_blake3
    ));
    for ep in &report.plan.endpoints {
        lines.push(format!(
            "  [{}] {} ({:?}, voter={}) -> {}",
            ep.priority, ep.host, ep.kind, ep.raft_voter, ep.uri
        ));
    }
    lines.push(format!(
        "  world_delta_requests: {} peer request(s)",
        report.world_delta_requests.len()
    ));
    lines.join("\n")
}

/// Execute `kiln aspen-world` from an iterator of CLI arguments.
#[must_use]
pub fn execute(arguments: impl Iterator<Item = String>) -> AspenWorldCliOutcome {
    let args: Vec<String> = arguments.collect();
    run_from_args(&args)
}

/// Execute `kiln aspen-world` from a slice of CLI arguments.
#[must_use]
pub fn run_from_args(args: &[String]) -> AspenWorldCliOutcome {
    let cmd = match parse_aspen_world_args(args) {
        Ok(parsed) => parsed,
        Err(reason) => {
            return AspenWorldCliOutcome {
                stdout: None,
                stderr: Some(format!("kiln aspen-world: {reason}\n{ASPEN_WORLD_USAGE}")),
                exit_code: EXIT_USAGE,
            };
        }
    };

    match cmd {
        AspenWorldCommand::Help => AspenWorldCliOutcome {
            stdout: Some(ASPEN_WORLD_USAGE.to_owned()),
            stderr: None,
            exit_code: EXIT_SUCCESS,
        },
        AspenWorldCommand::VerifyDag {
            generation_dir,
            output_format,
            write_proof,
            sign_key_file,
            options,
        } => run_verify_dag(
            &generation_dir,
            output_format,
            write_proof.as_deref(),
            sign_key_file.as_deref(),
            &options,
        ),
        AspenWorldCommand::VerifyProof {
            proof_bundle_path,
            trust_mode,
            generation_dir,
            output_format,
        } => run_verify_proof(
            &proof_bundle_path,
            &trust_mode,
            generation_dir.as_deref(),
            output_format,
        ),
        AspenWorldCommand::VaultPlan {
            manifest_path,
            host,
            from_epoch,
            output_format,
        } => run_vault_plan(&manifest_path, &host, &from_epoch, output_format),
    }
}

fn run_verify_dag(
    generation_dir: &Path,
    output_format: OutputFormat,
    write_proof: Option<&Path>,
    sign_key_file: Option<&Path>,
    options: &PreflightOptions,
) -> AspenWorldCliOutcome {
    let mut report = verify_generation_preflight_with_options(generation_dir, options);
    if let Some(key_path) = sign_key_file {
        let signing_key = match load_ed25519_signing_key_file(key_path) {
            Ok(key) => key,
            Err(err) => {
                return AspenWorldCliOutcome {
                    stdout: None,
                    stderr: Some(format!("kiln aspen-world: {err}")),
                    exit_code: EXIT_FAILURE,
                };
            }
        };
        match sign_promotion_proof_bundle(&report.proof_bundle, &signing_key) {
            Ok(signed) => report.proof_bundle = signed,
            Err(err) => {
                return AspenWorldCliOutcome {
                    stdout: None,
                    stderr: Some(format!("kiln aspen-world: {err}")),
                    exit_code: EXIT_FAILURE,
                };
            }
        }
    }

    if let Some(proof_path) = write_proof {
        let serialized = match serde_json::to_string_pretty(&report.proof_bundle) {
            Ok(s) => format!("{s}\n"),
            Err(err) => {
                return AspenWorldCliOutcome {
                    stdout: None,
                    stderr: Some(format!(
                        "kiln aspen-world: failed to serialize proof bundle: {err}"
                    )),
                    exit_code: EXIT_FAILURE,
                };
            }
        };
        if let Err(err) = write_atomic_symlink_safe(proof_path, serialized.as_bytes()) {
            return AspenWorldCliOutcome {
                stdout: None,
                stderr: Some(format!("kiln aspen-world: {err}")),
                exit_code: EXIT_FAILURE,
            };
        }
    }

    let exit_code = if report.passed {
        EXIT_SUCCESS
    } else {
        EXIT_FAILURE
    };
    match output_format {
        OutputFormat::Json => match serde_json::to_string_pretty(&report) {
            Ok(json) => AspenWorldCliOutcome {
                stdout: Some(json),
                stderr: None,
                exit_code,
            },
            Err(err) => AspenWorldCliOutcome {
                stdout: None,
                stderr: Some(format!(
                    "kiln aspen-world: failed to serialize report JSON: {err}"
                )),
                exit_code: EXIT_FAILURE,
            },
        },
        OutputFormat::Human => AspenWorldCliOutcome {
            stdout: Some(render_verify_dag_human(&report)),
            stderr: None,
            exit_code,
        },
    }
}

fn resolve_trusted_signers(
    trusted_keys: &[String],
    fleet_manifest: Option<&Path>,
) -> Result<BTreeSet<String>, String> {
    let mut set = BTreeSet::new();
    for key in trusted_keys {
        let _vk =
            parse_strict_ed25519_public_key_hex(key, "--trusted-key").map_err(|e| e.to_string())?;
        let _ = set.insert(key.clone());
    }
    if let Some(manifest_path) = fleet_manifest {
        let raw = read_declarative_config_utf8_bounded(manifest_path, MAX_FLEET_MANIFEST_BYTES)?;
        let manifest = parse_fleet_manifest_json(&raw).map_err(|err| err.to_string())?;
        for key in &manifest.trusted_authority_keys {
            let _vk = parse_strict_ed25519_public_key_hex(key, "fleet.trusted_authority_keys")
                .map_err(|e| e.to_string())?;
            let _ = set.insert(key.clone());
        }
    }
    if set.is_empty() {
        return Err(
            "no trusted authority keys resolved from --trusted-key / --fleet trusted_authority_keys"
                .to_owned(),
        );
    }
    Ok(set)
}

fn render_verify_proof_error(
    err_msg: String,
    verification_mode: &str,
    output_format: OutputFormat,
) -> AspenWorldCliOutcome {
    match output_format {
        OutputFormat::Json => {
            let verdict = VerifyProofCliVerdict {
                schema: VERIFY_PROOF_CLI_SCHEMA.to_owned(),
                valid: false,
                authenticated: false,
                verification_mode: verification_mode.to_owned(),
                bundle: None,
                error: Some(err_msg.clone()),
            };
            match serde_json::to_string_pretty(&verdict) {
                Ok(json) => AspenWorldCliOutcome {
                    stdout: Some(json),
                    stderr: None,
                    exit_code: EXIT_FAILURE,
                },
                Err(ser_err) => AspenWorldCliOutcome {
                    stdout: None,
                    stderr: Some(format!(
                        "kiln aspen-world: verification failed ({err_msg}); JSON encode error: {ser_err}"
                    )),
                    exit_code: EXIT_FAILURE,
                },
            }
        }
        OutputFormat::Human => AspenWorldCliOutcome {
            stdout: None,
            stderr: Some(format!("aspen-world verify-proof: FAIL ({err_msg})")),
            exit_code: EXIT_FAILURE,
        },
    }
}

fn run_verify_proof(
    proof_bundle_path: &Path,
    trust_mode: &VerifyProofTrustMode,
    generation_dir: Option<&Path>,
    output_format: OutputFormat,
) -> AspenWorldCliOutcome {
    let (bundle, authenticated, verification_mode) = match trust_mode {
        VerifyProofTrustMode::Authenticated {
            trusted_keys,
            fleet_manifest,
        } => {
            let trusted_signers =
                match resolve_trusted_signers(trusted_keys, fleet_manifest.as_deref()) {
                    Ok(set) => set,
                    Err(err) => {
                        return render_verify_proof_error(
                            err,
                            "authenticated_ed25519",
                            output_format,
                        );
                    }
                };
            match load_and_verify_promotion_proof_bundle(proof_bundle_path, &trusted_signers) {
                Ok(b) => (b, true, "authenticated_ed25519"),
                Err(err) => {
                    return render_verify_proof_error(
                        err.to_string(),
                        "authenticated_ed25519",
                        output_format,
                    );
                }
            }
        }
        VerifyProofTrustMode::IntegrityOnlyUnauthenticated => {
            match load_and_verify_promotion_proof_bundle_integrity_only(proof_bundle_path) {
                Ok(b) => (b, false, "integrity_only_unauthenticated"),
                Err(err) => {
                    return render_verify_proof_error(
                        err.to_string(),
                        "integrity_only_unauthenticated",
                        output_format,
                    );
                }
            }
        }
    };

    if let Some(gen_dir) = generation_dir {
        let actual_content = compute_generation_content_blake3(gen_dir);
        if actual_content != bundle.generation_content_blake3 {
            return render_verify_proof_error(
                format!(
                    "generation content BLAKE3 mismatch: bundle commits {}, directory '{}' hashed to {actual_content}",
                    bundle.generation_content_blake3,
                    gen_dir.display()
                ),
                verification_mode,
                output_format,
            );
        }
    }

    match output_format {
        OutputFormat::Json => {
            let verdict = VerifyProofCliVerdict {
                schema: VERIFY_PROOF_CLI_SCHEMA.to_owned(),
                valid: true,
                authenticated,
                verification_mode: verification_mode.to_owned(),
                bundle: Some(bundle),
                error: None,
            };
            match serde_json::to_string_pretty(&verdict) {
                Ok(json) => AspenWorldCliOutcome {
                    stdout: Some(json),
                    stderr: None,
                    exit_code: EXIT_SUCCESS,
                },
                Err(err) => AspenWorldCliOutcome {
                    stdout: None,
                    stderr: Some(format!(
                        "kiln aspen-world: failed to serialize verify-proof JSON: {err}"
                    )),
                    exit_code: EXIT_FAILURE,
                },
            }
        }
        OutputFormat::Human => {
            let label = if authenticated {
                "VERIFIED (AUTHENTICATED)"
            } else {
                "INTEGRITY-ONLY (UNAUTHENTICATED)"
            };
            AspenWorldCliOutcome {
                stdout: Some(format!(
                    "aspen-world verify-proof: {label} (host={}, epoch={}, content_blake3={}, bundle_blake3={})",
                    bundle.host,
                    bundle.epoch,
                    bundle.generation_content_blake3,
                    bundle.bundle_blake3
                )),
                stderr: None,
                exit_code: EXIT_SUCCESS,
            }
        }
    }
}

fn run_vault_plan(
    manifest_path: &Path,
    host: &str,
    from_epoch: &FleetWorldEpoch,
    output_format: OutputFormat,
) -> AspenWorldCliOutcome {
    let raw = match read_declarative_config_utf8_bounded(manifest_path, MAX_FLEET_MANIFEST_BYTES) {
        Ok(text) => text,
        Err(err) => {
            return AspenWorldCliOutcome {
                stdout: None,
                stderr: Some(format!("kiln aspen-world vault-plan: {err}")),
                exit_code: EXIT_FAILURE,
            };
        }
    };
    let manifest = match parse_fleet_manifest_json(&raw) {
        Ok(parsed) => parsed,
        Err(err) => {
            return AspenWorldCliOutcome {
                stdout: None,
                stderr: Some(format!("kiln aspen-world vault-plan: {err}")),
                exit_code: EXIT_FAILURE,
            };
        }
    };
    let plan = match VaultFailoverPlan::from_fleet_manifest(&manifest, host) {
        Ok(p) => p,
        Err(err) => {
            return AspenWorldCliOutcome {
                stdout: None,
                stderr: Some(format!("kiln aspen-world vault-plan: {err}")),
                exit_code: EXIT_FAILURE,
            };
        }
    };
    let world_delta_requests = match plan.build_world_delta_requests(from_epoch) {
        Ok(reqs) => reqs,
        Err(err) => {
            return AspenWorldCliOutcome {
                stdout: None,
                stderr: Some(format!("kiln aspen-world vault-plan: {err}")),
                exit_code: EXIT_FAILURE,
            };
        }
    };

    let report = VaultPlanCliReport {
        schema: VAULT_PLAN_CLI_SCHEMA.to_owned(),
        plan,
        world_delta_requests,
    };

    match output_format {
        OutputFormat::Json => match serde_json::to_string_pretty(&report) {
            Ok(json) => AspenWorldCliOutcome {
                stdout: Some(json),
                stderr: None,
                exit_code: EXIT_SUCCESS,
            },
            Err(err) => AspenWorldCliOutcome {
                stdout: None,
                stderr: Some(format!(
                    "kiln aspen-world vault-plan: failed to serialize JSON: {err}"
                )),
                exit_code: EXIT_FAILURE,
            },
        },
        OutputFormat::Human => AspenWorldCliOutcome {
            stdout: Some(render_vault_plan_human(&report)),
            stderr: None,
            exit_code: EXIT_SUCCESS,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(1);

    struct TempTestDir {
        path: PathBuf,
    }

    impl TempTestDir {
        fn new(label: &str) -> Result<Self, String> {
            let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "kiln-aspen-world-cmd-{label}-{}-{seq}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            Ok(Self { path: dir })
        }
    }

    impl Drop for TempTestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn write_rel(root: &Path, rel: &str, body: &str) -> Result<(), String> {
        let full = root.join(rel);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        fs::write(&full, body).map_err(|e| e.to_string())
    }

    fn mask_unit(root: &Path, unit_name: &str) -> Result<(), String> {
        let dir = root.join("etc/systemd/system");
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let status = std::process::Command::new("ln")
            .args(["-s", "/dev/null"])
            .arg(dir.join(unit_name))
            .status()
            .map_err(|e| e.to_string())?;
        if !status.success() {
            return Err(format!("ln -s /dev/null failed for {unit_name}"));
        }
        Ok(())
    }

    fn seed_valid_generation(root: &Path) -> Result<(), String> {
        write_rel(
            root,
            "etc/fstab",
            "/dev/disk/by-uuid/ABCD-1234 /boot vfat defaults 0 2\n",
        )?;
        write_rel(
            root,
            "etc/systemd/system/apple-silicon-vendorfw.service",
            "[Unit]\n\
             DefaultDependencies=no\n\
             RequiresMountsFor=/boot\n\
             After=local-fs.target systemd-udevd.service\n\
             Before=sysinit.target\n",
        )?;
        write_rel(
            root,
            "etc/systemd/system/onixos-converged.service",
            "[Service]\n\
             ExecStart=/nix/store/0000-kiln/bin/kiln iroh-converge daemon --authority-key 2c851f6e3350a8a3d5279d9043795793a67d6919528971110b97fb6529a1e165\n",
        )?;
        write_rel(
            root,
            "etc/ssh/sshd_config",
            "HostKey /etc/ssh/ssh_host_ed25519_key\n",
        )?;
        write_rel(
            root,
            "etc/onix/boot-bless-policy.json",
            r#"{
  "schema": "onix.boot-bless-policy.v1",
  "host": "britton-mac-pro",
  "watchdog": {
    "runtime_watchdog_sec": "60s",
    "reboot_watchdog_sec": "2min",
    "kexec_watchdog_sec": "2min"
  }
}"#,
        )?;
        mask_unit(root, "nix-gc.service")?;
        mask_unit(root, "nix-gc.timer")?;
        Ok(())
    }

    #[test]
    fn cli_verify_dag_sign_and_authenticated_verify_proof_roundtrip() -> Result<(), String> {
        let tmp = TempTestDir::new("roundtrip")?;
        let gen_dir = tmp.path.join("gen");
        seed_valid_generation(&gen_dir)?;
        let proof_path = tmp.path.join("proof-bundle.json");
        let unsigned_proof_path = tmp.path.join("unsigned-bundle.json");

        // Write a deterministic Ed25519 signing seed file.
        let trusted_seed = [21u8; 32];
        let trusted_pub = iroh::SecretKey::from_bytes(&trusted_seed)
            .public()
            .to_string();
        let untrusted_pub = iroh::SecretKey::from_bytes(&[99u8; 32])
            .public()
            .to_string();
        let key_path = tmp.path.join("authority.key");
        fs::write(&key_path, trusted_seed).map_err(|e| e.to_string())?;

        // Emit signed proof bundle.
        let dag_out = run_from_args(&[
            "verify-dag".to_owned(),
            gen_dir.display().to_string(),
            "--json".to_owned(),
            "--epoch".to_owned(),
            "11".to_owned(),
            "--sign-key-file".to_owned(),
            key_path.display().to_string(),
            "--write-proof".to_owned(),
            proof_path.display().to_string(),
        ]);
        assert_eq!(dag_out.exit_code, EXIT_SUCCESS, "{dag_out:?}");
        let stdout = dag_out
            .stdout
            .ok_or_else(|| "missing stdout JSON".to_owned())?;
        let parsed: GenerationPreflightReport =
            serde_json::from_str(&stdout).map_err(|e| e.to_string())?;
        assert!(parsed.passed);
        assert_eq!(parsed.proof_bundle.epoch, 11);
        assert!(parsed.proof_bundle.signature_ed25519.is_some());

        // Missing --trusted-key / --fleet fails with EXIT_USAGE.
        let no_trust =
            run_from_args(&["verify-proof".to_owned(), proof_path.display().to_string()]);
        assert_eq!(no_trust.exit_code, EXIT_USAGE);

        // Wrong trusted key fails closed.
        let wrong_key = run_from_args(&[
            "verify-proof".to_owned(),
            proof_path.display().to_string(),
            "--trusted-key".to_owned(),
            untrusted_pub,
            "--json".to_owned(),
        ]);
        assert_eq!(wrong_key.exit_code, EXIT_FAILURE);

        // Trusted key + matching --generation-dir passes and reports authenticated=true.
        let verify_out = run_from_args(&[
            "verify-proof".to_owned(),
            proof_path.display().to_string(),
            "--trusted-key".to_owned(),
            trusted_pub.clone(),
            "--generation-dir".to_owned(),
            gen_dir.display().to_string(),
            "--json".to_owned(),
        ]);
        assert_eq!(verify_out.exit_code, EXIT_SUCCESS, "{verify_out:?}");
        let verify_stdout = verify_out
            .stdout
            .ok_or_else(|| "missing verify-proof JSON".to_owned())?;
        let verdict: VerifyProofCliVerdict =
            serde_json::from_str(&verify_stdout).map_err(|e| e.to_string())?;
        assert!(verdict.valid);
        assert!(verdict.authenticated);
        assert_eq!(verdict.verification_mode, "authenticated_ed25519");
        assert_eq!(verdict.bundle, Some(parsed.proof_bundle));

        // Unsigned proof fails under --trusted-key, and is labeled INTEGRITY-ONLY under explicit opt-in.
        let _unsigned_dag = run_from_args(&[
            "verify-dag".to_owned(),
            gen_dir.display().to_string(),
            "--write-proof".to_owned(),
            unsigned_proof_path.display().to_string(),
        ]);
        let unsigned_rejected = run_from_args(&[
            "verify-proof".to_owned(),
            unsigned_proof_path.display().to_string(),
            "--trusted-key".to_owned(),
            trusted_pub.clone(),
        ]);
        assert_eq!(unsigned_rejected.exit_code, EXIT_FAILURE);

        let integrity_only_human = run_from_args(&[
            "verify-proof".to_owned(),
            unsigned_proof_path.display().to_string(),
            "--allow-unsigned-integrity-only".to_owned(),
        ]);
        assert_eq!(integrity_only_human.exit_code, EXIT_SUCCESS);
        assert!(
            integrity_only_human
                .stdout
                .unwrap_or_default()
                .contains("INTEGRITY-ONLY (UNAUTHENTICATED)")
        );

        // Tampering with the generation directory fails --generation-dir content binding!
        write_rel(
            &gen_dir,
            "etc/systemd/system/mutated.service",
            "[Unit]\nDescription=tamper\n",
        )?;
        let content_mismatch = run_from_args(&[
            "verify-proof".to_owned(),
            proof_path.display().to_string(),
            "--trusted-key".to_owned(),
            trusted_pub.clone(),
            "--generation-dir".to_owned(),
            gen_dir.display().to_string(),
        ]);
        assert_eq!(content_mismatch.exit_code, EXIT_FAILURE);

        // Tampering the proof file on disk fails closed.
        let tampered_raw = fs::read_to_string(&proof_path)
            .map_err(|e| e.to_string())?
            .replace("\"epoch\": 11", "\"epoch\": 12");
        fs::write(&proof_path, tampered_raw).map_err(|e| e.to_string())?;
        let tampered_out = run_from_args(&[
            "verify-proof".to_owned(),
            proof_path.display().to_string(),
            "--trusted-key".to_owned(),
            trusted_pub,
        ]);
        assert_eq!(tampered_out.exit_code, EXIT_FAILURE);
        Ok(())
    }

    #[test]
    fn cli_verify_dag_exits_nonzero_on_deadlock_or_preflight_trap() -> Result<(), String> {
        let tmp = TempTestDir::new("deadlock")?;
        let gen_dir = tmp.path.join("gen");
        seed_valid_generation(&gen_dir)?;
        write_rel(
            &gen_dir,
            "etc/systemd/system/apple-silicon-vendorfw.service",
            "[Unit]\n\
             DefaultDependencies=no\n\
             Before=systemd-udevd.service\n\
             RequiresMountsFor=/boot\n",
        )?;

        let out = run_from_args(&[
            "verify-dag".to_owned(),
            gen_dir.display().to_string(),
            "--json".to_owned(),
        ]);
        assert_eq!(out.exit_code, EXIT_FAILURE);
        let stdout = out
            .stdout
            .ok_or_else(|| "expected JSON stdout".to_owned())?;
        let report: GenerationPreflightReport =
            serde_json::from_str(&stdout).map_err(|e| e.to_string())?;
        assert!(!report.passed);
        assert!(!report.dag_report.passed);
        assert_eq!(report.dag_report.cycles.len(), 1);
        Ok(())
    }

    #[test]
    fn cli_vault_plan_renders_5_node_plan_and_rejects_cgnat() -> Result<(), String> {
        let tmp = TempTestDir::new("vault-plan")?;
        let manifest_path = tmp.path.join("iroh-fleet.json");
        let k1 = iroh::SecretKey::from_bytes(&[1u8; 32]).public().to_string();
        let k2 = iroh::SecretKey::from_bytes(&[2u8; 32]).public().to_string();
        let k3 = iroh::SecretKey::from_bytes(&[3u8; 32]).public().to_string();
        let k4 = iroh::SecretKey::from_bytes(&[4u8; 32]).public().to_string();
        let k5 = iroh::SecretKey::from_bytes(&[5u8; 32]).public().to_string();
        let manifest_json = format!(
            r#"{{
  "schema": "onix.iroh-fleet.v1",
  "host": "britton-mac-pro",
  "alpns": [
    {{ "alpn": "/onix/vault/1", "udp_port": 8444, "service": "aspen-vault" }}
  ],
  "peers": [
    {{ "host": "britton-desktop", "lan_ipv4": "192.168.1.252", "kiln_endpoint_id": "{k1}", "raft_voter": true }},
    {{ "host": "aspen1", "lan_ipv4": "192.168.1.239", "kiln_endpoint_id": "{k2}", "raft_voter": true }},
    {{ "host": "aspen3", "lan_ipv4": "192.168.1.132", "kiln_endpoint_id": "{k3}", "raft_voter": true }},
    {{ "host": "aspen2", "lan_ipv4": "192.168.1.130", "kiln_endpoint_id": "{k4}", "raft_voter": false }},
    {{ "host": "britton-mac-pro", "lan_ipv4": "192.168.1.52", "kiln_endpoint_id": "{k5}", "raft_voter": false }}
  ]
}}"#
        );
        fs::write(&manifest_path, &manifest_json).map_err(|e| e.to_string())?;

        let out = run_from_args(&[
            "vault-plan".to_owned(),
            "--manifest".to_owned(),
            manifest_path.display().to_string(),
            "--host".to_owned(),
            "britton-mac-pro".to_owned(),
            "--json".to_owned(),
        ]);
        assert_eq!(out.exit_code, EXIT_SUCCESS, "{out:?}");
        let stdout = out.stdout.ok_or_else(|| "missing JSON stdout".to_owned())?;
        let parsed: VaultPlanCliReport =
            serde_json::from_str(&stdout).map_err(|e| e.to_string())?;
        assert_eq!(parsed.schema, VAULT_PLAN_CLI_SCHEMA);
        assert_eq!(parsed.plan.endpoints.len(), 5);
        assert_eq!(parsed.world_delta_requests.len(), 4);

        // CGNAT address in manifest must exit non-zero.
        let bad_manifest_path = tmp.path.join("bad-cgnat.json");
        fs::write(
            &bad_manifest_path,
            manifest_json.replace("192.168.1.239", "100.100.103.95"),
        )
        .map_err(|e| e.to_string())?;
        let bad_out = run_from_args(&[
            "vault-plan".to_owned(),
            "--manifest".to_owned(),
            bad_manifest_path.display().to_string(),
            "--host".to_owned(),
            "britton-mac-pro".to_owned(),
        ]);
        assert_eq!(bad_out.exit_code, EXIT_FAILURE);
        let stderr = bad_out.stderr.unwrap_or_default();
        assert!(stderr.contains("100.64.0.0/10"), "stderr={stderr}");
        Ok(())
    }
}
