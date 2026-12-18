//! Zero-SSH Iroh fleet convergence dry-run/planner and live telemetry inspection
//! helpers (`iroh_converge`).
//!
//! Parses `/etc/kiln/iroh-fleet.json`, evaluates authority-signed desired generations
//! against host live telemetry via [`kiln_adapter_iroh::plan_host_convergence`] and
//! [`kiln_adapter_iroh::evaluate_disk_health`], and renders deterministic JSON reports.

use std::collections::BTreeSet;
use std::fmt;
use std::fs;
use std::path::Path;

use kiln_adapter_iroh::{
    ConvergenceAction, DEFAULT_MIN_FREE_BYTES, DesiredHostGeneration, DiskHealthReport,
    DiskHealthStatus, FleetStateError, LiveHostTelemetry, SignedEnvelope, current_unix_ms,
    evaluate_disk_health, parse_ed25519_public_key_hex, plan_host_convergence,
};
use serde::{Deserialize, Serialize};

/// Canonical default path for the host's Iroh fleet configuration manifest.
pub const DEFAULT_IROH_FLEET_CONFIG_PATH: &str = "/etc/kiln/iroh-fleet.json";
/// Expected schema version inside `/etc/kiln/iroh-fleet.json`.
pub const IROH_FLEET_CONFIG_SCHEMA: &str = "onix.iroh-fleet.v1";
/// Schema identifier for rendered JSON convergence plans.
pub const IROH_CONVERGE_REPORT_SCHEMA: &str = "kiln.iroh-converge-plan.v1";
/// Schema identifier for rendered fleet-wide disk headroom summaries.
pub const IROH_FLEET_DISK_SUMMARY_SCHEMA: &str = "kiln.iroh-fleet-disk-summary.v1";

const MAX_FLEET_CONFIG_BYTES: usize = 256 * 1024;
const MAX_FLEET_PEERS: usize = 256;
const MAX_HOST_BYTES: usize = 128;

const HELP_TEXT: &str = "\
usage: kiln iroh-converge <subcommand> [options]

Inspect Iroh fleet convergence plans and pre-ENOSPC disk headroom reports.

subcommands:
  plan --desired <file> --live <file> [--fleet <path>] [--raft-quorum-ok true|false]
       [--earlier-waves-converged true|false] [--now-ms <u64>]
  inspect-disk --live <file> [--min-free-bytes <u64>]
  -h, --help";

/// Fail-closed error type for Iroh fleet config parsing and convergence planning.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum IrohConvergeError {
    Io { path: String, detail: String },
    InputTooLarge { len: usize, max: usize },
    InvalidJson { context: String, detail: String },
    InvalidConfig { reason: String },
    FleetState(FleetStateError),
    InvalidArgs { reason: String },
}

impl fmt::Display for IrohConvergeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, detail } => write!(f, "I/O error reading '{path}': {detail}"),
            Self::InputTooLarge { len, max } => {
                write!(f, "input length {len} exceeds maximum {max} bytes")
            }
            Self::InvalidJson { context, detail } => {
                write!(f, "invalid JSON in {context}: {detail}")
            }
            Self::InvalidConfig { reason } => write!(f, "invalid iroh-fleet.json: {reason}"),
            Self::FleetState(err) => write!(f, "{err}"),
            Self::InvalidArgs { reason } => write!(f, "invalid arguments: {reason}"),
        }
    }
}

impl std::error::Error for IrohConvergeError {}

impl From<FleetStateError> for IrohConvergeError {
    fn from(err: FleetStateError) -> Self {
        Self::FleetState(err)
    }
}

/// One fleet peer descriptor inside `/etc/kiln/iroh-fleet.json`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IrohFleetPeerConfig {
    pub host: String,
    pub endpoint_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lan_address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iroh_port: Option<u16>,
    #[serde(default)]
    pub has_kvm: bool,
    #[serde(default)]
    pub raft_voter: bool,
    #[serde(default)]
    pub rollout_wave: u32,
}

/// Host-local fleet membership and authority configuration (`/etc/kiln/iroh-fleet.json`).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IrohFleetConfig {
    pub schema: String,
    pub self_host: String,
    pub self_endpoint_id: String,
    pub trusted_authority_keys: Vec<String>,
    #[serde(default = "default_min_free_bytes")]
    pub min_free_bytes: u64,
    #[serde(default)]
    pub peers: Vec<IrohFleetPeerConfig>,
}

fn default_min_free_bytes() -> u64 {
    DEFAULT_MIN_FREE_BYTES
}

impl IrohFleetConfig {
    /// Return the deduplicated trusted authority key set for convergence verification.
    #[must_use]
    pub fn trusted_authority_set(&self) -> BTreeSet<String> {
        self.trusted_authority_keys.iter().cloned().collect()
    }

    /// Fail-closed validation of schema, endpoint IDs, authority keys, and peer uniqueness.
    ///
    /// # Errors
    /// Returns [`IrohConvergeError::InvalidConfig`] on any invalid field.
    pub fn validate(&self) -> Result<(), IrohConvergeError> {
        if self.schema != IROH_FLEET_CONFIG_SCHEMA {
            return Err(IrohConvergeError::InvalidConfig {
                reason: format!(
                    "schema '{}' does not match expected '{IROH_FLEET_CONFIG_SCHEMA}'",
                    self.schema
                ),
            });
        }
        validate_host_identifier(&self.self_host, "self_host")?;
        let _ = parse_ed25519_public_key_hex(&self.self_endpoint_id, "self_endpoint_id")?;

        if self.trusted_authority_keys.is_empty() {
            return Err(IrohConvergeError::InvalidConfig {
                reason: "trusted_authority_keys must not be empty".to_owned(),
            });
        }
        for key in &self.trusted_authority_keys {
            let _ = parse_ed25519_public_key_hex(key, "trusted_authority_keys")?;
        }

        if self.peers.len() > MAX_FLEET_PEERS {
            return Err(IrohConvergeError::InvalidConfig {
                reason: format!(
                    "peer count {} exceeds maximum {MAX_FLEET_PEERS}",
                    self.peers.len()
                ),
            });
        }

        let mut seen_endpoints = BTreeSet::new();
        for peer in &self.peers {
            validate_host_identifier(&peer.host, "peer.host")?;
            let _ = parse_ed25519_public_key_hex(&peer.endpoint_id, "peer.endpoint_id")?;
            if !seen_endpoints.insert(peer.endpoint_id.as_str()) {
                return Err(IrohConvergeError::InvalidConfig {
                    reason: format!("duplicate peer endpoint_id '{}'", peer.endpoint_id),
                });
            }
        }
        Ok(())
    }
}

fn validate_host_identifier(host: &str, field: &str) -> Result<(), IrohConvergeError> {
    if host.is_empty()
        || host.len() > MAX_HOST_BYTES
        || !host
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' | b'-' | b'.' | b'_'))
    {
        return Err(IrohConvergeError::InvalidConfig {
            reason: format!("field '{field}' is empty, oversized, or contains unsafe characters"),
        });
    }
    Ok(())
}

/// Parse and validate `/etc/kiln/iroh-fleet.json` content fail-closed.
///
/// # Errors
/// Returns [`IrohConvergeError`] if oversized, malformed JSON, or invalid config.
pub fn parse_iroh_fleet_config(raw: &str) -> Result<IrohFleetConfig, IrohConvergeError> {
    if raw.len() > MAX_FLEET_CONFIG_BYTES {
        return Err(IrohConvergeError::InputTooLarge {
            len: raw.len(),
            max: MAX_FLEET_CONFIG_BYTES,
        });
    }
    let config: IrohFleetConfig =
        serde_json::from_str(raw).map_err(|err| IrohConvergeError::InvalidJson {
            context: "iroh-fleet.json".to_owned(),
            detail: err.to_string(),
        })?;
    config.validate()?;
    Ok(config)
}

/// Load and validate `/etc/kiln/iroh-fleet.json` from disk.
///
/// # Errors
/// Returns [`IrohConvergeError`] on I/O or validation failure.
pub fn load_iroh_fleet_config(path: &Path) -> Result<IrohFleetConfig, IrohConvergeError> {
    let raw = read_bounded_utf8(path)?;
    parse_iroh_fleet_config(&raw)
}

/// Pure inputs for evaluating a zero-SSH convergence dry-run/plan report.
#[derive(Clone, Debug)]
pub struct IrohConvergePlanInput<'a> {
    pub fleet: &'a IrohFleetConfig,
    pub desired: &'a SignedEnvelope<DesiredHostGeneration>,
    pub live: &'a LiveHostTelemetry,
    pub raft_quorum_ok: bool,
    pub earlier_waves_converged: bool,
    pub now_ms: u64,
}

/// Structured JSON convergence dry-run/plan & live telemetry inspection report.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct IrohConvergePlanReport {
    pub schema: String,
    pub host: String,
    pub endpoint_id: String,
    pub evaluated_at_ms: u64,
    pub desired_config_rev: String,
    pub desired_rollout_wave: u32,
    pub live_gen_blake3: String,
    pub disk_health: DiskHealthReport,
    pub failed_units: Vec<String>,
    pub raft_commit_index: Option<u64>,
    pub action: ConvergenceAction,
}

/// Per-host entry in [`FleetDiskHealthSummary`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct HostDiskHealthEntry {
    pub host: String,
    pub endpoint_id: String,
    pub reported_ms: u64,
    pub disk_health: DiskHealthReport,
}

/// Fleet-wide pre-ENOSPC disk headroom summary across observed host telemetry.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FleetDiskHealthSummary {
    pub schema: String,
    pub min_free_bytes: u64,
    pub healthy_hosts: usize,
    pub warning_hosts: usize,
    pub critical_hosts: usize,
    pub any_convergence_blocked: bool,
    pub hosts: Vec<HostDiskHealthEntry>,
}

/// Pure FCIS evaluation of a host's convergence plan and disk headroom report.
///
/// # Errors
/// Returns [`IrohConvergeError`] if config, signature, expiry, or endpoint checks fail.
pub fn evaluate_convergence_plan(
    input: &IrohConvergePlanInput<'_>,
) -> Result<IrohConvergePlanReport, IrohConvergeError> {
    input.fleet.validate()?;
    let trusted = input.fleet.trusted_authority_set();
    let action = plan_host_convergence(
        &input.fleet.self_endpoint_id,
        &trusted,
        input.desired,
        input.live,
        input.raft_quorum_ok,
        input.earlier_waves_converged,
        input.now_ms,
        input.fleet.min_free_bytes,
    )?;

    let disk_health = evaluate_disk_health(
        input.live.disk_free_bytes,
        input.live.disk_total_bytes,
        input.fleet.min_free_bytes,
    );

    Ok(IrohConvergePlanReport {
        schema: IROH_CONVERGE_REPORT_SCHEMA.to_owned(),
        host: input.fleet.self_host.clone(),
        endpoint_id: input.fleet.self_endpoint_id.clone(),
        evaluated_at_ms: input.now_ms,
        desired_config_rev: input.desired.payload.config_rev.clone(),
        desired_rollout_wave: input.desired.payload.rollout_wave,
        live_gen_blake3: input.live.current_gen_blake3.clone(),
        disk_health,
        failed_units: input.live.failed_units.clone(),
        raft_commit_index: input.live.raft_commit_index,
        action,
    })
}

/// Pure fleet-wide disk headroom summary across a slice of host telemetry records.
#[must_use]
pub fn evaluate_fleet_disk_report(
    telemetry: &[LiveHostTelemetry],
    min_free_bytes: u64,
) -> FleetDiskHealthSummary {
    let mut healthy_hosts = 0usize;
    let mut warning_hosts = 0usize;
    let mut critical_hosts = 0usize;
    let mut hosts = Vec::with_capacity(telemetry.len());

    for item in telemetry {
        let report =
            evaluate_disk_health(item.disk_free_bytes, item.disk_total_bytes, min_free_bytes);
        match report.status {
            DiskHealthStatus::Healthy => {
                healthy_hosts = healthy_hosts.saturating_add(1);
            }
            DiskHealthStatus::Warning => {
                warning_hosts = warning_hosts.saturating_add(1);
            }
            DiskHealthStatus::CriticalEnospcRisk => {
                critical_hosts = critical_hosts.saturating_add(1);
            }
        }
        hosts.push(HostDiskHealthEntry {
            host: item.host.clone(),
            endpoint_id: item.endpoint_id.clone(),
            reported_ms: item.reported_ms,
            disk_health: report,
        });
    }

    hosts.sort_by(|a, b| a.host.cmp(&b.host).then(a.endpoint_id.cmp(&b.endpoint_id)));

    FleetDiskHealthSummary {
        schema: IROH_FLEET_DISK_SUMMARY_SCHEMA.to_owned(),
        min_free_bytes,
        healthy_hosts,
        warning_hosts,
        critical_hosts,
        any_convergence_blocked: critical_hosts > 0,
        hosts,
    }
}

/// Render an [`IrohConvergePlanReport`] as pretty-printed JSON.
///
/// # Errors
/// Returns [`IrohConvergeError::InvalidJson`] if serialization fails.
pub fn render_convergence_plan_json(
    report: &IrohConvergePlanReport,
) -> Result<String, IrohConvergeError> {
    serde_json::to_string_pretty(report).map_err(|err| IrohConvergeError::InvalidJson {
        context: "convergence plan report".to_owned(),
        detail: err.to_string(),
    })
}

/// Execute the `iroh-converge` CLI subcommand and return rendered output.
///
/// # Errors
/// Returns [`IrohConvergeError`] on invalid arguments, I/O errors, or fail-closed
/// signature/config/validation rejections.
pub fn run_from_args(args: &[String]) -> Result<String, IrohConvergeError> {
    let Some(first) = args.first() else {
        return Ok(HELP_TEXT.to_owned());
    };
    let rest = args.get(1..).unwrap_or(&[]);

    match first.as_str() {
        "-h" | "--help" | "help" => Ok(HELP_TEXT.to_owned()),
        "plan" => run_plan_subcommand(rest),
        "inspect-disk" => run_inspect_disk_subcommand(rest),
        other => Err(IrohConvergeError::InvalidArgs {
            reason: format!("unknown subcommand '{other}'"),
        }),
    }
}

fn run_plan_subcommand(args: &[String]) -> Result<String, IrohConvergeError> {
    let mut fleet_path = DEFAULT_IROH_FLEET_CONFIG_PATH.to_owned();
    let mut desired_path: Option<String> = None;
    let mut live_path: Option<String> = None;
    let mut raft_quorum_ok = true;
    let mut earlier_waves_converged = true;
    let mut now_ms: Option<u64> = None;

    let mut idx = 0usize;
    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "-h" | "--help" => return Ok(HELP_TEXT.to_owned()),
            "--fleet" => {
                fleet_path = next_arg(args, &mut idx, "--fleet")?;
            }
            "--desired" => {
                desired_path = Some(next_arg(args, &mut idx, "--desired")?);
            }
            "--live" => {
                live_path = Some(next_arg(args, &mut idx, "--live")?);
            }
            "--raft-quorum-ok" => {
                let raw = next_arg(args, &mut idx, "--raft-quorum-ok")?;
                raft_quorum_ok = parse_bool_flag("--raft-quorum-ok", &raw)?;
            }
            "--earlier-waves-converged" => {
                let raw = next_arg(args, &mut idx, "--earlier-waves-converged")?;
                earlier_waves_converged = parse_bool_flag("--earlier-waves-converged", &raw)?;
            }
            "--now-ms" => {
                let raw = next_arg(args, &mut idx, "--now-ms")?;
                now_ms = Some(
                    raw.parse::<u64>()
                        .map_err(|_| IrohConvergeError::InvalidArgs {
                            reason: format!("--now-ms expects an unsigned integer, got '{raw}'"),
                        })?,
                );
            }
            other => {
                return Err(IrohConvergeError::InvalidArgs {
                    reason: format!("unexpected argument '{other}'"),
                });
            }
        }
        idx = idx.saturating_add(1);
    }

    let desired_file = desired_path.ok_or_else(|| IrohConvergeError::InvalidArgs {
        reason: "missing required --desired <file>".to_owned(),
    })?;
    let live_file = live_path.ok_or_else(|| IrohConvergeError::InvalidArgs {
        reason: "missing required --live <file>".to_owned(),
    })?;

    let fleet = load_iroh_fleet_config(Path::new(&fleet_path))?;
    let desired_raw = read_bounded_utf8(Path::new(&desired_file))?;
    let desired: SignedEnvelope<DesiredHostGeneration> = serde_json::from_str(&desired_raw)
        .map_err(|err| IrohConvergeError::InvalidJson {
            context: desired_file,
            detail: err.to_string(),
        })?;
    let live_raw = read_bounded_utf8(Path::new(&live_file))?;
    let live: LiveHostTelemetry =
        serde_json::from_str(&live_raw).map_err(|err| IrohConvergeError::InvalidJson {
            context: live_file,
            detail: err.to_string(),
        })?;

    let report = evaluate_convergence_plan(&IrohConvergePlanInput {
        fleet: &fleet,
        desired: &desired,
        live: &live,
        raft_quorum_ok,
        earlier_waves_converged,
        now_ms: now_ms.unwrap_or_else(current_unix_ms),
    })?;
    render_convergence_plan_json(&report)
}

fn run_inspect_disk_subcommand(args: &[String]) -> Result<String, IrohConvergeError> {
    let mut live_path: Option<String> = None;
    let mut min_free_bytes = DEFAULT_MIN_FREE_BYTES;

    let mut idx = 0usize;
    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "-h" | "--help" => return Ok(HELP_TEXT.to_owned()),
            "--live" => {
                live_path = Some(next_arg(args, &mut idx, "--live")?);
            }
            "--min-free-bytes" => {
                let raw = next_arg(args, &mut idx, "--min-free-bytes")?;
                min_free_bytes =
                    raw.parse::<u64>()
                        .map_err(|_| IrohConvergeError::InvalidArgs {
                            reason: format!(
                                "--min-free-bytes expects an unsigned integer, got '{raw}'"
                            ),
                        })?;
            }
            other => {
                return Err(IrohConvergeError::InvalidArgs {
                    reason: format!("unexpected argument '{other}'"),
                });
            }
        }
        idx = idx.saturating_add(1);
    }

    let live_file = live_path.ok_or_else(|| IrohConvergeError::InvalidArgs {
        reason: "missing required --live <file>".to_owned(),
    })?;
    let live_raw = read_bounded_utf8(Path::new(&live_file))?;
    let live: LiveHostTelemetry =
        serde_json::from_str(&live_raw).map_err(|err| IrohConvergeError::InvalidJson {
            context: live_file,
            detail: err.to_string(),
        })?;
    live.validate()?;

    let report = evaluate_disk_health(live.disk_free_bytes, live.disk_total_bytes, min_free_bytes);
    serde_json::to_string_pretty(&report).map_err(|err| IrohConvergeError::InvalidJson {
        context: "disk health report".to_owned(),
        detail: err.to_string(),
    })
}

fn next_arg(args: &[String], idx: &mut usize, flag: &str) -> Result<String, IrohConvergeError> {
    *idx = idx.saturating_add(1);
    args.get(*idx)
        .cloned()
        .ok_or_else(|| IrohConvergeError::InvalidArgs {
            reason: format!("flag '{flag}' requires a value"),
        })
}

fn parse_bool_flag(flag: &str, raw: &str) -> Result<bool, IrohConvergeError> {
    match raw {
        "true" => Ok(true),
        "false" => Ok(false),
        other => Err(IrohConvergeError::InvalidArgs {
            reason: format!("flag '{flag}' expects 'true' or 'false', got '{other}'"),
        }),
    }
}

fn read_bounded_utf8(path: &Path) -> Result<String, IrohConvergeError> {
    let bytes = fs::read(path).map_err(|err| IrohConvergeError::Io {
        path: path.display().to_string(),
        detail: err.to_string(),
    })?;
    if bytes.len() > MAX_FLEET_CONFIG_BYTES {
        return Err(IrohConvergeError::InputTooLarge {
            len: bytes.len(),
            max: MAX_FLEET_CONFIG_BYTES,
        });
    }
    String::from_utf8(bytes).map_err(|err| IrohConvergeError::InvalidJson {
        context: path.display().to_string(),
        detail: format!("non-UTF-8 content: {err}"),
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use kiln_adapter_iroh::{
        ConvergenceBlockReason, ConvergenceDeferReason, DESIRED_HOST_GENERATION_SCHEMA,
        LIVE_HOST_TELEMETRY_SCHEMA, ed25519_public_key_hex_from_seed,
        sign_desired_generation_from_seed,
    };

    use super::*;

    const CURRENT_GEN: &str =
        "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-nixos-system-aspen1-25.05";
    const TARGET_GEN: &str =
        "/nix/store/zyxwvsqrpnmlkjihgfdcba9876543210-nixos-system-aspen1-25.05";

    fn hash_of(label: &str) -> String {
        blake3::hash(label.as_bytes()).to_hex().to_string()
    }

    fn sample_fleet_json(self_id: &str, authority_id: &str, peer_id: &str) -> String {
        serde_json::json!({
            "schema": IROH_FLEET_CONFIG_SCHEMA,
            "self_host": "aspen1",
            "self_endpoint_id": self_id,
            "trusted_authority_keys": [authority_id],
            "min_free_bytes": DEFAULT_MIN_FREE_BYTES,
            "peers": [
                {
                    "host": "britton-desktop",
                    "endpoint_id": peer_id,
                    "lan_address": "192.168.1.252",
                    "iroh_port": 9421,
                    "has_kvm": true,
                    "raft_voter": true,
                    "rollout_wave": 0
                }
            ]
        })
        .to_string()
    }

    fn sample_live(
        self_id: &str,
        gen_blake3: String,
        disk_free_bytes: u64,
        disk_total_bytes: u64,
    ) -> LiveHostTelemetry {
        let mut running = BTreeMap::new();
        running.insert("kiln-fleet".to_owned(), hash_of("kiln-fleet-bin"));
        LiveHostTelemetry {
            schema: LIVE_HOST_TELEMETRY_SCHEMA.to_owned(),
            host: "aspen1".to_owned(),
            endpoint_id: self_id.to_owned(),
            current_gen_store_path: CURRENT_GEN.to_owned(),
            current_gen_blake3: gen_blake3,
            running_pid_exe_hashes: running,
            disk_free_bytes,
            disk_total_bytes,
            failed_units: Vec::new(),
            raft_commit_index: Some(128),
            reported_ms: 1_700_000_000_000,
        }
    }

    #[test]
    fn parse_iroh_fleet_config_validates_schema_authorities_and_duplicate_peers()
    -> Result<(), IrohConvergeError> {
        let self_id = ed25519_public_key_hex_from_seed(&[1u8; 32]);
        let auth_id = ed25519_public_key_hex_from_seed(&[2u8; 32]);
        let peer_id = ed25519_public_key_hex_from_seed(&[3u8; 32]);

        let valid_raw = sample_fleet_json(&self_id, &auth_id, &peer_id);
        let parsed = parse_iroh_fleet_config(&valid_raw)?;
        assert_eq!(parsed.self_host, "aspen1");
        assert_eq!(parsed.peers.len(), 1);

        let bad_schema = serde_json::json!({
            "schema": "wrong.schema.v0",
            "self_host": "aspen1",
            "self_endpoint_id": self_id,
            "trusted_authority_keys": [auth_id],
            "peers": []
        })
        .to_string();
        assert!(matches!(
            parse_iroh_fleet_config(&bad_schema),
            Err(IrohConvergeError::InvalidConfig { .. })
        ));

        let empty_auth = serde_json::json!({
            "schema": IROH_FLEET_CONFIG_SCHEMA,
            "self_host": "aspen1",
            "self_endpoint_id": self_id,
            "trusted_authority_keys": [],
            "peers": []
        })
        .to_string();
        assert!(matches!(
            parse_iroh_fleet_config(&empty_auth),
            Err(IrohConvergeError::InvalidConfig { .. })
        ));

        let dup_peers = serde_json::json!({
            "schema": IROH_FLEET_CONFIG_SCHEMA,
            "self_host": "aspen1",
            "self_endpoint_id": self_id,
            "trusted_authority_keys": [auth_id],
            "peers": [
                { "host": "p1", "endpoint_id": peer_id },
                { "host": "p2", "endpoint_id": peer_id }
            ]
        })
        .to_string();
        assert!(matches!(
            parse_iroh_fleet_config(&dup_peers),
            Err(IrohConvergeError::InvalidConfig { .. })
        ));

        Ok(())
    }

    #[test]
    fn evaluate_convergence_plan_and_fleet_disk_summary_render_json()
    -> Result<(), IrohConvergeError> {
        let self_id = ed25519_public_key_hex_from_seed(&[10u8; 32]);
        let auth_seed = [20u8; 32];
        let auth_id = ed25519_public_key_hex_from_seed(&auth_seed);
        let peer_id = ed25519_public_key_hex_from_seed(&[30u8; 32]);

        let fleet = parse_iroh_fleet_config(&sample_fleet_json(&self_id, &auth_id, &peer_id))?;
        let now = 1_700_000_010_000u64;
        let desired = sign_desired_generation_from_seed(
            DesiredHostGeneration {
                schema: DESIRED_HOST_GENERATION_SCHEMA.to_owned(),
                host: "aspen1".to_owned(),
                endpoint_id: self_id.clone(),
                config_rev: "main-20261218".to_owned(),
                generation_store_path: TARGET_GEN.to_owned(),
                generation_blake3: hash_of("target-gen"),
                receipt_blake3: hash_of("target-receipt"),
                rollout_wave: 1,
                issued_ms: now - 5_000,
                expires_ms: now + 60_000,
            },
            &auth_seed,
        )?;

        let gib = DEFAULT_MIN_FREE_BYTES;

        // Healthy -> Converge.
        let live_ok = sample_live(&self_id, hash_of("old-gen"), 40 * gib, 100 * gib);
        let report_ok = evaluate_convergence_plan(&IrohConvergePlanInput {
            fleet: &fleet,
            desired: &desired,
            live: &live_ok,
            raft_quorum_ok: true,
            earlier_waves_converged: true,
            now_ms: now,
        })?;
        assert!(matches!(
            report_ok.action,
            ConvergenceAction::Converge { .. }
        ));
        assert_eq!(report_ok.disk_health.status, DiskHealthStatus::Healthy);
        let rendered = render_convergence_plan_json(&report_ok)?;
        assert!(rendered.contains(IROH_CONVERGE_REPORT_SCHEMA));

        // 92% disk usage -> Blocked (CriticalEnospcRisk).
        let live_full = sample_live(&self_id, hash_of("old-gen"), 8 * gib, 100 * gib);
        let report_blocked = evaluate_convergence_plan(&IrohConvergePlanInput {
            fleet: &fleet,
            desired: &desired,
            live: &live_full,
            raft_quorum_ok: true,
            earlier_waves_converged: true,
            now_ms: now,
        })?;
        assert!(matches!(
            report_blocked.action,
            ConvergenceAction::Blocked {
                reason: ConvergenceBlockReason::DiskHeadroomInsufficient { used_pct: 92, .. }
            }
        ));
        assert_eq!(
            report_blocked.disk_health.status,
            DiskHealthStatus::CriticalEnospcRisk
        );

        // Unhealthy quorum -> Deferred.
        let report_deferred = evaluate_convergence_plan(&IrohConvergePlanInput {
            fleet: &fleet,
            desired: &desired,
            live: &live_ok,
            raft_quorum_ok: false,
            earlier_waves_converged: true,
            now_ms: now,
        })?;
        assert_eq!(
            report_deferred.action,
            ConvergenceAction::Deferred {
                reason: ConvergenceDeferReason::RaftQuorumUnhealthy,
            }
        );

        // Fleet-wide disk summary flags critical host.
        let summary = evaluate_fleet_disk_report(&[live_ok, live_full], gib);
        assert_eq!(summary.healthy_hosts, 1);
        assert_eq!(summary.critical_hosts, 1);
        assert!(summary.any_convergence_blocked);

        Ok(())
    }

    #[test]
    fn cli_plan_and_inspect_disk_run_from_files() -> Result<(), IrohConvergeError> {
        let self_id = ed25519_public_key_hex_from_seed(&[41u8; 32]);
        let auth_seed = [42u8; 32];
        let auth_id = ed25519_public_key_hex_from_seed(&auth_seed);
        let peer_id = ed25519_public_key_hex_from_seed(&[43u8; 32]);
        let now = 1_700_000_050_000u64;
        let gib = DEFAULT_MIN_FREE_BYTES;

        let desired = sign_desired_generation_from_seed(
            DesiredHostGeneration {
                schema: DESIRED_HOST_GENERATION_SCHEMA.to_owned(),
                host: "aspen1".to_owned(),
                endpoint_id: self_id.clone(),
                config_rev: "rev-cli-test".to_owned(),
                generation_store_path: TARGET_GEN.to_owned(),
                generation_blake3: hash_of("cli-target-gen"),
                receipt_blake3: hash_of("cli-target-receipt"),
                rollout_wave: 0,
                issued_ms: now - 1_000,
                expires_ms: now + 60_000,
            },
            &auth_seed,
        )?;
        let live = sample_live(&self_id, hash_of("cli-old-gen"), 12 * gib, 100 * gib);

        let dir =
            std::env::temp_dir().join(format!("kiln-iroh-converge-test-{}", std::process::id()));
        fs::create_dir_all(&dir).map_err(|err| IrohConvergeError::Io {
            path: dir.display().to_string(),
            detail: err.to_string(),
        })?;
        let fleet_file = dir.join("iroh-fleet.json");
        let desired_file = dir.join("desired.json");
        let live_file = dir.join("live.json");

        fs::write(&fleet_file, sample_fleet_json(&self_id, &auth_id, &peer_id)).map_err(|err| {
            IrohConvergeError::Io {
                path: fleet_file.display().to_string(),
                detail: err.to_string(),
            }
        })?;
        let desired_json =
            serde_json::to_string(&desired).map_err(|err| IrohConvergeError::InvalidJson {
                context: "desired".to_owned(),
                detail: err.to_string(),
            })?;
        fs::write(&desired_file, desired_json).map_err(|err| IrohConvergeError::Io {
            path: desired_file.display().to_string(),
            detail: err.to_string(),
        })?;
        let live_json =
            serde_json::to_string(&live).map_err(|err| IrohConvergeError::InvalidJson {
                context: "live".to_owned(),
                detail: err.to_string(),
            })?;
        fs::write(&live_file, live_json).map_err(|err| IrohConvergeError::Io {
            path: live_file.display().to_string(),
            detail: err.to_string(),
        })?;

        let plan_args = vec![
            "plan".to_owned(),
            "--fleet".to_owned(),
            fleet_file.display().to_string(),
            "--desired".to_owned(),
            desired_file.display().to_string(),
            "--live".to_owned(),
            live_file.display().to_string(),
            "--now-ms".to_owned(),
            now.to_string(),
        ];
        let plan_out = run_from_args(&plan_args)?;
        let parsed_report: IrohConvergePlanReport =
            serde_json::from_str(&plan_out).map_err(|err| IrohConvergeError::InvalidJson {
                context: "plan output".to_owned(),
                detail: err.to_string(),
            })?;
        assert_eq!(parsed_report.disk_health.status, DiskHealthStatus::Warning);
        assert!(matches!(
            parsed_report.action,
            ConvergenceAction::Converge { .. }
        ));

        let disk_args = vec![
            "inspect-disk".to_owned(),
            "--live".to_owned(),
            live_file.display().to_string(),
        ];
        let disk_out = run_from_args(&disk_args)?;
        let parsed_disk: DiskHealthReport =
            serde_json::from_str(&disk_out).map_err(|err| IrohConvergeError::InvalidJson {
                context: "disk output".to_owned(),
                detail: err.to_string(),
            })?;
        assert_eq!(parsed_disk.used_pct, 88);
        assert_eq!(parsed_disk.status, DiskHealthStatus::Warning);

        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }
}
