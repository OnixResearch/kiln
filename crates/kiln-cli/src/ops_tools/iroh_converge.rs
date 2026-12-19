//! Zero-SSH Iroh fleet convergence dry-run/planner and live telemetry inspection
//! helpers (`kiln iroh-converge`).
//!
//! Parses real `/etc/kiln/iroh-fleet.json` (`onix.iroh-fleet.v1`) manifests emitted
//! by `onixos/services/iroh-fleet.ncl`, evaluates authority-signed desired generations
//! against host live telemetry via [`kiln_adapter_iroh::plan_host_convergence`] and
//! [`kiln_adapter_iroh::evaluate_disk_health`], and renders deterministic JSON reports.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use kiln_adapter_iroh::{
    ConvergenceAction, DEFAULT_MAX_FUTURE_SKEW_MS, DEFAULT_MAX_TELEMETRY_AGE_MS,
    DEFAULT_MIN_FREE_BYTES, DesiredHostGeneration, DiskHealthReport, DiskHealthStatus,
    FleetStateError, HostConvergenceInput, LiveHostTelemetry, SignedEnvelope, evaluate_disk_health,
    parse_ed25519_public_key_hex, plan_host_convergence,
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
const MAX_ALPNS: usize = 64;
const MAX_HOST_BYTES: usize = 128;

const HELP_TEXT: &str = "\
usage: kiln iroh-converge <subcommand> [options]

Inspect Iroh fleet convergence plans and pre-ENOSPC disk headroom reports.

subcommands:
  plan --desired <file> --live <file> [--fleet <path>]
       [--authority-key <64-hex>]... [--authority-keys-file <path>]
       [--raft-quorum-ok true|false] [--earlier-waves-converged true|false]
       [--min-issued-ms <u64>] [--now-ms <u64>]
  inspect-disk --live <file> [--min-free-bytes <u64>]
  daemon [--fleet <path>] [--host <name>] --iroh-secret-key <path>
         [--authority-key <64-hex>]... [--authority-keys-file <path>]
         [--receipt-dir <path>] [--require-qemu-receipt true|false]
         [--watermark-file <path>] [--nix-copy-from <uri>]
         [--poll-interval-ms <u64>] [--max-ticks <u64>]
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

/// Host-local capabilities block inside `/etc/kiln/iroh-fleet.json`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct IrohFleetCapabilities {
    #[serde(default)]
    pub verify_kvm: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store_blobs_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault_alpn: Option<String>,
}

/// Canonical Onix ALPN registry entry inside `/etc/kiln/iroh-fleet.json`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct IrohAlpnEntry {
    pub alpn: String,
    pub udp_port: u16,
    pub service: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// One fleet peer descriptor inside `/etc/kiln/iroh-fleet.json` (`onix.iroh-fleet.v1`).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct IrohFleetPeerConfig {
    pub host: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kiln_endpoint_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mantle_endpoint_id: Option<String>,
    #[serde(
        default,
        alias = "lan_address",
        skip_serializing_if = "Option::is_none"
    )]
    pub lan_ipv4: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iroh_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, alias = "has_kvm")]
    pub verify_kvm: bool,
    #[serde(default)]
    pub raft_voter: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store_blobs_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_cas_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault_alpn: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoints: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub rollout_wave: u32,
}

impl IrohFleetPeerConfig {
    /// Resolve this peer's primary Kiln Ed25519 `EndpointId` fail-closed.
    ///
    /// If both `endpoint_id` and `kiln_endpoint_id` are set, they must match.
    ///
    /// # Errors
    /// Returns [`IrohConvergeError::InvalidConfig`] if missing, mismatched, or invalid.
    pub fn effective_endpoint_id(&self) -> Result<&str, IrohConvergeError> {
        let resolved = match (&self.endpoint_id, &self.kiln_endpoint_id) {
            (Some(a), Some(b)) => {
                if a != b {
                    return Err(IrohConvergeError::InvalidConfig {
                        reason: format!(
                            "peer '{}' has mismatched endpoint_id and kiln_endpoint_id",
                            self.host
                        ),
                    });
                }
                a.as_str()
            }
            (Some(a), None) => a.as_str(),
            (None, Some(b)) => b.as_str(),
            (None, None) => {
                return Err(IrohConvergeError::InvalidConfig {
                    reason: format!(
                        "peer '{}' must specify endpoint_id or kiln_endpoint_id",
                        self.host
                    ),
                });
            }
        };
        let _ = parse_ed25519_public_key_hex(resolved, "peer.endpoint_id")?;
        Ok(resolved)
    }
}

/// Host-local fleet membership and registry configuration (`/etc/kiln/iroh-fleet.json`).
///
/// Natively accepts the real `onix.iroh-fleet.v1` JSON emitted by
/// `onixos/services/iroh-fleet.ncl` (tolerating forward-compatible optional fields)
/// as well as optional convergence overrides (`self_endpoint_id`,
/// `trusted_authority_keys`, `min_free_bytes`).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct IrohFleetConfig {
    pub schema: String,
    #[serde(alias = "self_host")]
    pub host: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub self_endpoint_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport_underlay: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tailscale_required: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lan_subnet: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<IrohFleetCapabilities>,
    #[serde(default)]
    pub alpns: Vec<IrohAlpnEntry>,
    #[serde(default)]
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
    /// Resolve this host's canonical 64-hex Ed25519 `EndpointId`.
    ///
    /// Uses explicit `self_endpoint_id` when present (checking consistency with any
    /// peer matching `self.host`), otherwise resolves from the peer in `peers` whose
    /// `host == self.host`.
    ///
    /// # Errors
    /// Returns [`IrohConvergeError::InvalidConfig`] if no matching valid endpoint ID exists.
    pub fn resolve_self_endpoint_id(&self) -> Result<String, IrohConvergeError> {
        let peer_match = self
            .peers
            .iter()
            .find(|peer| peer.host == self.host)
            .map(IrohFleetPeerConfig::effective_endpoint_id)
            .transpose()?;

        match (&self.self_endpoint_id, peer_match) {
            (Some(explicit), Some(from_peer)) => {
                let _ = parse_ed25519_public_key_hex(explicit, "self_endpoint_id")?;
                if explicit != from_peer {
                    return Err(IrohConvergeError::InvalidConfig {
                        reason: format!(
                            "self_endpoint_id does not match peer entry for host '{}'",
                            self.host
                        ),
                    });
                }
                Ok(explicit.clone())
            }
            (Some(explicit), None) => {
                let _ = parse_ed25519_public_key_hex(explicit, "self_endpoint_id")?;
                Ok(explicit.clone())
            }
            (None, Some(from_peer)) => Ok(from_peer.to_owned()),
            (None, None) => Err(IrohConvergeError::InvalidConfig {
                reason: format!(
                    "cannot resolve self endpoint_id: neither self_endpoint_id nor a peer entry matching host '{}' is present",
                    self.host
                ),
            }),
        }
    }

    /// Return the deduplicated trusted authority key set combining config keys and
    /// any caller-supplied keys.
    ///
    /// # Errors
    /// Returns [`IrohConvergeError::InvalidConfig`] if any key is invalid or the combined
    /// authority set is empty.
    pub fn resolved_authority_set(
        &self,
        extra_authority_keys: &[String],
    ) -> Result<BTreeSet<String>, IrohConvergeError> {
        let mut keys = BTreeSet::new();
        for key in self
            .trusted_authority_keys
            .iter()
            .chain(extra_authority_keys.iter())
        {
            let _ = parse_ed25519_public_key_hex(key, "trusted_authority_keys")?;
            keys.insert(key.clone());
        }
        if keys.is_empty() {
            return Err(IrohConvergeError::InvalidConfig {
                reason: "no trusted authority keys configured (provide trusted_authority_keys in config or --authority-key / --authority-keys-file)".to_owned(),
            });
        }
        Ok(keys)
    }

    /// Fail-closed validation of schema, host identity, ALPN bounds, optional authority
    /// keys, and peer uniqueness.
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
        validate_host_identifier(&self.host, "host")?;
        if self.alpns.len() > MAX_ALPNS {
            return Err(IrohConvergeError::InvalidConfig {
                reason: format!(
                    "alpn count {} exceeds maximum {MAX_ALPNS}",
                    self.alpns.len()
                ),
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
        let mut seen_hosts = BTreeSet::new();
        for peer in &self.peers {
            validate_host_identifier(&peer.host, "peer.host")?;
            if !seen_hosts.insert(peer.host.as_str()) {
                return Err(IrohConvergeError::InvalidConfig {
                    reason: format!("duplicate peer host '{}'", peer.host),
                });
            }
            let endpoint_id = peer.effective_endpoint_id()?;
            if !seen_endpoints.insert(endpoint_id) {
                return Err(IrohConvergeError::InvalidConfig {
                    reason: format!("duplicate peer endpoint_id '{endpoint_id}'"),
                });
            }
            if let Some(mantle_id) = &peer.mantle_endpoint_id {
                let _ = parse_ed25519_public_key_hex(mantle_id, "peer.mantle_endpoint_id")?;
            }
        }

        let _ = self.resolve_self_endpoint_id()?;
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
            reason: format!(
                "field '{field}' is empty, oversized, or contains disallowed characters"
            ),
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

/// Load and validate `/etc/kiln/iroh-fleet.json` from disk using a bounded read.
///
/// # Errors
/// Returns [`IrohConvergeError`] on I/O, size limit, or validation failure.
pub fn load_iroh_fleet_config(path: &Path) -> Result<IrohFleetConfig, IrohConvergeError> {
    let raw = read_bounded_utf8(path)?;
    parse_iroh_fleet_config(&raw)
}

/// Parse a trusted authority keys file (either a JSON array of 64-hex strings or
/// newline-delimited 64-hex strings with optional `#` comments).
///
/// # Errors
/// Returns [`IrohConvergeError`] if empty or containing any invalid key.
pub fn parse_authority_keys_content(raw: &str) -> Result<Vec<String>, IrohConvergeError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(IrohConvergeError::InvalidConfig {
            reason: "authority keys file is empty".to_owned(),
        });
    }
    let keys: Vec<String> = if trimmed.starts_with('[') {
        serde_json::from_str(trimmed).map_err(|err| IrohConvergeError::InvalidJson {
            context: "authority keys file".to_owned(),
            detail: err.to_string(),
        })?
    } else {
        trimmed
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .map(ToOwned::to_owned)
            .collect()
    };
    if keys.is_empty() {
        return Err(IrohConvergeError::InvalidConfig {
            reason: "authority keys file contains no keys".to_owned(),
        });
    }
    for key in &keys {
        let _ = parse_ed25519_public_key_hex(key, "authority_keys_file")?;
    }
    Ok(keys)
}

/// Pure inputs for evaluating a zero-SSH convergence dry-run/plan report.
#[derive(Clone, Debug)]
pub struct IrohConvergePlanInput<'a> {
    pub fleet: &'a IrohFleetConfig,
    /// Optional additional trusted Ed25519 authority keys (merged with `fleet.trusted_authority_keys`).
    pub extra_authority_keys: &'a [String],
    pub desired: &'a SignedEnvelope<DesiredHostGeneration>,
    pub live: &'a LiveHostTelemetry,
    pub raft_quorum_ok: bool,
    pub earlier_waves_converged: bool,
    pub now_ms: u64,
    pub min_issued_ms: Option<u64>,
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
/// Returns [`IrohConvergeError`] if config, authority trust, signature, expiry,
/// staleness, or endpoint checks fail.
pub fn evaluate_convergence_plan(
    input: &IrohConvergePlanInput<'_>,
) -> Result<IrohConvergePlanReport, IrohConvergeError> {
    input.fleet.validate()?;
    let self_endpoint_id = input.fleet.resolve_self_endpoint_id()?;
    let trusted = input
        .fleet
        .resolved_authority_set(input.extra_authority_keys)?;

    let action = plan_host_convergence(&HostConvergenceInput {
        self_endpoint_id: &self_endpoint_id,
        trusted_authority_keys: &trusted,
        desired: input.desired,
        live: input.live,
        raft_quorum_ok: input.raft_quorum_ok,
        earlier_waves_converged: input.earlier_waves_converged,
        now_ms: input.now_ms,
        min_free_bytes: input.fleet.min_free_bytes,
        min_issued_ms: input.min_issued_ms,
        max_future_skew_ms: DEFAULT_MAX_FUTURE_SKEW_MS,
        max_telemetry_age_ms: DEFAULT_MAX_TELEMETRY_AGE_MS,
    })?;

    let disk_health = evaluate_disk_health(
        input.live.disk_free_bytes,
        input.live.disk_total_bytes,
        input.fleet.min_free_bytes,
    );

    Ok(IrohConvergePlanReport {
        schema: IROH_CONVERGE_REPORT_SCHEMA.to_owned(),
        host: input.fleet.host.clone(),
        endpoint_id: self_endpoint_id,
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

/// Execute the `kiln iroh-converge` CLI subcommand and return rendered output.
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
        "daemon" => crate::ops_tools::converge_daemon::run_daemon_from_args(rest),
        other => Err(IrohConvergeError::InvalidArgs {
            reason: format!("unknown subcommand '{other}'"),
        }),
    }
}

fn run_plan_subcommand(args: &[String]) -> Result<String, IrohConvergeError> {
    let mut fleet_path = DEFAULT_IROH_FLEET_CONFIG_PATH.to_owned();
    let mut desired_path: Option<String> = None;
    let mut live_path: Option<String> = None;
    let mut extra_authority_keys: Vec<String> = Vec::with_capacity(args.len());
    let mut authority_keys_file: Option<String> = None;
    let mut raft_quorum_ok = true;
    let mut earlier_waves_converged = true;
    let mut now_ms: Option<u64> = None;
    let mut min_issued_ms: Option<u64> = None;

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
            "--authority-key" => {
                extra_authority_keys.push(next_arg(args, &mut idx, "--authority-key")?);
            }
            "--authority-keys-file" => {
                authority_keys_file = Some(next_arg(args, &mut idx, "--authority-keys-file")?);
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
            "--min-issued-ms" => {
                let raw = next_arg(args, &mut idx, "--min-issued-ms")?;
                min_issued_ms =
                    Some(
                        raw.parse::<u64>()
                            .map_err(|_| IrohConvergeError::InvalidArgs {
                                reason: format!(
                                    "--min-issued-ms expects an unsigned integer, got '{raw}'"
                                ),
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

    if let Some(trust_file) = authority_keys_file {
        let trust_raw = read_bounded_utf8(Path::new(&trust_file))?;
        let mut parsed_keys = parse_authority_keys_content(&trust_raw)?;
        extra_authority_keys.append(&mut parsed_keys);
    }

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

    let effective_now_ms = match now_ms {
        Some(ts) => ts,
        None => current_shell_unix_ms()?,
    };
    let report = evaluate_convergence_plan(&IrohConvergePlanInput {
        fleet: &fleet,
        extra_authority_keys: &extra_authority_keys,
        desired: &desired,
        live: &live,
        raft_quorum_ok,
        earlier_waves_converged,
        now_ms: effective_now_ms,
        min_issued_ms,
    })?;
    render_convergence_plan_json(&report)
}

fn current_shell_unix_ms() -> Result<u64, IrohConvergeError> {
    let elapsed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|err| IrohConvergeError::InvalidArgs {
            reason: format!("system clock precedes UNIX epoch: {err}"),
        })?;
    u64::try_from(elapsed.as_millis()).map_err(|_| IrohConvergeError::InvalidArgs {
        reason: "system clock milliseconds overflow u64".to_owned(),
    })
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

pub(crate) fn next_arg(
    args: &[String],
    idx: &mut usize,
    flag: &str,
) -> Result<String, IrohConvergeError> {
    *idx = idx.saturating_add(1);
    args.get(*idx)
        .cloned()
        .ok_or_else(|| IrohConvergeError::InvalidArgs {
            reason: format!("flag '{flag}' requires a value"),
        })
}

pub(crate) fn parse_bool_flag(flag: &str, raw: &str) -> Result<bool, IrohConvergeError> {
    match raw {
        "true" => Ok(true),
        "false" => Ok(false),
        other => Err(IrohConvergeError::InvalidArgs {
            reason: format!("flag '{flag}' expects 'true' or 'false', got '{other}'"),
        }),
    }
}

/// Read a UTF-8 file with a strict `MAX_FLEET_CONFIG_BYTES + 1` streaming byte cap
/// so oversized files never cause unbounded allocation.
fn read_bounded_utf8(path: &Path) -> Result<String, IrohConvergeError> {
    let file = File::open(path).map_err(|err| IrohConvergeError::Io {
        path: path.display().to_string(),
        detail: err.to_string(),
    })?;
    let limit = u64::try_from(MAX_FLEET_CONFIG_BYTES.saturating_add(1)).map_err(|_| {
        IrohConvergeError::InputTooLarge {
            len: usize::MAX,
            max: MAX_FLEET_CONFIG_BYTES,
        }
    })?;
    let mut bytes = Vec::new();
    file.take(limit)
        .read_to_end(&mut bytes)
        .map_err(|err| IrohConvergeError::Io {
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
    use std::fs;

    use kiln_adapter_iroh::{
        ConvergenceBlockReason, ConvergenceDeferReason, DESIRED_HOST_GENERATION_SCHEMA,
        LIVE_HOST_TELEMETRY_SCHEMA, ed25519_public_key_hex_from_seed,
        sign_desired_generation_from_seed,
    };

    use super::*;
    use crate::ops_tools::common::test_helpers::ScopedTempDir;

    const CURRENT_GEN: &str =
        "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-nixos-system-aspen1-25.05";
    const TARGET_GEN: &str =
        "/nix/store/zyxwvsqrpnmlkjihgfdcba9876543210-nixos-system-aspen1-25.05";

    fn hash_of(label: &str) -> String {
        blake3::hash(label.as_bytes()).to_hex().to_string()
    }

    /// Real `onix.iroh-fleet.v1` JSON matching Track D's finalized
    /// `onixos/services/iroh-fleet.ncl` (11 locked ALPN ports + `http_cas_port: 5000`
    /// on `aspen1` + forward-compatible optional fields).
    fn real_onixos_iroh_fleet_json(
        aspen1_kiln_id: &str,
        aspen1_mantle_id: &str,
        desktop_kiln_id: &str,
        desktop_mantle_id: &str,
    ) -> String {
        serde_json::json!({
            "schema": "onix.iroh-fleet.v1",
            "transport_underlay": "direct-lan-iroh",
            "tailscale_required": false,
            "host": "aspen1",
            "lan_subnet": "192.168.1.0/24",
            "future_optional_metadata": { "wave": "100x" },
            "capabilities": {
                "verify_kvm": false,
                "store_blobs_port": 9426,
                "vault_alpn": "/onix/vault/1",
                "future_cap_flag": true
            },
            "alpns": [
                {
                    "alpn": "/onix/kiln-rpc/1",
                    "udp_port": 9421,
                    "service": "kiln-fleet",
                    "description": "Kiln fleet RPC"
                },
                {
                    "alpn": "/onix/fleet-state/1",
                    "udp_port": 9425,
                    "service": "kiln-fleet",
                    "description": "Signed fleet state sync"
                },
                {
                    "alpn": "/onix/store-blobs/1",
                    "udp_port": 9426,
                    "service": "kiln-store-blobs",
                    "description": "Iroh-blobs Nix store replication"
                },
                {
                    "alpn": "/onix/eval-cache/1",
                    "udp_port": 9427,
                    "service": "kiln-eval-cache",
                    "description": "Content-addressed eval cache"
                },
                {
                    "alpn": "/onix/verify/1",
                    "udp_port": 9428,
                    "service": "kiln-fleet",
                    "description": "Remote KVM verification dispatch"
                }
            ],
            "peers": [
                {
                    "host": "britton-desktop",
                    "lan_ipv4": "192.168.1.252",
                    "endpoint_id": desktop_kiln_id,
                    "kiln_endpoint_id": desktop_kiln_id,
                    "mantle_endpoint_id": desktop_mantle_id,
                    "role": "coordinator",
                    "raft_voter": true,
                    "verify_kvm": true,
                    "store_blobs_port": 9426,
                    "vault_alpn": "/onix/vault/1",
                    "endpoints": {
                        "kiln_rpc": format!("iroh://{desktop_kiln_id}@192.168.1.252:9421"),
                        "kiln_raft": "192.168.1.252:9420",
                        "mantle_cas": format!("iroh://{desktop_mantle_id}@192.168.1.252:7781"),
                        "vault": format!("iroh://{desktop_kiln_id}@192.168.1.252:8444"),
                        "fleet_state": format!("iroh://{desktop_kiln_id}@192.168.1.252:9425"),
                        "store_blobs": format!("iroh://{desktop_mantle_id}@192.168.1.252:9426"),
                        "eval_cache": format!("iroh://{desktop_kiln_id}@192.168.1.252:9427"),
                        "verify": format!("iroh://{desktop_kiln_id}@192.168.1.252:9428")
                    }
                },
                {
                    "host": "aspen1",
                    "lan_ipv4": "192.168.1.239",
                    "endpoint_id": aspen1_kiln_id,
                    "kiln_endpoint_id": aspen1_kiln_id,
                    "mantle_endpoint_id": aspen1_mantle_id,
                    "role": "worker",
                    "raft_voter": true,
                    "verify_kvm": false,
                    "store_blobs_port": 9426,
                    "http_cas_port": 5000,
                    "vault_alpn": "/onix/vault/1",
                    "future_peer_hint": "ignored-safely",
                    "endpoints": {
                        "kiln_rpc": format!("iroh://{aspen1_kiln_id}@192.168.1.239:9421"),
                        "kiln_raft": "192.168.1.239:9420",
                        "mantle_cas": format!("iroh://{aspen1_mantle_id}@192.168.1.239:7781"),
                        "vault": format!("iroh://{aspen1_kiln_id}@192.168.1.239:8444"),
                        "fleet_state": format!("iroh://{aspen1_kiln_id}@192.168.1.239:9425"),
                        "store_blobs": format!("iroh://{aspen1_mantle_id}@192.168.1.239:9426"),
                        "eval_cache": format!("iroh://{aspen1_kiln_id}@192.168.1.239:9427"),
                        "verify": format!("iroh://{aspen1_kiln_id}@192.168.1.239:9428")
                    }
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
        reported_ms: u64,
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
            reported_ms,
        }
    }

    #[test]
    fn parses_real_onixos_iroh_fleet_v1_schema_and_resolves_self_endpoint()
    -> Result<(), IrohConvergeError> {
        let aspen1_kiln = ed25519_public_key_hex_from_seed(&[1u8; 32]);
        let aspen1_mantle = ed25519_public_key_hex_from_seed(&[2u8; 32]);
        let desktop_kiln = ed25519_public_key_hex_from_seed(&[3u8; 32]);
        let desktop_mantle = ed25519_public_key_hex_from_seed(&[4u8; 32]);

        let raw = real_onixos_iroh_fleet_json(
            &aspen1_kiln,
            &aspen1_mantle,
            &desktop_kiln,
            &desktop_mantle,
        );
        let parsed = parse_iroh_fleet_config(&raw)?;
        assert_eq!(parsed.host, "aspen1");
        assert_eq!(
            parsed.transport_underlay.as_deref(),
            Some("direct-lan-iroh")
        );
        assert_eq!(parsed.tailscale_required, Some(false));
        assert_eq!(parsed.alpns.len(), 5);
        assert_eq!(parsed.peers.len(), 2);
        // Resolves self endpoint_id automatically from matching peer and preserves http_cas_port!
        assert_eq!(parsed.resolve_self_endpoint_id()?, aspen1_kiln);
        let aspen1_peer = parsed.peers.iter().find(|p| p.host == "aspen1");
        assert_eq!(aspen1_peer.and_then(|p| p.http_cas_port), Some(5000));
        assert_eq!(aspen1_peer.and_then(|p| p.store_blobs_port), Some(9426));

        // Fails closed when schema is wrong.
        let bad_schema = serde_json::json!({
            "schema": "wrong.schema.v0",
            "host": "aspen1",
            "self_endpoint_id": aspen1_kiln,
            "peers": []
        })
        .to_string();
        assert!(matches!(
            parse_iroh_fleet_config(&bad_schema),
            Err(IrohConvergeError::InvalidConfig { .. })
        ));

        // Fails closed on duplicate peer endpoint_ids.
        let dup_peers = serde_json::json!({
            "schema": IROH_FLEET_CONFIG_SCHEMA,
            "host": "aspen1",
            "peers": [
                { "host": "aspen1", "endpoint_id": aspen1_kiln },
                { "host": "aspen2", "endpoint_id": aspen1_kiln }
            ]
        })
        .to_string();
        assert!(matches!(
            parse_iroh_fleet_config(&dup_peers),
            Err(IrohConvergeError::InvalidConfig { .. })
        ));

        // Fails closed if no trusted authority key is provided at plan time.
        assert!(matches!(
            parsed.resolved_authority_set(&[]),
            Err(IrohConvergeError::InvalidConfig { .. })
        ));

        Ok(())
    }

    #[test]
    fn evaluate_convergence_plan_and_fleet_disk_summary_render_json()
    -> Result<(), IrohConvergeError> {
        let aspen1_kiln = ed25519_public_key_hex_from_seed(&[10u8; 32]);
        let aspen1_mantle = ed25519_public_key_hex_from_seed(&[11u8; 32]);
        let desktop_kiln = ed25519_public_key_hex_from_seed(&[12u8; 32]);
        let desktop_mantle = ed25519_public_key_hex_from_seed(&[13u8; 32]);
        let auth_seed = [20u8; 32];
        let auth_id = ed25519_public_key_hex_from_seed(&auth_seed);

        let fleet = parse_iroh_fleet_config(&real_onixos_iroh_fleet_json(
            &aspen1_kiln,
            &aspen1_mantle,
            &desktop_kiln,
            &desktop_mantle,
        ))?;
        let extra_auth = vec![auth_id];
        let now = 1_700_000_010_000u64;
        let desired = sign_desired_generation_from_seed(
            DesiredHostGeneration {
                schema: DESIRED_HOST_GENERATION_SCHEMA.to_owned(),
                host: "aspen1".to_owned(),
                endpoint_id: aspen1_kiln.clone(),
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
        let live_ok = sample_live(&aspen1_kiln, hash_of("old-gen"), 40 * gib, 100 * gib, now);
        let report_ok = evaluate_convergence_plan(&IrohConvergePlanInput {
            fleet: &fleet,
            extra_authority_keys: &extra_auth,
            desired: &desired,
            live: &live_ok,
            raft_quorum_ok: true,
            earlier_waves_converged: true,
            now_ms: now,
            min_issued_ms: None,
        })?;
        assert!(matches!(
            report_ok.action,
            ConvergenceAction::Converge { .. }
        ));
        assert_eq!(report_ok.disk_health.status, DiskHealthStatus::Healthy);
        let rendered = render_convergence_plan_json(&report_ok)?;
        assert!(rendered.contains(IROH_CONVERGE_REPORT_SCHEMA));

        // 92% disk usage -> Blocked (CriticalEnospcRisk).
        let live_full = sample_live(&aspen1_kiln, hash_of("old-gen"), 8 * gib, 100 * gib, now);
        let report_blocked = evaluate_convergence_plan(&IrohConvergePlanInput {
            fleet: &fleet,
            extra_authority_keys: &extra_auth,
            desired: &desired,
            live: &live_full,
            raft_quorum_ok: true,
            earlier_waves_converged: true,
            now_ms: now,
            min_issued_ms: None,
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
            extra_authority_keys: &extra_auth,
            desired: &desired,
            live: &live_ok,
            raft_quorum_ok: false,
            earlier_waves_converged: true,
            now_ms: now,
            min_issued_ms: None,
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
    fn cli_plan_authority_trust_file_and_bounded_file_read_regression()
    -> Result<(), IrohConvergeError> {
        let aspen1_kiln = ed25519_public_key_hex_from_seed(&[41u8; 32]);
        let aspen1_mantle = ed25519_public_key_hex_from_seed(&[42u8; 32]);
        let desktop_kiln = ed25519_public_key_hex_from_seed(&[43u8; 32]);
        let desktop_mantle = ed25519_public_key_hex_from_seed(&[44u8; 32]);
        let auth_seed = [45u8; 32];
        let auth_id = ed25519_public_key_hex_from_seed(&auth_seed);
        let now = 1_700_000_050_000u64;
        let gib = DEFAULT_MIN_FREE_BYTES;

        let desired = sign_desired_generation_from_seed(
            DesiredHostGeneration {
                schema: DESIRED_HOST_GENERATION_SCHEMA.to_owned(),
                host: "aspen1".to_owned(),
                endpoint_id: aspen1_kiln.clone(),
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
        let live = sample_live(
            &aspen1_kiln,
            hash_of("cli-old-gen"),
            12 * gib,
            100 * gib,
            now,
        );

        let dir = ScopedTempDir::new("kiln-iroh-converge-test", "cli").map_err(|err| {
            IrohConvergeError::Io {
                path: "tempdir".to_owned(),
                detail: err,
            }
        })?;
        let fleet_file = dir.path.join("iroh-fleet.json");
        let desired_file = dir.path.join("desired.json");
        let live_file = dir.path.join("live.json");
        let trust_file = dir.path.join("authorities.txt");
        let oversized_file = dir.path.join("oversized.json");

        fs::write(
            &fleet_file,
            real_onixos_iroh_fleet_json(
                &aspen1_kiln,
                &aspen1_mantle,
                &desktop_kiln,
                &desktop_mantle,
            ),
        )
        .map_err(|err| IrohConvergeError::Io {
            path: fleet_file.display().to_string(),
            detail: err.to_string(),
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
        fs::write(&trust_file, format!("# operator trust root\n{auth_id}\n")).map_err(|err| {
            IrohConvergeError::Io {
                path: trust_file.display().to_string(),
                detail: err.to_string(),
            }
        })?;

        // Test with --authority-keys-file against real onix.iroh-fleet.v1 manifest.
        let plan_args = vec![
            "plan".to_owned(),
            "--fleet".to_owned(),
            fleet_file.display().to_string(),
            "--desired".to_owned(),
            desired_file.display().to_string(),
            "--live".to_owned(),
            live_file.display().to_string(),
            "--authority-keys-file".to_owned(),
            trust_file.display().to_string(),
            "--now-ms".to_owned(),
            now.to_string(),
        ];
        let plan_out = run_from_args(&plan_args)?;
        let parsed_report: IrohConvergePlanReport =
            serde_json::from_str(&plan_out).map_err(|err| IrohConvergeError::InvalidJson {
                context: "plan output".to_owned(),
                detail: err.to_string(),
            })?;
        assert_eq!(parsed_report.endpoint_id, aspen1_kiln);
        assert_eq!(parsed_report.disk_health.status, DiskHealthStatus::Warning);
        assert!(matches!(
            parsed_report.action,
            ConvergenceAction::Converge { .. }
        ));

        // Test with inline --authority-key flag too.
        let inline_args = vec![
            "plan".to_owned(),
            "--fleet".to_owned(),
            fleet_file.display().to_string(),
            "--desired".to_owned(),
            desired_file.display().to_string(),
            "--live".to_owned(),
            live_file.display().to_string(),
            "--authority-key".to_owned(),
            auth_id,
            "--now-ms".to_owned(),
            now.to_string(),
        ];
        assert!(run_from_args(&inline_args).is_ok());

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

        // Regression test (Blocker 5): bounded read caps allocation at MAX_FLEET_CONFIG_BYTES + 1.
        fs::write(&oversized_file, vec![b'x'; MAX_FLEET_CONFIG_BYTES + 4096]).map_err(|err| {
            IrohConvergeError::Io {
                path: oversized_file.display().to_string(),
                detail: err.to_string(),
            }
        })?;
        assert_eq!(
            load_iroh_fleet_config(&oversized_file),
            Err(IrohConvergeError::InputTooLarge {
                len: MAX_FLEET_CONFIG_BYTES + 1,
                max: MAX_FLEET_CONFIG_BYTES,
            })
        );

        Ok(())
    }
}
