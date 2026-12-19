//! Aspen World Plane bridge for Kiln:
//!
//! 1. Static systemd unit DAG deadlock verifier (`verify_systemd_unit_dag`):
//!    parses `/etc/systemd/system/*.{service,mount,target,socket}` plus
//!    `*.d/*.conf` drop-ins, unit aliases (`Alias=` and differently-named
//!    symlinks), template units (`foo@.service` instantiated for `foo@<inst>.service`),
//!    `/dev/null` masks, and `/etc/fstab` `/dev/disk/by-*` device edges, then runs
//!    deterministic iterative Tarjan SCC + Kahn topological cycle detection.
//! 2. Generation preflight verifier (`verify_generation_preflight`):
//!    validates `sshd_config` `HostKey` declarations against `artifacts.plan`,
//!    `onixos-converged.service` `--authority-key` / `--authority-keys-file`,
//!    `nix-gc.service` / `nix-gc.timer` `/dev/null` masking, and
//!    `etc/onix/boot-bless-policy.json` watchdog durations (`60s`/`2min`/`2min`),
//!    binding a deterministic content digest (`generation_content_blake3`) of all
//!    parsed generation inputs into a BLAKE3-addressed, Ed25519-signable
//!    [`FleetPromotionProofBundle`] with an explicit adapter
//!    ([`AspenWorldPromotionWireBundle`]) for Aspen's `molten-fleet-world` wire format.
//! 3. 5-node direct-LAN Iroh Vault failover planner (`VaultFailoverPlan`) and
//!    canonical `FleetWorldEpoch` delta request generator rejecting Tailscale
//!    CGNAT (`100.64.0.0/10`), unspecified (`0.0.0.0`), and DNS hostnames
//!    (e.g. `*.ts.net`) across all peer addresses and named endpoints fail-closed.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::fs::{self, File};
use std::io::Read;
use std::net::Ipv4Addr;
use std::path::{Component, Path, PathBuf};

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use onix_fleet_wire_core::canonical_json::try_canonical_python_json_string;
use onix_fleet_wire_core::hex::{
    decode_hex_32_lower, decode_hex_64_lower, encode_hex_lower, is_canonical_blake3_hex,
};
use onix_fleet_wire_core::{IrohFleetConfig, parse_ed25519_public_key_hex};
use serde::{Deserialize, Serialize};

/// Canonical schema version for [`SystemdDagReport`].
pub const SYSTEMD_DAG_REPORT_SCHEMA: &str = "kiln.systemd-dag-report.v1";
/// Domain separation tag for systemd DAG BLAKE3 proof digests.
pub const SYSTEMD_DAG_PROOF_DOMAIN: &str = "kiln.systemd-dag-proof.v1";
/// Domain separation tag for canonical generation input content digests.
pub const GENERATION_CONTENT_DIGEST_DOMAIN: &str = "kiln.generation-content.v1";
/// Canonical schema version for [`GenerationPreflightReport`].
pub const GENERATION_PREFLIGHT_REPORT_SCHEMA: &str = "kiln.generation-preflight-report.v1";
/// Domain separation tag for generation config preflight BLAKE3 proof digests.
pub const GENERATION_PREFLIGHT_PROOF_DOMAIN: &str = "kiln.config-preflight-proof.v1";
/// Canonical schema version for Kiln's [`FleetPromotionProofBundle`].
pub const FLEET_PROMOTION_PROOF_BUNDLE_SCHEMA: &str = "kiln.fleet-promotion-proof-bundle.v1";
/// Domain separation tag for [`FleetPromotionProofBundle`] integrity digests and Ed25519 signatures.
pub const FLEET_PROMOTION_PROOF_DOMAIN: &str = "kiln.world-promotion.proof-bundle.v1";
/// Canonical schema version for [`VaultFailoverPlan`].
pub const VAULT_FAILOVER_PLAN_SCHEMA: &str = "kiln.aspen-vault-failover-plan.v1";
/// Domain separation tag for [`VaultFailoverPlan`] digests.
pub const VAULT_FAILOVER_PLAN_DOMAIN: &str = "kiln.aspen-vault-failover-plan.v1";
/// Canonical schema version for [`FleetWorldDeltaRequest`].
pub const FLEET_WORLD_DELTA_REQUEST_SCHEMA: &str = "aspen.fleet-world-delta-request.v1";
/// Domain separation tag for [`FleetWorldDeltaRequest`] digests.
pub const FLEET_WORLD_DELTA_REQUEST_DOMAIN: &str = "aspen.fleet-world-delta-request.v1";
/// Expected schema inside `etc/onix/boot-bless-policy.json`.
pub const BOOT_BLESS_POLICY_SCHEMA: &str = "onix.boot-bless-policy.v1";
/// Canonical Iroh ALPN for Aspen Vault peer replication and failover.
pub const VAULT_ALPN: &str = "/onix/vault/1";
/// Default UDP port for Aspen Vault Iroh `/onix/vault/1` transport.
pub const DEFAULT_VAULT_IROH_PORT: u16 = 8444;
/// Primary local loopback HTTP endpoint for the host-local Aspen Vault replica.
pub const LOCAL_VAULT_HTTP_ENDPOINT: &str = "http://127.0.0.1:8443";
/// Required `RuntimeWatchdogSec` value in `boot-bless-policy.json`.
pub const EXPECTED_RUNTIME_WATCHDOG_SEC: &str = "60s";
/// Required `RebootWatchdogSec` value in `boot-bless-policy.json`.
pub const EXPECTED_REBOOT_WATCHDOG_SEC: &str = "2min";
/// Required `KExecWatchdogSec` value in `boot-bless-policy.json`.
pub const EXPECTED_KEXEC_WATCHDOG_SEC: &str = "2min";
/// Bitmask requiring all 11 QEMU verification gates (`Gates 1..=11`) in Aspen's `WorldPromotion`.
pub const ASPEN_QEMU_ALL_11_GATES_MASK: u16 = 0x07FF;
/// All-zero genesis `WorldHead` BLAKE3 digest for initial epoch-0 sync requests.
pub const GENESIS_WORLD_HEAD_BLAKE3: &str =
    "0000000000000000000000000000000000000000000000000000000000000000";
/// Canonical Aspen fleet Prolly-Tree namespace prefixes requested on delta sync.
pub const CANONICAL_FLEET_NAMESPACES: [&str; 5] = [
    "fleet/hosts/",
    "fleet/claims/",
    "fleet/vault/catalog-root",
    "fleet/peers/",
    "fleet/cas-roots/",
];

/// Maximum number of systemd unit or drop-in files read per generation.
pub const MAX_SYSTEMD_UNIT_FILES: u64 = 4096;
/// Maximum byte length of a single systemd unit or drop-in file (1 MiB).
pub const MAX_SYSTEMD_UNIT_BYTES: u64 = 1024 * 1024;
/// Maximum byte length of config files (`fstab`, `sshd_config`, `artifacts.plan`, JSON).
pub const MAX_CONFIG_FILE_BYTES: u64 = 256 * 1024;
/// Maximum byte length of a serialized [`FleetPromotionProofBundle`] JSON file.
pub const MAX_PROOF_BUNDLE_BYTES: u64 = 256 * 1024;
/// Maximum byte length of a raw/hex Ed25519 signing seed file.
pub const MAX_SIGNING_KEY_FILE_BYTES: u64 = 256;

const MAX_SYSTEMD_UNIT_FILES_USIZE: usize = 4096;
const MAX_HOST_NAME_BYTES: usize = 128;
const MAX_ALIAS_HOPS: usize = 16;

/// Fail-closed errors returned by Aspen World Plane bridge verification and planning.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AspenBridgeError {
    Io {
        path: String,
        detail: String,
    },
    InputTooLarge {
        path: String,
        max_bytes: u64,
    },
    InvalidJson {
        context: String,
        detail: String,
    },
    InvalidSchema {
        expected: String,
        actual: String,
    },
    InvalidDigest {
        field: String,
    },
    InvalidHostName {
        host: String,
    },
    InvalidFleetManifest {
        detail: String,
    },
    UnknownLocalHost {
        host: String,
    },
    MissingPeerLanIp {
        host: String,
    },
    TailscaleCgnatDisallowed {
        host: String,
        ip: String,
    },
    UnspecifiedIpDisallowed {
        host: String,
        ip: String,
    },
    DisallowedEndpointHostname {
        host: String,
        endpoint_key: String,
        uri: String,
    },
    InvalidPeerIp {
        host: String,
        ip: String,
        reason: String,
    },
    DuplicatePeerLanIp {
        ip: String,
    },
    InvalidVaultPort {
        port: u16,
    },
    InvalidVaultAlpn {
        host: String,
        alpn: String,
    },
    InsufficientQuorum {
        total_replicas: u64,
        voters: u64,
        reason: String,
    },
    InvalidVoterQuorum {
        voters: u64,
    },
    NoTrustedSigners,
    UntrustedSigner {
        signer_public_key: String,
    },
    WeakSigningKey {
        field: String,
    },
    ProofVerificationFailed {
        reason: String,
    },
    ProofDigestMismatch {
        expected: String,
        actual: String,
    },
    GenerationContentMismatch {
        expected: String,
        actual: String,
    },
    SignatureVerificationFailed {
        reason: String,
    },
    CanonicalJsonFailed {
        detail: String,
    },
}

impl fmt::Display for AspenBridgeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, detail } => write!(f, "I/O error for '{path}': {detail}"),
            Self::InputTooLarge { path, max_bytes } => {
                write!(
                    f,
                    "file '{path}' exceeds maximum bound of {max_bytes} bytes"
                )
            }
            Self::InvalidJson { context, detail } => {
                write!(f, "invalid JSON in {context}: {detail}")
            }
            Self::InvalidSchema { expected, actual } => {
                write!(f, "invalid schema '{actual}'; expected '{expected}'")
            }
            Self::InvalidDigest { field } => write!(
                f,
                "field '{field}' must be a canonical lowercase 64-hex BLAKE3 digest"
            ),
            Self::InvalidHostName { host } => {
                write!(f, "invalid host identifier '{host}'")
            }
            Self::InvalidFleetManifest { detail } => {
                write!(f, "invalid iroh-fleet manifest: {detail}")
            }
            Self::UnknownLocalHost { host } => {
                write!(
                    f,
                    "local host '{host}' is not present in fleet manifest peers"
                )
            }
            Self::MissingPeerLanIp { host } => {
                write!(f, "peer '{host}' is missing required direct-LAN lan_ipv4")
            }
            Self::TailscaleCgnatDisallowed { host, ip } => write!(
                f,
                "peer '{host}' uses disallowed Tailscale CGNAT address '{ip}' (100.64.0.0/10 forbidden)"
            ),
            Self::UnspecifiedIpDisallowed { host, ip } => write!(
                f,
                "peer '{host}' uses disallowed unspecified address '{ip}' (0.0.0.0 forbidden)"
            ),
            Self::DisallowedEndpointHostname {
                host,
                endpoint_key,
                uri,
            } => write!(
                f,
                "peer '{host}' endpoint '{endpoint_key}' uses disallowed non-IP hostname in '{uri}' (direct RFC1918 IPv4 literal or bare iroh://<eid> required)"
            ),
            Self::InvalidPeerIp { host, ip, reason } => {
                write!(
                    f,
                    "peer '{host}' has invalid direct-LAN IP '{ip}': {reason}"
                )
            }
            Self::DuplicatePeerLanIp { ip } => {
                write!(f, "duplicate peer direct-LAN IPv4 address '{ip}'")
            }
            Self::InvalidVaultPort { port } => {
                write!(f, "invalid vault Iroh UDP port {port} (must be non-zero)")
            }
            Self::InvalidVaultAlpn { host, alpn } => write!(
                f,
                "peer '{host}' declares unsupported vault ALPN '{alpn}'; expected '{VAULT_ALPN}'"
            ),
            Self::InsufficientQuorum {
                total_replicas,
                voters,
                reason,
            } => write!(
                f,
                "insufficient vault failover quorum (replicas={total_replicas}, voters={voters}): {reason}"
            ),
            Self::InvalidVoterQuorum { voters } => write!(
                f,
                "invalid Raft voter count {voters}: must be odd and >= 3 (or 0 for local+peer replica mode)"
            ),
            Self::NoTrustedSigners => write!(
                f,
                "trusted signer set is empty; provide at least one trusted Ed25519 public key"
            ),
            Self::UntrustedSigner { signer_public_key } => write!(
                f,
                "bundle signer '{signer_public_key}' is not in the trusted signer set"
            ),
            Self::WeakSigningKey { field } => write!(
                f,
                "Ed25519 public key in '{field}' is weak or small-order and rejected fail-closed"
            ),
            Self::ProofVerificationFailed { reason } => {
                write!(f, "promotion proof bundle verification failed: {reason}")
            }
            Self::ProofDigestMismatch { expected, actual } => write!(
                f,
                "promotion proof bundle BLAKE3 digest mismatch: expected {expected}, got {actual}"
            ),
            Self::GenerationContentMismatch { expected, actual } => write!(
                f,
                "generation content BLAKE3 mismatch (possible symlink replay): bundle commits {expected}, live directory hashed to {actual}"
            ),
            Self::SignatureVerificationFailed { reason } => write!(
                f,
                "promotion proof Ed25519 signature verification failed: {reason}"
            ),
            Self::CanonicalJsonFailed { detail } => {
                write!(f, "canonical JSON serialization failed: {detail}")
            }
        }
    }
}

impl std::error::Error for AspenBridgeError {}

// ---------------------------------------------------------------------------
// 1. Static Systemd Unit DAG Deadlock Verifier
// ---------------------------------------------------------------------------

/// One directed ordering constraint (`from` MUST start BEFORE `to`) in the systemd DAG.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct SystemdDagEdge {
    pub from: String,
    pub to: String,
    pub reason: String,
}

/// One detected ordering cycle chain in the systemd unit dependency graph.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SystemdCycle {
    /// Closed cycle path `[u_0, u_1, ..., u_k, u_0]`.
    pub units: Vec<String>,
    /// Directed edge explanations corresponding to consecutive pairs in `units`.
    pub edges: Vec<SystemdDagEdge>,
}

/// Deterministic report produced by [`verify_systemd_unit_dag`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SystemdDagReport {
    pub schema: String,
    pub passed: bool,
    pub units_parsed: u64,
    pub fstab_mounts_parsed: u64,
    pub node_count: u64,
    pub edge_count: u64,
    pub masked_units: Vec<String>,
    pub cycles: Vec<SystemdCycle>,
    pub errors: Vec<String>,
    pub proof_digest_blake3: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct ParsedSystemdUnit {
    before: Vec<String>,
    after: Vec<String>,
    requires_mounts_for: Vec<String>,
    aliases: Vec<String>,
    default_dependencies: bool,
    mount_what: Option<String>,
    mount_where: Option<String>,
    mount_type: Option<String>,
    mount_options: Vec<String>,
    exec_start: Vec<String>,
}

impl Default for ParsedSystemdUnit {
    fn default() -> Self {
        Self {
            before: Vec::new(),
            after: Vec::new(),
            requires_mounts_for: Vec::new(),
            aliases: Vec::new(),
            default_dependencies: true,
            mount_what: None,
            mount_where: None,
            mount_type: None,
            mount_options: Vec::new(),
            exec_start: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct FstabMountEntry {
    raw_what: String,
    normalized_what: String,
    mount_point: String,
    fs_type: String,
    options: Vec<String>,
    mount_unit: String,
}

struct LoadedGenerationUnits {
    units: BTreeMap<String, ParsedSystemdUnit>,
    template_sources: BTreeMap<String, Vec<String>>,
    unit_aliases: BTreeMap<String, String>,
    masked_units: BTreeSet<String>,
    fstab_mounts: Vec<FstabMountEntry>,
    errors: Vec<String>,
    raw_content_entries: BTreeMap<String, Vec<u8>>,
}

/// Escape an absolute filesystem path into its systemd `.mount` unit name.
///
/// Mirrors `systemd-escape --path --suffix=mount`.
#[must_use]
pub fn systemd_escape_mount_path(path: &str) -> String {
    let normalized = normalize_mount_path(path);
    if normalized == "/" {
        return "-.mount".to_owned();
    }
    let trimmed = normalized.trim_start_matches('/');
    format!("{}.mount", systemd_escape_path_body(trimmed))
}

/// Escape a device path (e.g. `/dev/disk/by-uuid/ABCD-1234`) into its systemd `.device` unit name.
///
/// Mirrors `systemd-escape --path --suffix=device`.
#[must_use]
pub fn systemd_escape_device_path(device: &str) -> String {
    let trimmed = device.trim().trim_matches('/');
    format!("{}.device", systemd_escape_path_body(trimmed))
}

fn systemd_escape_path_body(trimmed_no_leading_slash: &str) -> String {
    let mut out = String::with_capacity(trimmed_no_leading_slash.len().saturating_add(16));
    let mut prev_slash = false;
    for (idx, byte) in trimmed_no_leading_slash.bytes().enumerate() {
        if byte == b'/' {
            if !prev_slash {
                out.push('-');
                prev_slash = true;
            }
            continue;
        }
        prev_slash = false;
        let is_plain = byte.is_ascii_alphanumeric()
            || byte == b'_'
            || byte == b':'
            || (byte == b'.' && idx > 0);
        if is_plain {
            out.push(char::from(byte));
        } else {
            out.push_str("\\x");
            out.push(lower_hex_digit(byte >> 4));
            out.push(lower_hex_digit(byte & 0x0f));
        }
    }
    out
}

fn lower_hex_digit(nibble: u8) -> char {
    match nibble {
        0..=9 => char::from(b'0' + nibble),
        10..=15 => char::from(b'a' + (nibble - 10)),
        _ => '0',
    }
}

fn normalize_mount_path(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('"').trim_matches('\'');
    if trimmed.is_empty() || trimmed == "/" {
        return "/".to_owned();
    }
    let mut out = String::with_capacity(trimmed.len());
    let mut prev_slash = false;
    for ch in trimmed.chars() {
        if ch == '/' {
            if !prev_slash {
                out.push('/');
                prev_slash = true;
            }
        } else {
            prev_slash = false;
            out.push(ch);
        }
    }
    while out.len() > 1 && out.ends_with('/') {
        let _ = out.pop();
    }
    if !out.starts_with('/') {
        out.insert(0, '/');
    }
    out
}

fn normalize_fstab_device(raw_what: &str) -> String {
    let unquoted = raw_what.trim().trim_matches('"').trim_matches('\'');
    if let Some(val) = unquoted.strip_prefix("UUID=") {
        return format!("/dev/disk/by-uuid/{}", val.trim_matches('"'));
    }
    if let Some(val) = unquoted.strip_prefix("PARTUUID=") {
        return format!("/dev/disk/by-partuuid/{}", val.trim_matches('"'));
    }
    if let Some(val) = unquoted.strip_prefix("LABEL=") {
        return format!("/dev/disk/by-label/{}", val.trim_matches('"'));
    }
    if let Some(val) = unquoted.strip_prefix("PARTLABEL=") {
        return format!("/dev/disk/by-partlabel/{}", val.trim_matches('"'));
    }
    unquoted.to_owned()
}

fn is_udev_managed_device(normalized_what: &str) -> bool {
    normalized_what.starts_with("/dev/disk/by-")
        || normalized_what.starts_with("/dev/mapper/")
        || normalized_what.starts_with("/dev/nvme")
        || normalized_what.starts_with("/dev/sd")
        || normalized_what.starts_with("/dev/vd")
        || normalized_what.starts_with("/dev/mmcblk")
        || normalized_what.starts_with("/dev/md")
}

fn is_network_filesystem(fs_type: &str, options: &[String]) -> bool {
    if options.iter().any(|opt| opt == "_netdev") {
        return true;
    }
    matches!(
        fs_type,
        "nfs" | "nfs4" | "cifs" | "smb3" | "sshfs" | "glusterfs" | "ceph" | "9p" | "virtiofs"
    )
}

fn is_supported_unit_filename(name: &str) -> bool {
    name.ends_with(".service")
        || name.ends_with(".mount")
        || name.ends_with(".target")
        || name.ends_with(".socket")
}

/// Returns `true` for a systemd template unit filename such as `foo@.service`.
fn is_template_unit_name(name: &str) -> bool {
    let Some((stem, _ext)) = name.rsplit_once('.') else {
        return false;
    };
    stem.ends_with('@') && stem.len() > 1
}

/// If `name` is a template instance such as `foo@bar.service`, returns
/// `Some(("foo@.service", "foo", "bar"))`.
fn split_template_instance(name: &str) -> Option<(String, String, String)> {
    let (stem, ext) = name.rsplit_once('.')?;
    let (prefix, instance) = stem.split_once('@')?;
    if prefix.is_empty() || instance.is_empty() {
        return None;
    }
    Some((
        format!("{prefix}@.{ext}"),
        prefix.to_owned(),
        instance.to_owned(),
    ))
}

/// Expand core systemd template specifiers (`%i`, `%I`, `%p`, `%n`) in template unit text.
fn expand_template_specifiers(raw: &str, full_unit: &str, prefix: &str, instance: &str) -> String {
    let unescaped_instance = instance.replace('-', "/");
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch == '%'
            && let Some(spec) = chars.next()
        {
            match spec {
                'i' => out.push_str(instance),
                'I' => out.push_str(&unescaped_instance),
                'p' => out.push_str(prefix),
                'n' => out.push_str(full_unit),
                '%' => out.push('%'),
                other => {
                    out.push('%');
                    out.push(other);
                }
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn is_early_boot_core_service(unit_name: &str) -> bool {
    matches!(
        unit_name,
        "systemd-udevd.service"
            | "systemd-udev-trigger.service"
            | "systemd-udev-settle.service"
            | "systemd-journald.service"
            | "systemd-sysctl.service"
            | "systemd-tmpfiles-setup-dev.service"
            | "systemd-tmpfiles-setup-dev-early.service"
            | "systemd-remount-fs.service"
            | "systemd-modules-load.service"
            | "systemd-random-seed.service"
    )
}

fn split_systemd_tokens(value: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut chars = value.chars();
    while let Some(ch) = chars.next() {
        match quote {
            Some(q) => {
                if ch == q {
                    quote = None;
                } else if ch == '\\'
                    && q == '"'
                    && let Some(escaped) = chars.next()
                {
                    current.push(escaped);
                } else {
                    current.push(ch);
                }
            }
            None => {
                if ch == '"' || ch == '\'' {
                    quote = Some(ch);
                } else if ch.is_ascii_whitespace() {
                    if !current.is_empty() {
                        tokens.push(std::mem::take(&mut current));
                    }
                } else {
                    current.push(ch);
                }
            }
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

fn join_systemd_continuation_lines(raw: &str) -> Vec<String> {
    let mut logical_lines = Vec::new();
    let mut buffer = String::new();
    let mut continuing = false;

    for raw_line in raw.lines() {
        let line = raw_line.trim_end_matches('\r');
        let trimmed = line.trim_start();
        if !continuing
            && (trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';'))
        {
            continue;
        }
        if continuing && (trimmed.starts_with('#') || trimmed.starts_with(';')) {
            // Systemd ignores comment lines inside line continuations.
            continue;
        }
        if let Some(without_slash) = line.strip_suffix('\\') {
            if !buffer.is_empty() {
                buffer.push(' ');
            }
            buffer.push_str(without_slash.trim_end());
            continuing = true;
        } else if continuing {
            if !buffer.is_empty() {
                buffer.push(' ');
            }
            buffer.push_str(line.trim());
            logical_lines.push(std::mem::take(&mut buffer));
            continuing = false;
        } else {
            logical_lines.push(trimmed.to_owned());
        }
    }
    if continuing && !buffer.is_empty() {
        logical_lines.push(buffer);
    }
    logical_lines
}

fn apply_systemd_unit_text(unit: &mut ParsedSystemdUnit, raw: &str) {
    let mut section = String::new();
    for line in join_systemd_continuation_lines(raw) {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            let inner = trimmed.trim_start_matches('[').trim_end_matches(']');
            section.clear();
            section.push_str(inner.trim());
            continue;
        }
        let Some((key_raw, value_raw)) = trimmed.split_once('=') else {
            continue;
        };
        let key = key_raw.trim();
        let value = value_raw.trim();

        match section.as_str() {
            "Unit" => match key {
                "Before" => {
                    if value.is_empty() {
                        unit.before.clear();
                    } else {
                        unit.before.extend(split_systemd_tokens(value));
                    }
                }
                "After" => {
                    if value.is_empty() {
                        unit.after.clear();
                    } else {
                        unit.after.extend(split_systemd_tokens(value));
                    }
                }
                "RequiresMountsFor" => {
                    if value.is_empty() {
                        unit.requires_mounts_for.clear();
                    } else {
                        unit.requires_mounts_for.extend(split_systemd_tokens(value));
                    }
                }
                "DefaultDependencies" => {
                    if let Some(parsed) = parse_systemd_bool(value) {
                        unit.default_dependencies = parsed;
                    }
                }
                _ => {}
            },
            "Mount" => match key {
                "What" => {
                    unit.mount_what = if value.is_empty() {
                        None
                    } else {
                        Some(value.to_owned())
                    };
                }
                "Where" => {
                    unit.mount_where = if value.is_empty() {
                        None
                    } else {
                        Some(normalize_mount_path(value))
                    };
                }
                "Type" => {
                    unit.mount_type = if value.is_empty() {
                        None
                    } else {
                        Some(value.to_owned())
                    };
                }
                "Options" => {
                    if value.is_empty() {
                        unit.mount_options.clear();
                    } else {
                        unit.mount_options = value
                            .split(',')
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToOwned::to_owned)
                            .collect();
                    }
                }
                _ => {}
            },
            "Service" if key == "ExecStart" => {
                if value.is_empty() {
                    unit.exec_start.clear();
                } else {
                    unit.exec_start.push(value.to_owned());
                }
            }
            "Install" if key == "Alias" => {
                if value.is_empty() {
                    unit.aliases.clear();
                } else {
                    unit.aliases.extend(split_systemd_tokens(value));
                }
            }
            _ => {}
        }
    }
}

fn parse_systemd_bool(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "yes" | "y" | "true" | "t" | "on" => Some(true),
        "0" | "no" | "n" | "false" | "f" | "off" => Some(false),
        _ => None,
    }
}

fn parse_fstab_text(raw: &str) -> Vec<FstabMountEntry> {
    let mut entries = Vec::new();
    for raw_line in raw.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = line.split_ascii_whitespace();
        let Some(what) = fields.next() else {
            continue;
        };
        let Some(where_raw) = fields.next() else {
            continue;
        };
        let Some(fs_type) = fields.next() else {
            continue;
        };
        let options_raw = fields.next().unwrap_or("defaults");
        if where_raw == "none" || fs_type == "swap" {
            continue;
        }
        let mount_point = normalize_mount_path(where_raw);
        let mount_unit = systemd_escape_mount_path(&mount_point);
        let normalized_what = normalize_fstab_device(what);
        let options = options_raw
            .split(',')
            .map(str::trim)
            .filter(|opt| !opt.is_empty())
            .map(ToOwned::to_owned)
            .collect();
        entries.push(FstabMountEntry {
            raw_what: what.to_owned(),
            normalized_what,
            mount_point,
            fs_type: fs_type.to_owned(),
            options,
            mount_unit,
        });
    }
    entries
}

fn is_masked_to_dev_null(path: &Path) -> Result<bool, AspenBridgeError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => {
            return Err(AspenBridgeError::Io {
                path: path.display().to_string(),
                detail: err.to_string(),
            });
        }
    };
    if !meta.file_type().is_symlink() {
        return Ok(false);
    }
    let target = fs::read_link(path).map_err(|err| AspenBridgeError::Io {
        path: path.display().to_string(),
        detail: err.to_string(),
    })?;
    Ok(target == Path::new("/dev/null"))
}

fn read_bounded_utf8_allowing_unit_symlink(
    path: &Path,
    max_bytes: u64,
) -> Result<String, AspenBridgeError> {
    let file = File::open(path).map_err(|err| AspenBridgeError::Io {
        path: path.display().to_string(),
        detail: err.to_string(),
    })?;
    let mut bytes = Vec::new();
    let mut limited = file.take(max_bytes.saturating_add(1));
    limited
        .read_to_end(&mut bytes)
        .map_err(|err| AspenBridgeError::Io {
            path: path.display().to_string(),
            detail: err.to_string(),
        })?;
    let Ok(len_u64) = u64::try_from(bytes.len()) else {
        return Err(AspenBridgeError::InputTooLarge {
            path: path.display().to_string(),
            max_bytes,
        });
    };
    if len_u64 > max_bytes {
        return Err(AspenBridgeError::InputTooLarge {
            path: path.display().to_string(),
            max_bytes,
        });
    }
    String::from_utf8(bytes).map_err(|err| AspenBridgeError::Io {
        path: path.display().to_string(),
        detail: format!("invalid UTF-8: {err}"),
    })
}

fn read_bounded_regular_bytes(path: &Path, max_bytes: u64) -> Result<Vec<u8>, AspenBridgeError> {
    let pre_meta = fs::symlink_metadata(path).map_err(|err| AspenBridgeError::Io {
        path: path.display().to_string(),
        detail: err.to_string(),
    })?;
    if pre_meta.file_type().is_symlink() || !pre_meta.is_file() {
        return Err(AspenBridgeError::Io {
            path: path.display().to_string(),
            detail: "refusing symlink or non-regular file".to_owned(),
        });
    }
    let file = File::open(path).map_err(|err| AspenBridgeError::Io {
        path: path.display().to_string(),
        detail: err.to_string(),
    })?;
    let mut bytes = Vec::new();
    let mut limited = file.take(max_bytes.saturating_add(1));
    limited
        .read_to_end(&mut bytes)
        .map_err(|err| AspenBridgeError::Io {
            path: path.display().to_string(),
            detail: err.to_string(),
        })?;
    let Ok(len_u64) = u64::try_from(bytes.len()) else {
        return Err(AspenBridgeError::InputTooLarge {
            path: path.display().to_string(),
            max_bytes,
        });
    };
    if len_u64 > max_bytes {
        return Err(AspenBridgeError::InputTooLarge {
            path: path.display().to_string(),
            max_bytes,
        });
    }
    let post_meta = fs::symlink_metadata(path).map_err(|err| AspenBridgeError::Io {
        path: path.display().to_string(),
        detail: err.to_string(),
    })?;
    if post_meta.file_type().is_symlink() || !post_meta.is_file() {
        return Err(AspenBridgeError::Io {
            path: path.display().to_string(),
            detail: "file changed to symlink or non-regular file during read".to_owned(),
        });
    }
    Ok(bytes)
}

fn read_bounded_regular_utf8(path: &Path, max_bytes: u64) -> Result<String, AspenBridgeError> {
    let bytes = read_bounded_regular_bytes(path, max_bytes)?;
    String::from_utf8(bytes).map_err(|err| AspenBridgeError::Io {
        path: path.display().to_string(),
        detail: format!("invalid UTF-8: {err}"),
    })
}

fn resolve_unit_alias(name: &str, aliases: &BTreeMap<String, String>) -> String {
    let mut current = name;
    for _ in 0..MAX_ALIAS_HOPS {
        let Some(next) = aliases.get(current) else {
            break;
        };
        if next == current {
            break;
        }
        current = next.as_str();
    }
    current.to_owned()
}

#[derive(Default)]
struct OrderingGraph {
    nodes: BTreeSet<String>,
    adj: BTreeMap<String, BTreeSet<String>>,
    reasons: BTreeMap<(String, String), BTreeSet<String>>,
}

impl OrderingGraph {
    fn add_node(&mut self, node: &str) {
        if !node.is_empty() {
            let _ = self.nodes.insert(node.to_owned());
        }
    }

    fn add_edge(&mut self, from: &str, to: &str, reason: impl Into<String>) {
        if from.is_empty() || to.is_empty() {
            return;
        }
        let from_owned = from.to_owned();
        let to_owned = to.to_owned();
        let _ = self.nodes.insert(from_owned.clone());
        let _ = self.nodes.insert(to_owned.clone());
        let _ = self
            .adj
            .entry(from_owned.clone())
            .or_default()
            .insert(to_owned.clone());
        let _ = self
            .reasons
            .entry((from_owned, to_owned))
            .or_default()
            .insert(reason.into());
    }

    fn edge_count(&self) -> usize {
        self.adj.values().map(BTreeSet::len).sum()
    }

    fn primary_reason(&self, from: &str, to: &str) -> String {
        self.reasons
            .get(&(from.to_owned(), to.to_owned()))
            .and_then(|set| set.iter().next())
            .cloned()
            .unwrap_or_else(|| "ordering edge".to_owned())
    }

    /// Run Kahn's algorithm to count nodes that cannot be topologically ordered
    /// (nodes inside or downstream of a directed cycle).
    fn kahn_blocked_count(&self) -> usize {
        let mut indegree: BTreeMap<&str, usize> = BTreeMap::new();
        for node in &self.nodes {
            let _ = indegree.insert(node.as_str(), 0);
        }
        for targets in self.adj.values() {
            for to in targets {
                if let Some(deg) = indegree.get_mut(to.as_str()) {
                    *deg = deg.saturating_add(1);
                }
            }
        }
        let mut ready: BTreeSet<&str> = indegree
            .iter()
            .filter_map(|(&node, &deg)| (deg == 0).then_some(node))
            .collect();
        let mut ordered = 0usize;
        while let Some(u) = ready.pop_first() {
            ordered = ordered.saturating_add(1);
            if let Some(neighbors) = self.adj.get(u) {
                for v in neighbors {
                    if let Some(deg) = indegree.get_mut(v.as_str()) {
                        *deg = deg.saturating_sub(1);
                        if *deg == 0 {
                            let _ = ready.insert(v.as_str());
                        }
                    }
                }
            }
        }
        self.nodes.len().saturating_sub(ordered)
    }

    /// Iterative Tarjan SCC algorithm returning all cyclic strongly connected components
    /// (size >= 2, or size == 1 with a self-loop), sorted deterministically.
    fn cyclic_sccs(&self) -> Vec<BTreeSet<String>> {
        let ordered_nodes: Vec<String> = self.nodes.iter().cloned().collect();
        let mut node_to_idx: BTreeMap<&str, usize> = BTreeMap::new();
        for (idx, name) in ordered_nodes.iter().enumerate() {
            let _ = node_to_idx.insert(name.as_str(), idx);
        }

        let mut indexed_adj: Vec<Vec<usize>> = vec![Vec::new(); ordered_nodes.len()];
        for (idx, name) in ordered_nodes.iter().enumerate() {
            if let Some(neighbors) = self.adj.get(name)
                && let Some(slot) = indexed_adj.get_mut(idx)
            {
                for target in neighbors {
                    if let Some(&t_idx) = node_to_idx.get(target.as_str()) {
                        slot.push(t_idx);
                    }
                }
            }
        }

        let n = ordered_nodes.len();
        let mut disc: Vec<Option<usize>> = vec![None; n];
        let mut low: Vec<usize> = vec![0; n];
        let mut on_stack: Vec<bool> = vec![false; n];
        let mut tarjan_stack: Vec<usize> = Vec::new();
        let mut call_stack: Vec<(usize, usize)> = Vec::new();
        let mut next_index = 0usize;
        let mut sccs: Vec<BTreeSet<String>> = Vec::new();

        for start in 0..n {
            if disc.get(start).copied().flatten().is_some() {
                continue;
            }
            if let Some(d) = disc.get_mut(start) {
                *d = Some(next_index);
            }
            if let Some(l) = low.get_mut(start) {
                *l = next_index;
            }
            next_index = next_index.saturating_add(1);
            tarjan_stack.push(start);
            if let Some(flag) = on_stack.get_mut(start) {
                *flag = true;
            }
            call_stack.push((start, 0));

            while let Some((v, neighbor_pos)) = call_stack.last().copied() {
                let maybe_w = indexed_adj
                    .get(v)
                    .and_then(|neighbors| neighbors.get(neighbor_pos))
                    .copied();
                if let Some(w) = maybe_w {
                    if let Some(top) = call_stack.last_mut() {
                        top.1 = neighbor_pos.saturating_add(1);
                    }
                    if disc.get(w).copied().flatten().is_none() {
                        if let Some(d) = disc.get_mut(w) {
                            *d = Some(next_index);
                        }
                        if let Some(l) = low.get_mut(w) {
                            *l = next_index;
                        }
                        next_index = next_index.saturating_add(1);
                        tarjan_stack.push(w);
                        if let Some(flag) = on_stack.get_mut(w) {
                            *flag = true;
                        }
                        call_stack.push((w, 0));
                    } else if on_stack.get(w).copied().unwrap_or(false) {
                        let w_disc = disc.get(w).copied().flatten().unwrap_or(usize::MAX);
                        if let Some(v_low) = low.get_mut(v) {
                            *v_low = (*v_low).min(w_disc);
                        }
                    }
                } else {
                    let _ = call_stack.pop();
                    let v_low = low.get(v).copied().unwrap_or(0);
                    let v_disc = disc.get(v).copied().flatten().unwrap_or(usize::MAX);
                    if let Some(&(parent, _)) = call_stack.last()
                        && let Some(parent_low) = low.get_mut(parent)
                    {
                        *parent_low = (*parent_low).min(v_low);
                    }
                    if v_low == v_disc {
                        let mut comp_indices = Vec::new();
                        while let Some(w) = tarjan_stack.pop() {
                            if let Some(flag) = on_stack.get_mut(w) {
                                *flag = false;
                            }
                            comp_indices.push(w);
                            if w == v {
                                break;
                            }
                        }
                        let is_cyclic = if comp_indices.len() >= 2 {
                            true
                        } else if let Some(&only) = comp_indices.first() {
                            indexed_adj
                                .get(only)
                                .is_some_and(|neighbors| neighbors.contains(&only))
                        } else {
                            false
                        };
                        if is_cyclic {
                            let mut names = BTreeSet::new();
                            for c_idx in comp_indices {
                                if let Some(name) = ordered_nodes.get(c_idx) {
                                    let _ = names.insert(name.clone());
                                }
                            }
                            sccs.push(names);
                        }
                    }
                }
            }
        }

        sccs.sort();
        sccs
    }

    /// Extract a minimal deterministic elementary cycle from a cyclic SCC via BFS.
    fn extract_shortest_cycle_in_scc(&self, scc: &BTreeSet<String>) -> Option<SystemdCycle> {
        let start = scc.iter().next()?.clone();
        if self
            .adj
            .get(&start)
            .is_some_and(|neighbors| neighbors.contains(&start))
        {
            return Some(SystemdCycle {
                units: vec![start.clone(), start.clone()],
                edges: vec![SystemdDagEdge {
                    from: start.clone(),
                    to: start.clone(),
                    reason: self.primary_reason(&start, &start),
                }],
            });
        }

        let mut parent: BTreeMap<String, String> = BTreeMap::new();
        let mut queue: VecDeque<String> = VecDeque::new();
        if let Some(first_hops) = self.adj.get(&start) {
            for hop in first_hops {
                if scc.contains(hop) {
                    let _ = parent.insert(hop.clone(), start.clone());
                    queue.push_back(hop.clone());
                }
            }
        }

        let mut found_pred_of_start: Option<String> = None;
        while let Some(curr) = queue.pop_front() {
            if let Some(neighbors) = self.adj.get(&curr) {
                for next in neighbors {
                    if !scc.contains(next) {
                        continue;
                    }
                    if next == &start {
                        found_pred_of_start = Some(curr.clone());
                        break;
                    }
                    if !parent.contains_key(next) {
                        let _ = parent.insert(next.clone(), curr.clone());
                        queue.push_back(next.clone());
                    }
                }
            }
            if found_pred_of_start.is_some() {
                break;
            }
        }

        let mut chain = vec![start.clone()];
        let mut cursor = found_pred_of_start?;
        let mut reversed_middle = Vec::new();
        let max_hops = scc.len().saturating_add(1);
        let mut steps = 0usize;
        while cursor != start && steps < max_hops {
            reversed_middle.push(cursor.clone());
            cursor = parent.get(&cursor)?.clone();
            steps = steps.saturating_add(1);
        }
        reversed_middle.reverse();
        chain.extend(reversed_middle);
        chain.push(start);

        let mut edges = Vec::with_capacity(chain.len().saturating_sub(1));
        for pair in chain.windows(2) {
            if let (Some(from), Some(to)) = (pair.first(), pair.get(1)) {
                edges.push(SystemdDagEdge {
                    from: from.clone(),
                    to: to.clone(),
                    reason: self.primary_reason(from, to),
                });
            }
        }
        Some(SystemdCycle {
            units: chain,
            edges,
        })
    }

    fn detect_cycles(&self) -> Vec<SystemdCycle> {
        let mut cycles = Vec::new();
        for scc in self.cyclic_sccs() {
            if let Some(cycle) = self.extract_shortest_cycle_in_scc(&scc) {
                cycles.push(cycle);
            }
        }
        cycles
    }
}

fn ancestor_mount_paths(path: &str) -> Vec<String> {
    let normalized = normalize_mount_path(path);
    let mut ancestors = Vec::new();
    let mut current = normalized;
    loop {
        ancestors.push(current.clone());
        if current == "/" {
            break;
        }
        match current.rfind('/') {
            Some(0) | None => current = "/".to_owned(),
            Some(idx) => current.truncate(idx),
        }
    }
    ancestors
}

fn load_systemd_units_and_fstab(generation_dir: &Path) -> LoadedGenerationUnits {
    let mut units: BTreeMap<String, ParsedSystemdUnit> = BTreeMap::new();
    let mut template_sources: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut unit_aliases: BTreeMap<String, String> = BTreeMap::new();
    let mut masked_units: BTreeSet<String> = BTreeSet::new();
    let mut fstab_mounts: Vec<FstabMountEntry> = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    let mut raw_content_entries: BTreeMap<String, Vec<u8>> = BTreeMap::new();

    if !generation_dir.exists() {
        errors.push(format!(
            "generation directory '{}' does not exist",
            generation_dir.display()
        ));
        return LoadedGenerationUnits {
            units,
            template_sources,
            unit_aliases,
            masked_units,
            fstab_mounts,
            errors,
            raw_content_entries,
        };
    }

    let systemd_dir = generation_dir.join("etc/systemd/system");
    if !systemd_dir.is_dir() {
        errors.push(format!(
            "missing systemd unit directory '{}'",
            systemd_dir.display()
        ));
        return LoadedGenerationUnits {
            units,
            template_sources,
            unit_aliases,
            masked_units,
            fstab_mounts,
            errors,
            raw_content_entries,
        };
    }

    let entries = match fs::read_dir(&systemd_dir) {
        Ok(read_dir) => read_dir,
        Err(err) => {
            errors.push(format!("failed to list '{}': {err}", systemd_dir.display()));
            return LoadedGenerationUnits {
                units,
                template_sources,
                unit_aliases,
                masked_units,
                fstab_mounts,
                errors,
                raw_content_entries,
            };
        }
    };

    let mut base_unit_files: Vec<(String, PathBuf)> = Vec::new();
    let mut dropin_dirs: Vec<(String, PathBuf)> = Vec::new();
    let mut wants_dirs: Vec<PathBuf> = Vec::new();
    let mut seen_entries = 0usize;

    for entry_res in entries {
        seen_entries = seen_entries.saturating_add(1);
        if seen_entries > MAX_SYSTEMD_UNIT_FILES_USIZE {
            errors.push(format!(
                "systemd unit directory '{}' exceeds bound of {MAX_SYSTEMD_UNIT_FILES} entries",
                systemd_dir.display()
            ));
            break;
        }
        let entry = match entry_res {
            Ok(e) => e,
            Err(err) => {
                errors.push(format!(
                    "failed to read entry in '{}': {err}",
                    systemd_dir.display()
                ));
                continue;
            }
        };
        let Some(name) = entry.file_name().to_str().map(ToOwned::to_owned) else {
            errors.push(format!("non-UTF-8 entry in '{}'", systemd_dir.display()));
            continue;
        };
        let path = entry.path();
        if let Some(base_unit) = name.strip_suffix(".d")
            && is_supported_unit_filename(base_unit)
            && path.is_dir()
        {
            dropin_dirs.push((base_unit.to_owned(), path));
        } else if (name.ends_with(".wants") || name.ends_with(".requires")) && path.is_dir() {
            wants_dirs.push(path);
        } else if is_supported_unit_filename(&name) {
            base_unit_files.push((name, path));
        }
    }

    base_unit_files.sort_by(|a, b| a.0.cmp(&b.0));
    dropin_dirs.sort_by(|a, b| a.0.cmp(&b.0));
    wants_dirs.sort();

    // Track explicit template instance names referenced via symlinks or `.wants`/`.requires`.
    let mut referenced_template_instances: BTreeSet<String> = BTreeSet::new();

    for (unit_name, path) in &base_unit_files {
        match is_masked_to_dev_null(path) {
            Ok(true) => {
                let _ = masked_units.insert(unit_name.clone());
                let _ = raw_content_entries.insert(
                    format!("etc/systemd/system/{unit_name}"),
                    b"SYMLINK:/dev/null".to_vec(),
                );
                continue;
            }
            Ok(false) => {}
            Err(err) => {
                errors.push(err.to_string());
                continue;
            }
        }
        if let Ok(meta) = fs::symlink_metadata(path)
            && meta.file_type().is_symlink()
        {
            if !path.exists() {
                let target_display = fs::read_link(path)
                    .map_or_else(|_| "<unreadable>".to_owned(), |t| t.display().to_string());
                errors.push(format!(
                    "dangling symlink systemd unit '{unit_name}' -> '{target_display}'"
                ));
                continue;
            }
            if let Ok(link_target) = fs::read_link(path)
                && let Some(target_name) = link_target.file_name().and_then(std::ffi::OsStr::to_str)
                && is_supported_unit_filename(target_name)
                && target_name != unit_name
            {
                if is_template_unit_name(target_name)
                    && split_template_instance(unit_name).is_some()
                {
                    // Template instance symlink (e.g. `foo@bar.service -> foo@.service`):
                    // instantiate from template rather than collapsing into a single alias node.
                    let _ = referenced_template_instances.insert(unit_name.clone());
                    let _ = raw_content_entries.insert(
                        format!("etc/systemd/system/{unit_name}"),
                        format!("TEMPLATE_LINK:{target_name}").into_bytes(),
                    );
                    continue;
                }
                // Unit alias symlink (e.g. `alias.service -> real.service`): resolve to canonical target.
                let _ = unit_aliases.insert(unit_name.clone(), target_name.to_owned());
                let _ = raw_content_entries.insert(
                    format!("etc/systemd/system/{unit_name}"),
                    format!("ALIAS_LINK:{target_name}").into_bytes(),
                );
                continue;
            }
        }
        if !path.is_file() {
            continue;
        }
        match read_bounded_utf8_allowing_unit_symlink(path, MAX_SYSTEMD_UNIT_BYTES) {
            Ok(content) => {
                let _ = raw_content_entries.insert(
                    format!("etc/systemd/system/{unit_name}"),
                    content.as_bytes().to_vec(),
                );
                if is_template_unit_name(unit_name) {
                    template_sources
                        .entry(unit_name.clone())
                        .or_default()
                        .push(content);
                } else {
                    let parsed = units.entry(unit_name.clone()).or_default();
                    apply_systemd_unit_text(parsed, &content);
                }
            }
            Err(err) => errors.push(err.to_string()),
        }
    }

    // Collect template instances enabled under `*.wants/` and `*.requires/`.
    for wdir in &wants_dirs {
        if let Ok(rd) = fs::read_dir(wdir) {
            let mut names: Vec<String> = rd
                .flatten()
                .filter_map(|e| e.file_name().to_str().map(ToOwned::to_owned))
                .collect();
            names.sort();
            for name in names {
                if is_supported_unit_filename(&name) && split_template_instance(&name).is_some() {
                    let _ = referenced_template_instances.insert(name);
                }
            }
        }
    }

    // Collect drop-in contents in sorted order (both concrete units and templates).
    let mut instance_dropins: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (base_unit, dir_path) in &dropin_dirs {
        if masked_units.contains(base_unit) {
            continue;
        }
        let dropin_entries = match fs::read_dir(dir_path) {
            Ok(rd) => rd,
            Err(err) => {
                errors.push(format!(
                    "failed to read drop-in directory '{}': {err}",
                    dir_path.display()
                ));
                continue;
            }
        };
        let mut conf_files: Vec<(String, PathBuf)> = Vec::new();
        for item_res in dropin_entries {
            let item = match item_res {
                Ok(i) => i,
                Err(err) => {
                    errors.push(format!(
                        "failed to read drop-in entry in '{}': {err}",
                        dir_path.display()
                    ));
                    continue;
                }
            };
            let Some(fname) = item.file_name().to_str().map(ToOwned::to_owned) else {
                errors.push(format!("non-UTF-8 drop-in in '{}'", dir_path.display()));
                continue;
            };
            if fname.ends_with(".conf") {
                conf_files.push((fname, item.path()));
            }
        }
        conf_files.sort_by(|a, b| a.0.cmp(&b.0));
        for (fname, conf_path) in conf_files {
            if !conf_path.is_file() {
                continue;
            }
            match read_bounded_utf8_allowing_unit_symlink(&conf_path, MAX_SYSTEMD_UNIT_BYTES) {
                Ok(content) => {
                    let _ = raw_content_entries.insert(
                        format!("etc/systemd/system/{base_unit}.d/{fname}"),
                        content.as_bytes().to_vec(),
                    );
                    if is_template_unit_name(base_unit) {
                        template_sources
                            .entry(base_unit.clone())
                            .or_default()
                            .push(content);
                    } else if split_template_instance(base_unit).is_some()
                        && !units.contains_key(base_unit)
                    {
                        let _ = referenced_template_instances.insert(base_unit.clone());
                        instance_dropins
                            .entry(base_unit.clone())
                            .or_default()
                            .push(content);
                    } else {
                        let canonical = resolve_unit_alias(base_unit, &unit_aliases);
                        let parsed = units.entry(canonical).or_default();
                        apply_systemd_unit_text(parsed, &content);
                    }
                }
                Err(err) => errors.push(err.to_string()),
            }
        }
    }

    // Register `[Install] Alias=` directives from all parsed units.
    let mut install_aliases: Vec<(String, String)> = Vec::new();
    for (unit_name, parsed) in &units {
        for alias in &parsed.aliases {
            if is_supported_unit_filename(alias) && alias != unit_name {
                install_aliases.push((alias.clone(), unit_name.clone()));
            }
        }
        for dep in parsed.before.iter().chain(parsed.after.iter()) {
            if is_supported_unit_filename(dep) && split_template_instance(dep).is_some() {
                let _ = referenced_template_instances.insert(dep.clone());
            }
        }
    }
    for (alias, target) in install_aliases {
        let _ = unit_aliases.entry(alias).or_insert(target);
    }

    // Instantiate every referenced template instance from its `foo@.service` template.
    let mut instantiated_queue: VecDeque<String> =
        referenced_template_instances.into_iter().collect();
    let mut seen_instances: BTreeSet<String> = BTreeSet::new();
    while let Some(inst_name) = instantiated_queue.pop_front() {
        if !seen_instances.insert(inst_name.clone())
            || masked_units.contains(&inst_name)
            || units.contains_key(&inst_name)
        {
            continue;
        }
        if let Some((template_name, prefix, instance)) = split_template_instance(&inst_name)
            && let Some(sources) = template_sources.get(&template_name)
        {
            let mut parsed = ParsedSystemdUnit::default();
            for src in sources {
                let expanded = expand_template_specifiers(src, &inst_name, &prefix, &instance);
                apply_systemd_unit_text(&mut parsed, &expanded);
            }
            if let Some(extra_dropins) = instance_dropins.get(&inst_name) {
                for src in extra_dropins {
                    let expanded = expand_template_specifiers(src, &inst_name, &prefix, &instance);
                    apply_systemd_unit_text(&mut parsed, &expanded);
                }
            }
            for dep in parsed.before.iter().chain(parsed.after.iter()) {
                if is_supported_unit_filename(dep)
                    && split_template_instance(dep).is_some()
                    && !seen_instances.contains(dep)
                {
                    instantiated_queue.push_back(dep.clone());
                }
            }
            let _ = units.insert(inst_name, parsed);
        }
    }

    let fstab_path = generation_dir.join("etc/fstab");
    if fstab_path.exists() {
        match read_bounded_utf8_allowing_unit_symlink(&fstab_path, MAX_CONFIG_FILE_BYTES) {
            Ok(fstab_text) => {
                let _ = raw_content_entries
                    .insert("etc/fstab".to_owned(), fstab_text.as_bytes().to_vec());
                fstab_mounts = parse_fstab_text(&fstab_text);
            }
            Err(err) => errors.push(err.to_string()),
        }
    }

    LoadedGenerationUnits {
        units,
        template_sources,
        unit_aliases,
        masked_units,
        fstab_mounts,
        errors,
        raw_content_entries,
    }
}

fn build_systemd_ordering_graph(loaded: &LoadedGenerationUnits) -> OrderingGraph {
    let mut graph = OrderingGraph::default();
    let aliases = &loaded.unit_aliases;
    let masked_units = &loaded.masked_units;

    // Standard systemd early-boot target spine.
    graph.add_edge(
        "local-fs-pre.target",
        "local-fs.target",
        "systemd core target ordering (local-fs-pre -> local-fs)",
    );
    graph.add_edge(
        "local-fs.target",
        "sysinit.target",
        "systemd core target ordering (local-fs -> sysinit)",
    );
    graph.add_edge(
        "systemd-udevd.service",
        "sysinit.target",
        "systemd core target ordering (systemd-udevd -> sysinit)",
    );
    graph.add_edge(
        "systemd-udevd.service",
        "systemd-udev-trigger.service",
        "systemd core udev ordering (udevd -> udev-trigger)",
    );
    graph.add_edge(
        "systemd-udev-trigger.service",
        "sysinit.target",
        "systemd core target ordering (udev-trigger -> sysinit)",
    );
    graph.add_edge(
        "sysinit.target",
        "basic.target",
        "systemd core target ordering (sysinit -> basic)",
    );
    graph.add_edge(
        "basic.target",
        "multi-user.target",
        "systemd core target ordering (basic -> multi-user)",
    );

    let mut mount_point_to_unit: BTreeMap<String, String> = BTreeMap::new();

    // 1. Add fstab-generated mount & device edges (`systemd-fstab-generator`).
    for mount in &loaded.fstab_mounts {
        let mount_unit = resolve_unit_alias(&mount.mount_unit, aliases);
        if masked_units.contains(&mount_unit) {
            continue;
        }
        graph.add_node(&mount_unit);
        let _ = mount_point_to_unit.insert(mount.mount_point.clone(), mount_unit.clone());

        let is_noauto = mount.options.iter().any(|opt| opt == "noauto");
        let is_nofail = mount.options.iter().any(|opt| opt == "nofail");
        let is_net = is_network_filesystem(&mount.fs_type, &mount.options);

        if mount.mount_point != "/" && is_udev_managed_device(&mount.normalized_what) {
            let dev_unit = systemd_escape_device_path(&mount.normalized_what);
            graph.add_edge(
                "systemd-udevd.service",
                &dev_unit,
                format!(
                    "udev populates '{}' for fstab mount '{}'",
                    mount.raw_what, mount.mount_point
                ),
            );
            graph.add_edge(
                &dev_unit,
                &mount_unit,
                format!(
                    "fstab mount '{}' waits for device '{}'",
                    mount.mount_point, dev_unit
                ),
            );
        }

        if mount.mount_point != "/" && !is_noauto && !is_nofail {
            if is_net {
                graph.add_edge(
                    &mount_unit,
                    "remote-fs.target",
                    format!(
                        "fstab remote mount '{}' Before=remote-fs.target",
                        mount.mount_point
                    ),
                );
            } else {
                graph.add_edge(
                    &mount_unit,
                    "local-fs.target",
                    format!(
                        "fstab local mount '{}' Before=local-fs.target",
                        mount.mount_point
                    ),
                );
            }
        }
    }

    // 2. Register explicit *.mount units' [Mount] metadata before resolving RequiresMountsFor=.
    for (raw_unit_name, parsed) in &loaded.units {
        let unit_name = resolve_unit_alias(raw_unit_name, aliases);
        if !unit_name.ends_with(".mount") || masked_units.contains(&unit_name) {
            continue;
        }
        graph.add_node(&unit_name);
        if let Some(where_path) = &parsed.mount_where {
            let _ = mount_point_to_unit.insert(where_path.clone(), unit_name.clone());
            if let Some(what_raw) = &parsed.mount_what {
                let normalized_what = normalize_fstab_device(what_raw);
                if where_path != "/" && is_udev_managed_device(&normalized_what) {
                    let dev_unit = systemd_escape_device_path(&normalized_what);
                    graph.add_edge(
                        "systemd-udevd.service",
                        &dev_unit,
                        format!("udev populates '{what_raw}' for mount unit '{unit_name}'"),
                    );
                    graph.add_edge(
                        &dev_unit,
                        &unit_name,
                        format!("mount unit '{unit_name}' waits for device '{dev_unit}'"),
                    );
                }
            }
            let fs_type = parsed.mount_type.as_deref().unwrap_or("");
            let is_net = is_network_filesystem(fs_type, &parsed.mount_options);
            if where_path != "/" && parsed.default_dependencies && !is_net {
                graph.add_edge(
                    &unit_name,
                    "local-fs.target",
                    format!("mount unit '{unit_name}' DefaultDependencies Before=local-fs.target"),
                );
            }
        }
    }

    // 3. Add explicit unit ordering edges (`Before=`, `After=`, `RequiresMountsFor=`, defaults).
    for (raw_unit_name, parsed) in &loaded.units {
        let unit_name = resolve_unit_alias(raw_unit_name, aliases);
        if masked_units.contains(&unit_name) {
            continue;
        }
        graph.add_node(&unit_name);

        for raw_target in &parsed.before {
            let target = resolve_unit_alias(raw_target, aliases);
            if !masked_units.contains(&target) {
                graph.add_edge(
                    &unit_name,
                    &target,
                    format!("{unit_name} declares Before={raw_target}"),
                );
            }
        }

        for raw_dep in &parsed.after {
            let dep = resolve_unit_alias(raw_dep, aliases);
            if !masked_units.contains(&dep) {
                graph.add_edge(
                    &dep,
                    &unit_name,
                    format!("{unit_name} declares After={raw_dep}"),
                );
            }
        }

        for req_path in &parsed.requires_mounts_for {
            let mut matched_any = false;
            for ancestor in ancestor_mount_paths(req_path) {
                if let Some(mount_unit) = mount_point_to_unit.get(&ancestor) {
                    if !masked_units.contains(mount_unit) {
                        graph.add_edge(
                            mount_unit,
                            &unit_name,
                            format!(
                                "{unit_name} declares RequiresMountsFor={req_path} -> {mount_unit}"
                            ),
                        );
                    }
                    matched_any = true;
                }
            }
            if !matched_any {
                let normalized = normalize_mount_path(req_path);
                if normalized != "/" {
                    let inferred_mount =
                        resolve_unit_alias(&systemd_escape_mount_path(&normalized), aliases);
                    if !masked_units.contains(&inferred_mount) {
                        graph.add_edge(
                            &inferred_mount,
                            &unit_name,
                            format!(
                                "{unit_name} declares RequiresMountsFor={req_path} -> {inferred_mount}"
                            ),
                        );
                    }
                }
            }
        }

        if parsed.default_dependencies {
            if unit_name.ends_with(".service") && !is_early_boot_core_service(&unit_name) {
                graph.add_edge(
                    "sysinit.target",
                    &unit_name,
                    format!("{unit_name} DefaultDependencies=yes implies After=sysinit.target"),
                );
                graph.add_edge(
                    "basic.target",
                    &unit_name,
                    format!("{unit_name} DefaultDependencies=yes implies After=basic.target"),
                );
            } else if unit_name.ends_with(".socket") {
                graph.add_edge(
                    "sysinit.target",
                    &unit_name,
                    format!("{unit_name} DefaultDependencies=yes implies After=sysinit.target"),
                );
                graph.add_edge(
                    &unit_name,
                    "sockets.target",
                    format!("{unit_name} DefaultDependencies=yes implies Before=sockets.target"),
                );
                graph.add_edge(
                    "sockets.target",
                    "basic.target",
                    "systemd core target ordering (sockets -> basic)",
                );
            }
        }
    }

    graph
}

fn domain_blake3_canonical_json(
    domain: &str,
    value: &serde_json::Value,
) -> Result<String, AspenBridgeError> {
    let canonical = try_canonical_python_json_string(value).map_err(|err| {
        AspenBridgeError::CanonicalJsonFailed {
            detail: err.to_string(),
        }
    })?;
    let mut hasher = blake3::Hasher::new();
    hasher.update(domain.as_bytes());
    hasher.update(b"\0");
    hasher.update(canonical.as_bytes());
    Ok(hasher.finalize().to_hex().to_string())
}

fn compute_dag_proof_digest(report: &SystemdDagReport) -> String {
    let payload = serde_json::json!({
        "schema": report.schema,
        "passed": report.passed,
        "units_parsed": report.units_parsed,
        "fstab_mounts_parsed": report.fstab_mounts_parsed,
        "node_count": report.node_count,
        "edge_count": report.edge_count,
        "masked_units": report.masked_units,
        "cycles": report.cycles,
        "errors": report.errors,
    });
    domain_blake3_canonical_json(SYSTEMD_DAG_PROOF_DOMAIN, &payload).unwrap_or_else(|_| {
        let mut hasher = blake3::Hasher::new();
        hasher.update(SYSTEMD_DAG_PROOF_DOMAIN.as_bytes());
        hasher.update(b"\0fallback");
        hasher.finalize().to_hex().to_string()
    })
}

fn finalize_dag_report(loaded: &LoadedGenerationUnits) -> SystemdDagReport {
    let graph = build_systemd_ordering_graph(loaded);
    let cycles = graph.detect_cycles();
    let kahn_blocked = graph.kahn_blocked_count();
    let mut errors = loaded.errors.clone();
    if kahn_blocked > 0 && cycles.is_empty() {
        errors.push(format!(
            "Kahn topological sort detected {kahn_blocked} cyclic/blocked node(s) without SCC witness"
        ));
    }

    let masked_units: Vec<String> = loaded.masked_units.iter().cloned().collect();
    let total_units = loaded
        .units
        .len()
        .saturating_add(loaded.template_sources.len());
    let units_parsed = u64::try_from(total_units).unwrap_or(u64::MAX);
    let fstab_mounts_parsed = u64::try_from(loaded.fstab_mounts.len()).unwrap_or(u64::MAX);
    let node_count = u64::try_from(graph.nodes.len()).unwrap_or(u64::MAX);
    let edge_count = u64::try_from(graph.edge_count()).unwrap_or(u64::MAX);
    let passed = cycles.is_empty() && errors.is_empty();
    let mut report = SystemdDagReport {
        schema: SYSTEMD_DAG_REPORT_SCHEMA.to_owned(),
        passed,
        units_parsed,
        fstab_mounts_parsed,
        node_count,
        edge_count,
        masked_units,
        cycles,
        errors,
        proof_digest_blake3: String::new(),
    };
    report.proof_digest_blake3 = compute_dag_proof_digest(&report);
    report
}

/// Statically parse systemd units, drop-ins, aliases, templates, and `/etc/fstab` in
/// `generation_dir` and run iterative Tarjan SCC + Kahn cycle detection to prove the
/// boot ordering DAG is acyclic.
#[must_use]
pub fn verify_systemd_unit_dag(generation_dir: &Path) -> SystemdDagReport {
    let loaded = load_systemd_units_and_fstab(generation_dir);
    finalize_dag_report(&loaded)
}

// ---------------------------------------------------------------------------
// 2. Generation Preflight, Content Binding, Strict Ed25519 Auth & Aspen Wire Adapter
// ---------------------------------------------------------------------------

/// Result of one named generation preflight invariant check.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PreflightCheckResult {
    pub check_id: String,
    pub passed: bool,
    pub detail: String,
}

/// Optional metadata attached when emitting a [`FleetPromotionProofBundle`].
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct PreflightOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_override: Option<String>,
    #[serde(default)]
    pub epoch: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qemu_gate_receipt_digest: Option<String>,
}

/// Deterministic content-bound, BLAKE3-addressed, Ed25519-signable promotion proof bundle
/// produced by Kiln's static systemd DAG + preflight verifiers.
///
/// Use [`FleetPromotionProofBundle::to_aspen_world_promotion_wire`] to adapt a verified
/// Kiln proof bundle into Aspen's `molten-fleet-world` JSON wire format.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FleetPromotionProofBundle {
    pub schema: String,
    pub host: String,
    pub epoch: u64,
    /// Canonicalized absolute path to the verified generation directory.
    pub generation_path: String,
    /// Domain-separated BLAKE3 digest over all parsed systemd units, drop-ins, masks,
    /// `/etc/fstab`, `sshd_config`, `artifacts.plan`, and `boot-bless-policy.json`.
    pub generation_content_blake3: String,
    pub systemd_dag_passed: bool,
    pub systemd_dag_proof_digest: String,
    pub config_preflight_passed: bool,
    pub config_preflight_proof_digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qemu_gate_receipt_digest: Option<String>,
    pub bundle_blake3: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signer_public_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature_ed25519: Option<String>,
}

/// Explicit wire adapter mirroring Aspen `molten_fleet_world::QemuGateReceipt`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AspenQemuGateReceiptWire {
    pub receipt_digest: String,
    pub gates_passed_mask: u16,
}

/// Explicit wire adapter mirroring Aspen `molten_fleet_world::PromotionProofBundleInput`
/// (`blake3:`-prefixed digests, strict single-step `target_epoch == expected_current_epoch + 1`,
/// and QEMU Gate 1–11 mask `0x07FF`).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AspenWorldPromotionWireBundle {
    pub target_host: String,
    pub candidate_generation_id: String,
    pub candidate_generation_seq: u64,
    pub candidate_generation_digest: String,
    pub expected_current_epoch: u64,
    pub target_epoch: u64,
    pub systemd_dag_cycle_free_proof: String,
    pub config_preflight_proof: String,
    pub qemu_gate_receipt: AspenQemuGateReceiptWire,
}

/// Combined static systemd DAG + generation configuration preflight report.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct GenerationPreflightReport {
    pub schema: String,
    pub passed: bool,
    pub host: String,
    pub dag_report: SystemdDagReport,
    pub checks: Vec<PreflightCheckResult>,
    pub preflight_proof_digest: String,
    pub proof_bundle: FleetPromotionProofBundle,
}

#[derive(Debug, Deserialize)]
struct BootBlessWatchdogConfig {
    runtime_watchdog_sec: Option<String>,
    reboot_watchdog_sec: Option<String>,
    kexec_watchdog_sec: Option<String>,
}

#[derive(Debug, Deserialize)]
struct BootBlessPolicyDoc {
    schema: Option<String>,
    host: Option<String>,
    watchdog: Option<BootBlessWatchdogConfig>,
}

fn parse_sshd_host_keys(raw: &str) -> Vec<String> {
    let mut keys = Vec::new();
    for raw_line in raw.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let (directive, rest) = if let Some((k, v)) = trimmed.split_once('=') {
            (k.trim(), v.trim())
        } else {
            let mut parts = trimmed.splitn(2, |c: char| c.is_ascii_whitespace());
            let Some(k) = parts.next() else {
                continue;
            };
            let v = parts.next().unwrap_or("").trim();
            (k, v)
        };
        if directive.eq_ignore_ascii_case("HostKey") {
            let token = rest
                .split_ascii_whitespace()
                .next()
                .unwrap_or("")
                .trim_matches('"')
                .trim_matches('\'');
            if !token.is_empty() {
                keys.push(token.to_owned());
            }
        }
    }
    keys
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct DeclaredArtifactEntry {
    artifact_ref: String,
    target_path: String,
}

fn parse_artifacts_plan(raw: &str) -> Vec<DeclaredArtifactEntry> {
    let mut entries = Vec::new();
    for raw_line in raw.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let tokens: Vec<&str> = trimmed.split_ascii_whitespace().collect();
        let artifact_ref = tokens.first().copied().unwrap_or("").to_owned();
        let target_path = tokens
            .get(2)
            .copied()
            .filter(|t| t.starts_with('/'))
            .or_else(|| {
                tokens
                    .iter()
                    .copied()
                    .find(|t| t.starts_with("/run/artifacts/"))
            })
            .unwrap_or("")
            .to_owned();
        if !artifact_ref.is_empty() || !target_path.is_empty() {
            entries.push(DeclaredArtifactEntry {
                artifact_ref,
                target_path,
            });
        }
    }
    entries
}

fn check_sshd_host_keys(
    generation_dir: &Path,
    content_entries: &mut BTreeMap<String, Vec<u8>>,
) -> PreflightCheckResult {
    let sshd_config_path = generation_dir.join("etc/ssh/sshd_config");
    let mut host_keys = Vec::new();

    if sshd_config_path.exists() {
        match read_bounded_utf8_allowing_unit_symlink(&sshd_config_path, MAX_CONFIG_FILE_BYTES) {
            Ok(content) => {
                let _ = content_entries.insert(
                    "etc/ssh/sshd_config".to_owned(),
                    content.as_bytes().to_vec(),
                );
                host_keys.extend(parse_sshd_host_keys(&content));
            }
            Err(err) => {
                return PreflightCheckResult {
                    check_id: "sshd_host_keys".to_owned(),
                    passed: false,
                    detail: format!("failed to read etc/ssh/sshd_config: {err}"),
                };
            }
        }
    }

    let sshd_dropin_dir = generation_dir.join("etc/ssh/sshd_config.d");
    if sshd_dropin_dir.is_dir() {
        match fs::read_dir(&sshd_dropin_dir) {
            Ok(entries) => {
                let mut files: Vec<PathBuf> = Vec::new();
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.extension().and_then(std::ffi::OsStr::to_str) == Some("conf")
                        && path.is_file()
                    {
                        files.push(path);
                    }
                }
                files.sort();
                for conf_path in files {
                    match read_bounded_utf8_allowing_unit_symlink(&conf_path, MAX_CONFIG_FILE_BYTES)
                    {
                        Ok(content) => {
                            if let Some(fname) =
                                conf_path.file_name().and_then(std::ffi::OsStr::to_str)
                            {
                                let _ = content_entries.insert(
                                    format!("etc/ssh/sshd_config.d/{fname}"),
                                    content.as_bytes().to_vec(),
                                );
                            }
                            host_keys.extend(parse_sshd_host_keys(&content));
                        }
                        Err(err) => {
                            return PreflightCheckResult {
                                check_id: "sshd_host_keys".to_owned(),
                                passed: false,
                                detail: format!("failed to read '{}': {err}", conf_path.display()),
                            };
                        }
                    }
                }
            }
            Err(err) => {
                return PreflightCheckResult {
                    check_id: "sshd_host_keys".to_owned(),
                    passed: false,
                    detail: format!("failed to list etc/ssh/sshd_config.d: {err}"),
                };
            }
        }
    }

    let artifacts_plan_path = generation_dir.join("artifacts.plan");
    let plan_entries = if artifacts_plan_path.exists() {
        match read_bounded_utf8_allowing_unit_symlink(&artifacts_plan_path, MAX_CONFIG_FILE_BYTES) {
            Ok(raw) => {
                let _ =
                    content_entries.insert("artifacts.plan".to_owned(), raw.as_bytes().to_vec());
                parse_artifacts_plan(&raw)
            }
            Err(err) => {
                return PreflightCheckResult {
                    check_id: "sshd_host_keys".to_owned(),
                    passed: false,
                    detail: format!("failed to read artifacts.plan: {err}"),
                };
            }
        }
    } else {
        Vec::new()
    };

    let artifact_host_keys: Vec<&String> = host_keys
        .iter()
        .filter(|path| path.starts_with("/run/artifacts/"))
        .collect();
    if artifact_host_keys.is_empty() {
        return PreflightCheckResult {
            check_id: "sshd_host_keys".to_owned(),
            passed: true,
            detail: format!(
                "checked {} HostKey directive(s); none depend on /run/artifacts",
                host_keys.len()
            ),
        };
    }

    let mut missing = Vec::new();
    for key_path in &artifact_host_keys {
        let is_openssh_artifact = key_path.starts_with("/run/artifacts/openssh/");
        let declared = plan_entries.iter().any(|entry| {
            entry.target_path == **key_path
                && (!is_openssh_artifact
                    || entry.artifact_ref.starts_with("openssh/")
                    || entry.artifact_ref == "openssh")
        });
        if !declared {
            missing.push((*key_path).clone());
        }
    }

    if missing.is_empty() {
        PreflightCheckResult {
            check_id: "sshd_host_keys".to_owned(),
            passed: true,
            detail: format!(
                "all {} /run/artifacts HostKey path(s) declared in artifacts.plan",
                artifact_host_keys.len()
            ),
        }
    } else {
        let plan_state = if plan_entries.is_empty() {
            "artifacts.plan is empty or missing"
        } else {
            "missing matching declaration in artifacts.plan"
        };
        PreflightCheckResult {
            check_id: "sshd_host_keys".to_owned(),
            passed: false,
            detail: format!(
                "sshd_config HostKey path(s) [{}] not provisioned ({plan_state})",
                missing.join(", ")
            ),
        }
    }
}

fn exec_start_has_authority_key_flag(exec_lines: &[String]) -> bool {
    for line in exec_lines {
        let tokens = split_systemd_tokens(line);
        let mut idx = 0usize;
        while let Some(tok) = tokens.get(idx) {
            if let Some(val) = tok.strip_prefix("--authority-key=")
                && !val.is_empty()
            {
                return true;
            }
            if let Some(val) = tok.strip_prefix("--authority-keys-file=")
                && !val.is_empty()
            {
                return true;
            }
            if (tok == "--authority-key" || tok == "--authority-keys-file")
                && let Some(next_val) = tokens.get(idx.saturating_add(1))
                && !next_val.is_empty()
                && !next_val.starts_with('-')
            {
                return true;
            }
            idx = idx.saturating_add(1);
        }
    }
    false
}

fn check_onixos_converged_authority(loaded: &LoadedGenerationUnits) -> PreflightCheckResult {
    const UNIT_NAME: &str = "onixos-converged.service";
    let canonical = resolve_unit_alias(UNIT_NAME, &loaded.unit_aliases);
    if loaded.masked_units.contains(&canonical) {
        return PreflightCheckResult {
            check_id: "onixos_converged_authority".to_owned(),
            passed: true,
            detail: "onixos-converged.service is masked (/dev/null)".to_owned(),
        };
    }
    let Some(unit) = loaded.units.get(&canonical) else {
        return PreflightCheckResult {
            check_id: "onixos_converged_authority".to_owned(),
            passed: true,
            detail: "onixos-converged.service is not enabled in generation".to_owned(),
        };
    };
    if unit.exec_start.is_empty() {
        return PreflightCheckResult {
            check_id: "onixos_converged_authority".to_owned(),
            passed: false,
            detail: "onixos-converged.service is enabled but missing ExecStart=".to_owned(),
        };
    }
    if exec_start_has_authority_key_flag(&unit.exec_start) {
        PreflightCheckResult {
            check_id: "onixos_converged_authority".to_owned(),
            passed: true,
            detail:
                "onixos-converged.service ExecStart configures --authority-key or --authority-keys-file"
                    .to_owned(),
        }
    } else {
        PreflightCheckResult {
            check_id: "onixos_converged_authority".to_owned(),
            passed: false,
            detail:
                "onixos-converged.service ExecStart is missing --authority-key or --authority-keys-file"
                    .to_owned(),
        }
    }
}

fn check_nix_gc_masked(generation_dir: &Path) -> PreflightCheckResult {
    let required_masked = ["nix-gc.service", "nix-gc.timer"];
    let mut problems = Vec::new();
    for unit_name in required_masked {
        let unit_path = generation_dir.join("etc/systemd/system").join(unit_name);
        match fs::symlink_metadata(&unit_path) {
            Ok(meta) => {
                if !meta.file_type().is_symlink() {
                    problems.push(format!(
                        "{unit_name} exists but is not a symlink to /dev/null"
                    ));
                } else {
                    match fs::read_link(&unit_path) {
                        Ok(target) if target == Path::new("/dev/null") => {}
                        Ok(target) => problems.push(format!(
                            "{unit_name} symlinks to '{}' instead of /dev/null",
                            target.display()
                        )),
                        Err(err) => problems.push(format!(
                            "failed to read symlink target for {unit_name}: {err}"
                        )),
                    }
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                problems.push(format!(
                    "{unit_name} is not masked (missing symlink to /dev/null)"
                ));
            }
            Err(err) => {
                problems.push(format!("failed to stat {unit_name}: {err}"));
            }
        }
    }

    if problems.is_empty() {
        PreflightCheckResult {
            check_id: "nix_gc_masked".to_owned(),
            passed: true,
            detail: "nix-gc.service and nix-gc.timer are both masked to /dev/null".to_owned(),
        }
    } else {
        PreflightCheckResult {
            check_id: "nix_gc_masked".to_owned(),
            passed: false,
            detail: problems.join("; "),
        }
    }
}

fn check_boot_bless_policy(
    generation_dir: &Path,
    content_entries: &mut BTreeMap<String, Vec<u8>>,
) -> (PreflightCheckResult, Option<String>) {
    let policy_path = generation_dir.join("etc/onix/boot-bless-policy.json");
    let raw = match read_bounded_utf8_allowing_unit_symlink(&policy_path, MAX_CONFIG_FILE_BYTES) {
        Ok(content) => {
            let _ = content_entries.insert(
                "etc/onix/boot-bless-policy.json".to_owned(),
                content.as_bytes().to_vec(),
            );
            content
        }
        Err(err) => {
            return (
                PreflightCheckResult {
                    check_id: "boot_bless_watchdog".to_owned(),
                    passed: false,
                    detail: format!("failed to read etc/onix/boot-bless-policy.json: {err}"),
                },
                None,
            );
        }
    };

    let doc: BootBlessPolicyDoc = match serde_json::from_str(&raw) {
        Ok(parsed) => parsed,
        Err(err) => {
            return (
                PreflightCheckResult {
                    check_id: "boot_bless_watchdog".to_owned(),
                    passed: false,
                    detail: format!("invalid JSON in etc/onix/boot-bless-policy.json: {err}"),
                },
                None,
            );
        }
    };

    let detected_host = doc.host.clone().filter(|h| !h.trim().is_empty());
    let mut problems = Vec::new();
    match doc.schema.as_deref() {
        Some(BOOT_BLESS_POLICY_SCHEMA) => {}
        Some(other) => problems.push(format!(
            "schema '{other}' does not match expected '{BOOT_BLESS_POLICY_SCHEMA}'"
        )),
        None => problems.push(format!(
            "missing required schema '{BOOT_BLESS_POLICY_SCHEMA}'"
        )),
    }

    match doc.watchdog {
        Some(wd) => {
            if wd.runtime_watchdog_sec.as_deref() != Some(EXPECTED_RUNTIME_WATCHDOG_SEC) {
                problems.push(format!(
                    "runtime_watchdog_sec={:?} (expected '{EXPECTED_RUNTIME_WATCHDOG_SEC}')",
                    wd.runtime_watchdog_sec
                ));
            }
            if wd.reboot_watchdog_sec.as_deref() != Some(EXPECTED_REBOOT_WATCHDOG_SEC) {
                problems.push(format!(
                    "reboot_watchdog_sec={:?} (expected '{EXPECTED_REBOOT_WATCHDOG_SEC}')",
                    wd.reboot_watchdog_sec
                ));
            }
            if wd.kexec_watchdog_sec.as_deref() != Some(EXPECTED_KEXEC_WATCHDOG_SEC) {
                problems.push(format!(
                    "kexec_watchdog_sec={:?} (expected '{EXPECTED_KEXEC_WATCHDOG_SEC}')",
                    wd.kexec_watchdog_sec
                ));
            }
        }
        None => {
            problems.push("missing required 'watchdog' object".to_owned());
        }
    }

    let result = if problems.is_empty() {
        PreflightCheckResult {
            check_id: "boot_bless_watchdog".to_owned(),
            passed: true,
            detail: format!(
                "boot-bless-policy.json watchdog verified ({EXPECTED_RUNTIME_WATCHDOG_SEC}/{EXPECTED_REBOOT_WATCHDOG_SEC}/{EXPECTED_KEXEC_WATCHDOG_SEC})"
            ),
        }
    } else {
        PreflightCheckResult {
            check_id: "boot_bless_watchdog".to_owned(),
            passed: false,
            detail: problems.join("; "),
        }
    };

    (result, detected_host)
}

fn compute_content_entries_blake3(entries: &BTreeMap<String, Vec<u8>>) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(GENERATION_CONTENT_DIGEST_DOMAIN.as_bytes());
    hasher.update(b"\0");
    let count_u64 = u64::try_from(entries.len()).unwrap_or(u64::MAX);
    hasher.update(&count_u64.to_le_bytes());
    for (rel_path, bytes) in entries {
        let path_len = u64::try_from(rel_path.len()).unwrap_or(u64::MAX);
        hasher.update(&path_len.to_le_bytes());
        hasher.update(rel_path.as_bytes());
        let body_len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        hasher.update(&body_len.to_le_bytes());
        hasher.update(bytes);
    }
    hasher.finalize().to_hex().to_string()
}

/// Compute the canonical content BLAKE3 digest of all systemd unit, drop-in, mask,
/// `/etc/fstab`, `sshd_config`, `artifacts.plan`, and `boot-bless-policy.json` inputs
/// inside `generation_dir`.
#[must_use]
pub fn compute_generation_content_blake3(generation_dir: &Path) -> String {
    let mut loaded = load_systemd_units_and_fstab(generation_dir);
    let _ = check_sshd_host_keys(generation_dir, &mut loaded.raw_content_entries);
    let _ = check_boot_bless_policy(generation_dir, &mut loaded.raw_content_entries);
    compute_content_entries_blake3(&loaded.raw_content_entries)
}

fn detect_generation_host(generation_dir: &Path, policy_host: Option<String>) -> String {
    if let Some(host) = policy_host
        && is_valid_host_identifier(&host)
    {
        return host;
    }
    let hostname_path = generation_dir.join("etc/hostname");
    if let Ok(raw) = read_bounded_utf8_allowing_unit_symlink(&hostname_path, 256) {
        let trimmed = raw.trim();
        if is_valid_host_identifier(trimmed) {
            return trimmed.to_owned();
        }
    }
    "unknown".to_owned()
}

fn is_valid_host_identifier(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= MAX_HOST_NAME_BYTES
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        && !host.starts_with('.')
        && !host.contains("..")
}

fn is_non_zero_blake3_hex(digest: &str) -> bool {
    is_canonical_blake3_hex(digest) && digest != GENESIS_WORLD_HEAD_BLAKE3
}

fn validate_canonical_generation_path(raw: &str) -> Result<(), AspenBridgeError> {
    if raw.trim().is_empty() || raw.bytes().any(|b| b.is_ascii_control()) {
        return Err(AspenBridgeError::ProofVerificationFailed {
            reason: "generation_path is empty or contains control characters".to_owned(),
        });
    }
    let path = Path::new(raw);
    if !path.is_absolute() {
        return Err(AspenBridgeError::ProofVerificationFailed {
            reason: format!("generation_path '{raw}' must be an absolute canonical path"),
        });
    }
    for comp in path.components() {
        if matches!(comp, Component::ParentDir | Component::CurDir) {
            return Err(AspenBridgeError::ProofVerificationFailed {
                reason: format!("generation_path '{raw}' must not contain '.' or '..' components"),
            });
        }
    }
    Ok(())
}

/// Strictly parse a canonical lowercase 64-hex Ed25519 verifying key, rejecting
/// small-order / weak public keys fail-closed.
///
/// # Errors
/// Returns [`AspenBridgeError`] if malformed, invalid curve point, or weak.
pub fn parse_strict_ed25519_public_key_hex(
    hex_str: &str,
    field: &str,
) -> Result<VerifyingKey, AspenBridgeError> {
    let vk = parse_ed25519_public_key_hex(hex_str, field).map_err(|err| {
        AspenBridgeError::SignatureVerificationFailed {
            reason: err.to_string(),
        }
    })?;
    if vk.is_weak() {
        return Err(AspenBridgeError::WeakSigningKey {
            field: field.to_owned(),
        });
    }
    Ok(vk)
}

/// Load a 32-byte Ed25519 signing seed from a regular non-symlink file (either raw
/// 32 bytes or trimmed lowercase 64-hex text).
///
/// # Errors
/// Returns [`AspenBridgeError`] on I/O, symlink, size, or seed-format failure.
pub fn load_ed25519_signing_key_file(path: &Path) -> Result<SigningKey, AspenBridgeError> {
    let raw = read_bounded_regular_bytes(path, MAX_SIGNING_KEY_FILE_BYTES)?;
    if raw.len() == 32 {
        let mut seed = [0u8; 32];
        seed.copy_from_slice(&raw);
        let key = SigningKey::from_bytes(&seed);
        if key.verifying_key().is_weak() {
            return Err(AspenBridgeError::WeakSigningKey {
                field: path.display().to_string(),
            });
        }
        return Ok(key);
    }
    let text = String::from_utf8(raw).map_err(|err| AspenBridgeError::Io {
        path: path.display().to_string(),
        detail: format!("signing key file is neither 32 raw bytes nor valid UTF-8 hex: {err}"),
    })?;
    let trimmed = text.trim();
    let Some(seed) = decode_hex_32_lower(trimmed) else {
        return Err(AspenBridgeError::SignatureVerificationFailed {
            reason: format!(
                "signing key file '{}' must contain 32 raw bytes or canonical lowercase 64-hex seed",
                path.display()
            ),
        });
    };
    let key = SigningKey::from_bytes(&seed);
    if key.verifying_key().is_weak() {
        return Err(AspenBridgeError::WeakSigningKey {
            field: path.display().to_string(),
        });
    }
    Ok(key)
}

/// Compute the deterministic domain-separated BLAKE3 digest for a [`FleetPromotionProofBundle`].
///
/// # Errors
/// Returns [`AspenBridgeError::CanonicalJsonFailed`] if canonical JSON encoding fails.
pub fn compute_promotion_proof_bundle_blake3(
    bundle: &FleetPromotionProofBundle,
) -> Result<String, AspenBridgeError> {
    let mut payload = serde_json::json!({
        "schema": bundle.schema,
        "host": bundle.host,
        "epoch": bundle.epoch,
        "generation_path": bundle.generation_path,
        "generation_content_blake3": bundle.generation_content_blake3,
        "systemd_dag_passed": bundle.systemd_dag_passed,
        "systemd_dag_proof_digest": bundle.systemd_dag_proof_digest,
        "config_preflight_passed": bundle.config_preflight_passed,
        "config_preflight_proof_digest": bundle.config_preflight_proof_digest,
    });
    if let Some(qemu_digest) = &bundle.qemu_gate_receipt_digest
        && let Some(map) = payload.as_object_mut()
    {
        let _ = map.insert(
            "qemu_gate_receipt_digest".to_owned(),
            serde_json::Value::String(qemu_digest.clone()),
        );
    }
    domain_blake3_canonical_json(FLEET_PROMOTION_PROOF_DOMAIN, &payload)
}

/// Attach a deterministic Ed25519 signature over the bundle's verified `bundle_blake3` digest.
///
/// # Errors
/// Returns [`AspenBridgeError`] if the bundle digest cannot be computed or the key is weak.
pub fn sign_promotion_proof_bundle(
    bundle: &FleetPromotionProofBundle,
    signing_key: &SigningKey,
) -> Result<FleetPromotionProofBundle, AspenBridgeError> {
    if signing_key.verifying_key().is_weak() {
        return Err(AspenBridgeError::WeakSigningKey {
            field: "signing_key".to_owned(),
        });
    }
    let mut signed = bundle.clone();
    let digest = compute_promotion_proof_bundle_blake3(&signed)?;
    signed.bundle_blake3 = digest.clone();

    let message = promotion_signature_message(&digest);
    let sig = signing_key.sign(&message);
    let pk_hex = encode_hex_lower(&signing_key.verifying_key().to_bytes());
    let sig_hex = encode_hex_lower(&sig.to_bytes());

    signed.signer_public_key = Some(pk_hex);
    signed.signature_ed25519 = Some(sig_hex);
    Ok(signed)
}

fn promotion_signature_message(bundle_blake3: &str) -> Vec<u8> {
    let mut msg = Vec::with_capacity(FLEET_PROMOTION_PROOF_DOMAIN.len() + 1 + bundle_blake3.len());
    msg.extend_from_slice(FLEET_PROMOTION_PROOF_DOMAIN.as_bytes());
    msg.push(0);
    msg.extend_from_slice(bundle_blake3.as_bytes());
    msg
}

fn constant_time_eq_bytes(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn verify_promotion_proof_bundle_structure_and_digest(
    bundle: &FleetPromotionProofBundle,
) -> Result<(), AspenBridgeError> {
    if bundle.schema != FLEET_PROMOTION_PROOF_BUNDLE_SCHEMA {
        return Err(AspenBridgeError::InvalidSchema {
            expected: FLEET_PROMOTION_PROOF_BUNDLE_SCHEMA.to_owned(),
            actual: bundle.schema.clone(),
        });
    }
    if !is_valid_host_identifier(&bundle.host) {
        return Err(AspenBridgeError::InvalidHostName {
            host: bundle.host.clone(),
        });
    }
    validate_canonical_generation_path(&bundle.generation_path)?;
    if !is_non_zero_blake3_hex(&bundle.generation_content_blake3) {
        return Err(AspenBridgeError::InvalidDigest {
            field: "generation_content_blake3".to_owned(),
        });
    }
    if !is_non_zero_blake3_hex(&bundle.systemd_dag_proof_digest) {
        return Err(AspenBridgeError::InvalidDigest {
            field: "systemd_dag_proof_digest".to_owned(),
        });
    }
    if !is_non_zero_blake3_hex(&bundle.config_preflight_proof_digest) {
        return Err(AspenBridgeError::InvalidDigest {
            field: "config_preflight_proof_digest".to_owned(),
        });
    }
    if let Some(qemu_digest) = &bundle.qemu_gate_receipt_digest
        && !is_non_zero_blake3_hex(qemu_digest)
    {
        return Err(AspenBridgeError::InvalidDigest {
            field: "qemu_gate_receipt_digest".to_owned(),
        });
    }
    if !is_non_zero_blake3_hex(&bundle.bundle_blake3) {
        return Err(AspenBridgeError::InvalidDigest {
            field: "bundle_blake3".to_owned(),
        });
    }

    let expected_blake3 = compute_promotion_proof_bundle_blake3(bundle)?;
    if !constant_time_eq_bytes(expected_blake3.as_bytes(), bundle.bundle_blake3.as_bytes()) {
        return Err(AspenBridgeError::ProofDigestMismatch {
            expected: expected_blake3,
            actual: bundle.bundle_blake3.clone(),
        });
    }

    if !bundle.systemd_dag_passed {
        return Err(AspenBridgeError::ProofVerificationFailed {
            reason: "systemd_dag_passed is false".to_owned(),
        });
    }
    if !bundle.config_preflight_passed {
        return Err(AspenBridgeError::ProofVerificationFailed {
            reason: "config_preflight_passed is false".to_owned(),
        });
    }
    Ok(())
}

/// Fail-closed, cryptographically authenticated verification of a [`FleetPromotionProofBundle`].
///
/// Requires:
/// 1. Non-empty `trusted_signers` set of valid non-weak 64-hex Ed25519 verifying keys.
/// 2. Valid schema, host identifier, canonical absolute `generation_path`, non-zero
///    `generation_content_blake3`, and constant-time verified `bundle_blake3`.
/// 3. Both `systemd_dag_passed` and `config_preflight_passed` equal `true`.
/// 4. Present `signer_public_key` ∈ `trusted_signers` AND strict Ed25519 signature
///    (`VerifyingKey::verify_strict`) over `(FLEET_PROMOTION_PROOF_DOMAIN || "\0" || bundle_blake3)`.
///
/// # Errors
/// Returns [`AspenBridgeError`] on unsigned bundles, untrusted/weak signers, malleable or
/// invalid signatures, tampered digests, or failed gate flags.
pub fn verify_promotion_proof_bundle(
    bundle: &FleetPromotionProofBundle,
    trusted_signers: &BTreeSet<String>,
) -> Result<(), AspenBridgeError> {
    if trusted_signers.is_empty() {
        return Err(AspenBridgeError::NoTrustedSigners);
    }
    for key_hex in trusted_signers {
        let _vk = parse_strict_ed25519_public_key_hex(key_hex, "trusted_signers")?;
    }

    verify_promotion_proof_bundle_structure_and_digest(bundle)?;

    let (Some(pk_hex), Some(sig_hex)) = (&bundle.signer_public_key, &bundle.signature_ed25519)
    else {
        return Err(AspenBridgeError::SignatureVerificationFailed {
            reason: "unsigned promotion proof bundle rejected; trusted Ed25519 signature required"
                .to_owned(),
        });
    };

    let vk = parse_strict_ed25519_public_key_hex(pk_hex, "signer_public_key")?;
    if !trusted_signers.contains(pk_hex) {
        return Err(AspenBridgeError::UntrustedSigner {
            signer_public_key: pk_hex.clone(),
        });
    }
    let Some(sig_bytes) = decode_hex_64_lower(sig_hex) else {
        return Err(AspenBridgeError::SignatureVerificationFailed {
            reason: "signature_ed25519 must be canonical lowercase 128-hex".to_owned(),
        });
    };
    let signature = Signature::from_bytes(&sig_bytes);
    let message = promotion_signature_message(&bundle.bundle_blake3);
    vk.verify_strict(&message, &signature).map_err(|err| {
        AspenBridgeError::SignatureVerificationFailed {
            reason: format!("strict Ed25519 verification failed: {err}"),
        }
    })?;

    Ok(())
}

/// Unauthenticated **integrity-only** check of a [`FleetPromotionProofBundle`].
///
/// Verifies schema, canonical path, non-zero digests, constant-time `bundle_blake3`,
/// gate pass flags, and (if a signature happens to be attached) rejects malformed/weak
/// signatures via `verify_strict` — but does **NOT** authenticate signer identity against
/// any trusted authority set. Callers MUST label results as `INTEGRITY-ONLY (UNAUTHENTICATED)`.
///
/// # Errors
/// Returns [`AspenBridgeError`] if structure, digest, gate status, or attached signature is invalid.
pub fn verify_promotion_proof_bundle_integrity_only(
    bundle: &FleetPromotionProofBundle,
) -> Result<(), AspenBridgeError> {
    verify_promotion_proof_bundle_structure_and_digest(bundle)?;
    match (&bundle.signer_public_key, &bundle.signature_ed25519) {
        (Some(pk_hex), Some(sig_hex)) => {
            let vk = parse_strict_ed25519_public_key_hex(pk_hex, "signer_public_key")?;
            let Some(sig_bytes) = decode_hex_64_lower(sig_hex) else {
                return Err(AspenBridgeError::SignatureVerificationFailed {
                    reason: "signature_ed25519 must be canonical lowercase 128-hex".to_owned(),
                });
            };
            let signature = Signature::from_bytes(&sig_bytes);
            let message = promotion_signature_message(&bundle.bundle_blake3);
            vk.verify_strict(&message, &signature).map_err(|err| {
                AspenBridgeError::SignatureVerificationFailed {
                    reason: format!("strict Ed25519 verification failed: {err}"),
                }
            })?;
        }
        (None, None) => {}
        _ => {
            return Err(AspenBridgeError::SignatureVerificationFailed {
                reason:
                    "signer_public_key and signature_ed25519 must both be present or both absent"
                        .to_owned(),
            });
        }
    }
    Ok(())
}

/// Verify a [`FleetPromotionProofBundle`] with trusted Ed25519 authentication AND re-hash
/// `generation_dir` to prove its parsed units, drop-ins, `/etc/fstab`, `sshd_config`,
/// `artifacts.plan`, and `boot-bless-policy.json` match `bundle.generation_content_blake3`.
///
/// Prevents replay of a valid proof bundle against a mutated generation behind a symlink.
///
/// # Errors
/// Returns [`AspenBridgeError`] if signature verification fails or directory content diverges.
pub fn verify_promotion_proof_bundle_against_generation(
    bundle: &FleetPromotionProofBundle,
    generation_dir: &Path,
    trusted_signers: &BTreeSet<String>,
) -> Result<(), AspenBridgeError> {
    verify_promotion_proof_bundle(bundle, trusted_signers)?;
    let actual_content = compute_generation_content_blake3(generation_dir);
    if !constant_time_eq_bytes(
        bundle.generation_content_blake3.as_bytes(),
        actual_content.as_bytes(),
    ) {
        return Err(AspenBridgeError::GenerationContentMismatch {
            expected: bundle.generation_content_blake3.clone(),
            actual: actual_content,
        });
    }
    Ok(())
}

/// Load a [`FleetPromotionProofBundle`] from a regular non-symlink JSON file and verify
/// it fail-closed against `trusted_signers`.
///
/// # Errors
/// Returns [`AspenBridgeError`] on I/O, symlink, size, JSON, digest, signer, or gate failure.
pub fn load_and_verify_promotion_proof_bundle(
    path: &Path,
    trusted_signers: &BTreeSet<String>,
) -> Result<FleetPromotionProofBundle, AspenBridgeError> {
    let raw = read_bounded_regular_utf8(path, MAX_PROOF_BUNDLE_BYTES)?;
    let bundle: FleetPromotionProofBundle =
        serde_json::from_str(&raw).map_err(|err| AspenBridgeError::InvalidJson {
            context: path.display().to_string(),
            detail: err.to_string(),
        })?;
    verify_promotion_proof_bundle(&bundle, trusted_signers)?;
    Ok(bundle)
}

/// Load a [`FleetPromotionProofBundle`] from a regular non-symlink JSON file and perform
/// unauthenticated **integrity-only** verification.
///
/// # Errors
/// Returns [`AspenBridgeError`] on I/O, symlink, size, JSON, digest, or gate failure.
pub fn load_and_verify_promotion_proof_bundle_integrity_only(
    path: &Path,
) -> Result<FleetPromotionProofBundle, AspenBridgeError> {
    let raw = read_bounded_regular_utf8(path, MAX_PROOF_BUNDLE_BYTES)?;
    let bundle: FleetPromotionProofBundle =
        serde_json::from_str(&raw).map_err(|err| AspenBridgeError::InvalidJson {
            context: path.display().to_string(),
            detail: err.to_string(),
        })?;
    verify_promotion_proof_bundle_integrity_only(&bundle)?;
    Ok(bundle)
}

impl FleetPromotionProofBundle {
    /// Adapt a verified Kiln [`FleetPromotionProofBundle`] into Aspen `molten-fleet-world`'s
    /// wire input shape (`blake3:`-prefixed digests, strict single-step `target_epoch ==
    /// expected_current_epoch + 1`, and QEMU Gate 1–11 receipt mask `0x07FF`).
    ///
    /// # Errors
    /// Returns [`AspenBridgeError`] if `self` fails trusted verification, `expected_current_epoch`
    /// overflows `u64`, `candidate_generation_seq` is zero, or `qemu_gate_receipt_digest` is absent.
    pub fn to_aspen_world_promotion_wire(
        &self,
        trusted_signers: &BTreeSet<String>,
        expected_current_epoch: u64,
        candidate_generation_seq: u64,
    ) -> Result<AspenWorldPromotionWireBundle, AspenBridgeError> {
        verify_promotion_proof_bundle(self, trusted_signers)?;
        let Some(target_epoch) = expected_current_epoch.checked_add(1) else {
            return Err(AspenBridgeError::ProofVerificationFailed {
                reason: "expected_current_epoch overflow (u64::MAX)".to_owned(),
            });
        };
        if candidate_generation_seq == 0 {
            return Err(AspenBridgeError::ProofVerificationFailed {
                reason: "candidate_generation_seq must be >= 1".to_owned(),
            });
        }
        let Some(qemu_hex) = &self.qemu_gate_receipt_digest else {
            return Err(AspenBridgeError::ProofVerificationFailed {
                reason: "qemu_gate_receipt_digest is required for Aspen WorldPromotion".to_owned(),
            });
        };
        Ok(AspenWorldPromotionWireBundle {
            target_host: self.host.clone(),
            candidate_generation_id: self.generation_path.clone(),
            candidate_generation_seq,
            candidate_generation_digest: format!("blake3:{}", self.generation_content_blake3),
            expected_current_epoch,
            target_epoch,
            systemd_dag_cycle_free_proof: format!("blake3:{}", self.systemd_dag_proof_digest),
            config_preflight_proof: format!("blake3:{}", self.config_preflight_proof_digest),
            qemu_gate_receipt: AspenQemuGateReceiptWire {
                receipt_digest: format!("blake3:{qemu_hex}"),
                gates_passed_mask: ASPEN_QEMU_ALL_11_GATES_MASK,
            },
        })
    }
}

/// Run the full static systemd DAG verifier plus all OnixOS generation preflight checks
/// (`sshd_config` vs `artifacts.plan`, `onixos-converged.service` authority key,
/// `nix-gc` masking, and `boot-bless-policy.json` watchdog policy), emitting a
/// content-bound deterministic BLAKE3-addressed [`FleetPromotionProofBundle`].
#[must_use]
pub fn verify_generation_preflight(generation_dir: &Path) -> GenerationPreflightReport {
    verify_generation_preflight_with_options(generation_dir, &PreflightOptions::default())
}

/// Variant of [`verify_generation_preflight`] accepting explicit host, epoch, and
/// optional QEMU Gate 1–11 receipt digest.
#[must_use]
pub fn verify_generation_preflight_with_options(
    generation_dir: &Path,
    options: &PreflightOptions,
) -> GenerationPreflightReport {
    let mut loaded = load_systemd_units_and_fstab(generation_dir);
    let dag_report = finalize_dag_report(&loaded);
    let dag_passed = dag_report.passed;
    let dag_proof_digest = dag_report.proof_digest_blake3.clone();

    let sshd_check = check_sshd_host_keys(generation_dir, &mut loaded.raw_content_entries);
    let converged_check = check_onixos_converged_authority(&loaded);
    let nix_gc_check = check_nix_gc_masked(generation_dir);
    let (watchdog_check, policy_host) =
        check_boot_bless_policy(generation_dir, &mut loaded.raw_content_entries);

    let generation_content_blake3 = compute_content_entries_blake3(&loaded.raw_content_entries);
    let canonical_generation_path = fs::canonicalize(generation_dir)
        .unwrap_or_else(|_| generation_dir.to_path_buf())
        .display()
        .to_string();

    let checks = vec![sshd_check, converged_check, nix_gc_check, watchdog_check];
    let config_preflight_passed = checks.iter().all(|c| c.passed);
    let host = match options.host_override.as_deref() {
        Some(explicit) if is_valid_host_identifier(explicit) => explicit.to_owned(),
        _ => detect_generation_host(generation_dir, policy_host),
    };

    let preflight_payload = serde_json::json!({
        "schema": GENERATION_PREFLIGHT_REPORT_SCHEMA,
        "host": host,
        "generation_content_blake3": generation_content_blake3,
        "config_preflight_passed": config_preflight_passed,
        "checks": checks,
    });
    let preflight_proof_digest =
        domain_blake3_canonical_json(GENERATION_PREFLIGHT_PROOF_DOMAIN, &preflight_payload)
            .unwrap_or_else(|_| {
                let mut hasher = blake3::Hasher::new();
                hasher.update(GENERATION_PREFLIGHT_PROOF_DOMAIN.as_bytes());
                hasher.update(b"\0fallback");
                hasher.finalize().to_hex().to_string()
            });

    let mut proof_bundle = FleetPromotionProofBundle {
        schema: FLEET_PROMOTION_PROOF_BUNDLE_SCHEMA.to_owned(),
        host: host.clone(),
        epoch: options.epoch,
        generation_path: canonical_generation_path,
        generation_content_blake3,
        systemd_dag_passed: dag_passed,
        systemd_dag_proof_digest: dag_proof_digest,
        config_preflight_passed,
        config_preflight_proof_digest: preflight_proof_digest.clone(),
        qemu_gate_receipt_digest: options.qemu_gate_receipt_digest.clone(),
        bundle_blake3: String::new(),
        signer_public_key: None,
        signature_ed25519: None,
    };
    proof_bundle.bundle_blake3 = compute_promotion_proof_bundle_blake3(&proof_bundle)
        .unwrap_or_else(|_| {
            let mut hasher = blake3::Hasher::new();
            hasher.update(FLEET_PROMOTION_PROOF_DOMAIN.as_bytes());
            hasher.update(b"\0fallback");
            hasher.finalize().to_hex().to_string()
        });

    let passed = dag_passed && config_preflight_passed;

    GenerationPreflightReport {
        schema: GENERATION_PREFLIGHT_REPORT_SCHEMA.to_owned(),
        passed,
        host,
        dag_report,
        checks,
        preflight_proof_digest,
        proof_bundle,
    }
}

// ---------------------------------------------------------------------------
// 3. Aspen World Sync & 5-Node Direct-LAN Iroh Vault Failover Planner
// ---------------------------------------------------------------------------

/// Transport class for one ordered Vault endpoint in [`VaultFailoverPlan`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VaultEndpointKind {
    /// Local host loopback replica (`http://127.0.0.1:8443`).
    LocalHttpLoopback,
    /// Direct RFC1918 LAN Iroh QUIC peer endpoint (`iroh://<eid>@<lan_ipv4>:8444`).
    DirectLanIrohVault,
}

/// One ordered failover endpoint in [`VaultFailoverPlan`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct VaultFailoverEndpoint {
    pub priority: u32,
    pub host: String,
    pub kind: VaultEndpointKind,
    pub uri: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lan_ipv4: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alpn: Option<String>,
    pub raft_voter: bool,
}

/// Verified quorum topology for a fleet Vault failover plan.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum VaultQuorumMode {
    /// Odd Raft voter cohort (`voters >= 3 && voters % 2 == 1`) with strict majority threshold.
    OddRaftVoterQuorum {
        voters: u64,
        quorum_threshold: u64,
        total_replicas: u64,
    },
    /// Non-Raft local-primary + direct-LAN peer replica failover (`>= 1` local + `>= 1` peer).
    LocalPlusPeerReplicas {
        total_replicas: u64,
        remote_peers: u64,
    },
}

/// Canonical Aspen fleet `WorldHead` epoch cursor used to request O(log N) Merkle deltas.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FleetWorldEpoch {
    pub epoch: u64,
    pub world_head_blake3: String,
}

impl FleetWorldEpoch {
    /// Construct the epoch-0 genesis cursor with the all-zero BLAKE3 root.
    #[must_use]
    pub fn genesis() -> Self {
        Self {
            epoch: 0,
            world_head_blake3: GENESIS_WORLD_HEAD_BLAKE3.to_owned(),
        }
    }

    /// Validate that `world_head_blake3` is canonical lowercase 64-hex.
    ///
    /// # Errors
    /// Returns [`AspenBridgeError::InvalidDigest`] if malformed.
    pub fn validate(&self) -> Result<(), AspenBridgeError> {
        if !is_canonical_blake3_hex(&self.world_head_blake3) {
            return Err(AspenBridgeError::InvalidDigest {
                field: "world_head_blake3".to_owned(),
            });
        }
        Ok(())
    }
}

/// Canonical Aspen World Plane delta sync request addressed to a direct-LAN peer.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FleetWorldDeltaRequest {
    pub schema: String,
    pub requester_host: String,
    pub requester_endpoint_id: String,
    pub target_peer_host: String,
    pub target_peer_endpoint: String,
    pub from_epoch: FleetWorldEpoch,
    pub target_namespaces: Vec<String>,
    pub request_blake3: String,
}

/// Deterministic direct-LAN Iroh Vault failover plan constructed from `iroh-fleet.json`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct VaultFailoverPlan {
    pub schema: String,
    pub local_host: String,
    pub local_endpoint_id: String,
    pub local_lan_ipv4: String,
    pub vault_alpn: String,
    pub vault_iroh_port: u16,
    pub quorum: VaultQuorumMode,
    pub endpoints: Vec<VaultFailoverEndpoint>,
    pub plan_blake3: String,
}

/// Strictly validate that `raw_ip` is an RFC1918 direct-LAN IPv4 address, explicitly
/// rejecting unspecified `0.0.0.0`, Tailscale CGNAT `100.64.0.0/10`, loopback, link-local,
/// and public addresses.
///
/// # Errors
/// Returns [`AspenBridgeError`] naming the rejected address class.
pub fn validate_direct_lan_ipv4(host: &str, raw_ip: &str) -> Result<Ipv4Addr, AspenBridgeError> {
    let trimmed = raw_ip.trim();
    let ip: Ipv4Addr = trimmed
        .parse()
        .map_err(|err| AspenBridgeError::InvalidPeerIp {
            host: host.to_owned(),
            ip: trimmed.to_owned(),
            reason: format!("not a valid IPv4 address: {err}"),
        })?;
    if ip.is_unspecified() {
        return Err(AspenBridgeError::UnspecifiedIpDisallowed {
            host: host.to_owned(),
            ip: ip.to_string(),
        });
    }
    let octets = ip.octets();
    if octets[0] == 100 && (64..=127).contains(&octets[1]) {
        return Err(AspenBridgeError::TailscaleCgnatDisallowed {
            host: host.to_owned(),
            ip: ip.to_string(),
        });
    }
    let is_rfc1918 = octets[0] == 10
        || (octets[0] == 172 && (16..=31).contains(&octets[1]))
        || (octets[0] == 192 && octets[1] == 168);
    if !is_rfc1918 {
        return Err(AspenBridgeError::InvalidPeerIp {
            host: host.to_owned(),
            ip: ip.to_string(),
            reason: "must be an RFC1918 private LAN IPv4 address (10/8, 172.16/12, or 192.168/16)"
                .to_owned(),
        });
    }
    Ok(ip)
}

/// Enforce that a peer endpoint URI contains NO Tailscale CGNAT (`100.64.0.0/10`),
/// NO unspecified `0.0.0.0`, and NO DNS hostnames (such as `*.ts.net`).
///
/// Accepts either:
/// - Bare `iroh://<64-hex-ed25519>` (valid non-weak EndpointId with no IP/hostname), OR
/// - Direct IPv4 address literal (`iroh://<eid>@<rfc1918>:<port>`, `http(s)://<rfc1918>:<port>`,
///   `<rfc1918>:<port>`), allowing `127.0.0.1` only when `allow_loopback` is true.
fn validate_peer_endpoint_uri(
    host: &str,
    endpoint_key: &str,
    uri: &str,
    allow_loopback: bool,
) -> Result<(), AspenBridgeError> {
    let trimmed = uri.trim();
    if let Some(after_iroh) = trimmed.strip_prefix("iroh://") {
        let authority = after_iroh.split_once('/').map_or(after_iroh, |(a, _)| a);
        if let Some((eid_part, host_port)) = authority.split_once('@') {
            let _vk = parse_strict_ed25519_public_key_hex(eid_part, endpoint_key)?;
            let host_part = host_port.rsplit_once(':').map_or(host_port, |(h, _)| h);
            let Ok(ip) = host_part.parse::<Ipv4Addr>() else {
                return Err(AspenBridgeError::DisallowedEndpointHostname {
                    host: host.to_owned(),
                    endpoint_key: endpoint_key.to_owned(),
                    uri: trimmed.to_owned(),
                });
            };
            if allow_loopback && ip.is_loopback() {
                return Ok(());
            }
            let _ = validate_direct_lan_ipv4(host, &ip.to_string())?;
            return Ok(());
        }
        // Bare `iroh://<64-hex>` without IP literal: must be a valid non-weak Ed25519 EndpointId.
        if parse_strict_ed25519_public_key_hex(authority, endpoint_key).is_ok() {
            return Ok(());
        }
        return Err(AspenBridgeError::DisallowedEndpointHostname {
            host: host.to_owned(),
            endpoint_key: endpoint_key.to_owned(),
            uri: trimmed.to_owned(),
        });
    }

    let after_scheme = trimmed.split_once("://").map_or(trimmed, |(_, rest)| rest);
    let authority = after_scheme
        .split_once('/')
        .map_or(after_scheme, |(auth, _)| auth);
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, hp)| hp);
    let host_part = host_port.rsplit_once(':').map_or(host_port, |(h, _)| h);
    let Ok(ip) = host_part.parse::<Ipv4Addr>() else {
        return Err(AspenBridgeError::DisallowedEndpointHostname {
            host: host.to_owned(),
            endpoint_key: endpoint_key.to_owned(),
            uri: trimmed.to_owned(),
        });
    };
    if allow_loopback && ip.is_loopback() {
        return Ok(());
    }
    let _ = validate_direct_lan_ipv4(host, &ip.to_string())?;
    Ok(())
}

impl VaultFailoverPlan {
    /// Construct a validated direct-LAN Iroh Vault failover plan for `local_host` from an
    /// `onix.iroh-fleet.v1` manifest.
    ///
    /// - Places local loopback replica `http://127.0.0.1:8443` at priority `0`.
    /// - Appends direct-LAN Iroh `/onix/vault/1` peers (`iroh://<eid>@<lan_ipv4>:<port>`),
    ///   ordering Raft voters first and tie-breaking lexicographically by hostname.
    /// - Rejects Tailscale CGNAT (`100.64.0.0/10`), `0.0.0.0`, non-RFC1918 IPs, DNS
    ///   hostnames (e.g. `*.ts.net`) in any `peer.endpoints` entry, duplicate LAN IPs,
    ///   missing local host, and broken quorum topologies fail-closed.
    ///
    /// # Errors
    /// Returns [`AspenBridgeError`] on any manifest, IP, hostname, ALPN, or quorum violation.
    pub fn from_fleet_manifest(
        manifest: &IrohFleetConfig,
        local_host: &str,
    ) -> Result<Self, AspenBridgeError> {
        manifest
            .validate()
            .map_err(|err| AspenBridgeError::InvalidFleetManifest {
                detail: err.to_string(),
            })?;
        if !is_valid_host_identifier(local_host) {
            return Err(AspenBridgeError::InvalidHostName {
                host: local_host.to_owned(),
            });
        }

        let vault_iroh_port = manifest
            .alpns
            .iter()
            .find(|entry| entry.alpn == VAULT_ALPN)
            .map_or(DEFAULT_VAULT_IROH_PORT, |entry| entry.udp_port);
        if vault_iroh_port == 0 {
            return Err(AspenBridgeError::InvalidVaultPort {
                port: vault_iroh_port,
            });
        }

        let mut seen_ips: BTreeSet<Ipv4Addr> = BTreeSet::new();
        let mut local_peer: Option<(String, String, bool)> = None;
        let mut remote_peers: Vec<(bool, String, String, String)> = Vec::new();
        let mut raft_voter_count: u64 = 0;

        for peer in &manifest.peers {
            let eid = peer
                .effective_endpoint_id()
                .map_err(|err| AspenBridgeError::InvalidFleetManifest {
                    detail: err.to_string(),
                })?
                .to_owned();
            let _strict_vk = parse_strict_ed25519_public_key_hex(&eid, "peer.endpoint_id")?;
            let Some(raw_ip) = peer.lan_ipv4.as_deref() else {
                return Err(AspenBridgeError::MissingPeerLanIp {
                    host: peer.host.clone(),
                });
            };
            let ip = validate_direct_lan_ipv4(&peer.host, raw_ip)?;
            if !seen_ips.insert(ip) {
                return Err(AspenBridgeError::DuplicatePeerLanIp { ip: ip.to_string() });
            }
            if let Some(alpn) = peer.vault_alpn.as_deref()
                && alpn != VAULT_ALPN
            {
                return Err(AspenBridgeError::InvalidVaultAlpn {
                    host: peer.host.clone(),
                    alpn: alpn.to_owned(),
                });
            }
            if let Some(endpoints_map) = &peer.endpoints {
                for (endpoint_key, uri) in endpoints_map {
                    let allow_loopback = peer.host == local_host && endpoint_key == "vault";
                    validate_peer_endpoint_uri(&peer.host, endpoint_key, uri, allow_loopback)?;
                }
            }
            if peer.raft_voter {
                raft_voter_count = raft_voter_count.saturating_add(1);
            }
            if peer.host == local_host {
                local_peer = Some((eid, ip.to_string(), peer.raft_voter));
            } else {
                remote_peers.push((peer.raft_voter, peer.host.clone(), eid, ip.to_string()));
            }
        }

        let Some((local_endpoint_id, local_lan_ipv4, local_is_voter)) = local_peer else {
            return Err(AspenBridgeError::UnknownLocalHost {
                host: local_host.to_owned(),
            });
        };

        let total_replicas = u64::try_from(manifest.peers.len()).unwrap_or(u64::MAX);
        let remote_count = u64::try_from(remote_peers.len()).unwrap_or(u64::MAX);
        let quorum = if raft_voter_count > 0 {
            if raft_voter_count < 3 || raft_voter_count.is_multiple_of(2) {
                return Err(AspenBridgeError::InvalidVoterQuorum {
                    voters: raft_voter_count,
                });
            }
            VaultQuorumMode::OddRaftVoterQuorum {
                voters: raft_voter_count,
                quorum_threshold: raft_voter_count / 2 + 1,
                total_replicas,
            }
        } else if remote_count >= 1 {
            VaultQuorumMode::LocalPlusPeerReplicas {
                total_replicas,
                remote_peers: remote_count,
            }
        } else {
            return Err(AspenBridgeError::InsufficientQuorum {
                total_replicas,
                voters: raft_voter_count,
                reason: "requires >= 3 odd Raft voters or >= 1 local + >= 1 remote peer replica"
                    .to_owned(),
            });
        };

        // Sort remote peers deterministically: Raft voters first, then hostname ascending.
        remote_peers.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

        let mut endpoints = Vec::with_capacity(remote_peers.len().saturating_add(1));
        endpoints.push(VaultFailoverEndpoint {
            priority: 0,
            host: local_host.to_owned(),
            kind: VaultEndpointKind::LocalHttpLoopback,
            uri: LOCAL_VAULT_HTTP_ENDPOINT.to_owned(),
            endpoint_id: Some(local_endpoint_id.clone()),
            lan_ipv4: Some(local_lan_ipv4.clone()),
            alpn: None,
            raft_voter: local_is_voter,
        });

        for (idx, (is_voter, peer_host, eid, lan_ip)) in remote_peers.into_iter().enumerate() {
            let priority = u32::try_from(idx.saturating_add(1)).unwrap_or(u32::MAX);
            endpoints.push(VaultFailoverEndpoint {
                priority,
                host: peer_host,
                kind: VaultEndpointKind::DirectLanIrohVault,
                uri: format!("iroh://{eid}@{lan_ip}:{vault_iroh_port}"),
                endpoint_id: Some(eid),
                lan_ipv4: Some(lan_ip),
                alpn: Some(VAULT_ALPN.to_owned()),
                raft_voter: is_voter,
            });
        }

        let plan_payload = serde_json::json!({
            "schema": VAULT_FAILOVER_PLAN_SCHEMA,
            "local_host": local_host,
            "local_endpoint_id": local_endpoint_id,
            "local_lan_ipv4": local_lan_ipv4,
            "vault_alpn": VAULT_ALPN,
            "vault_iroh_port": vault_iroh_port,
            "quorum": quorum,
            "endpoints": endpoints,
        });
        let plan_blake3 = domain_blake3_canonical_json(VAULT_FAILOVER_PLAN_DOMAIN, &plan_payload)?;

        Ok(Self {
            schema: VAULT_FAILOVER_PLAN_SCHEMA.to_owned(),
            local_host: local_host.to_owned(),
            local_endpoint_id,
            local_lan_ipv4,
            vault_alpn: VAULT_ALPN.to_owned(),
            vault_iroh_port,
            quorum,
            endpoints,
            plan_blake3,
        })
    }

    /// Return the ordered list of failover endpoint URIs (local HTTP loopback first,
    /// followed by direct-LAN Iroh `/onix/vault/1` peers).
    #[must_use]
    pub fn ordered_uris(&self) -> Vec<String> {
        self.endpoints.iter().map(|ep| ep.uri.clone()).collect()
    }

    /// Build canonical, BLAKE3-addressed [`FleetWorldDeltaRequest`] messages for every
    /// direct-LAN peer in failover order starting from `from_epoch`.
    ///
    /// # Errors
    /// Returns [`AspenBridgeError`] if `from_epoch` is invalid or canonical JSON fails.
    pub fn build_world_delta_requests(
        &self,
        from_epoch: &FleetWorldEpoch,
    ) -> Result<Vec<FleetWorldDeltaRequest>, AspenBridgeError> {
        from_epoch.validate()?;
        let namespaces: Vec<String> = CANONICAL_FLEET_NAMESPACES
            .iter()
            .map(|ns| (*ns).to_owned())
            .collect();
        let mut requests = Vec::new();
        for endpoint in &self.endpoints {
            if endpoint.kind != VaultEndpointKind::DirectLanIrohVault {
                continue;
            }
            let payload = serde_json::json!({
                "schema": FLEET_WORLD_DELTA_REQUEST_SCHEMA,
                "requester_host": self.local_host,
                "requester_endpoint_id": self.local_endpoint_id,
                "target_peer_host": endpoint.host,
                "target_peer_endpoint": endpoint.uri,
                "from_epoch": from_epoch,
                "target_namespaces": namespaces,
            });
            let request_blake3 =
                domain_blake3_canonical_json(FLEET_WORLD_DELTA_REQUEST_DOMAIN, &payload)?;
            requests.push(FleetWorldDeltaRequest {
                schema: FLEET_WORLD_DELTA_REQUEST_SCHEMA.to_owned(),
                requester_host: self.local_host.clone(),
                requester_endpoint_id: self.local_endpoint_id.clone(),
                target_peer_host: endpoint.host.clone(),
                target_peer_endpoint: endpoint.uri.clone(),
                from_epoch: from_epoch.clone(),
                target_namespaces: namespaces.clone(),
                request_blake3,
            });
        }
        Ok(requests)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use onix_fleet_wire_core::parse_fleet_manifest_json;

    const REAL_5_HOST_MANIFEST_JSON: &str = r#"{
  "schema": "onix.iroh-fleet.v1",
  "host": "britton-mac-pro",
  "transport_underlay": "direct-lan-iroh",
  "tailscale_required": false,
  "lan_subnet": "192.168.1.0/24",
  "alpns": [
    {
      "alpn": "/onix/vault/1",
      "udp_port": 8444,
      "service": "aspen-vault",
      "description": "Aspen Vault Authority QUIC transport"
    }
  ],
  "peers": [
    {
      "host": "britton-desktop",
      "lan_ipv4": "192.168.1.252",
      "kiln_endpoint_id": "2c851f6e3350a8a3d5279d9043795793a67d6919528971110b97fb6529a1e165",
      "mantle_endpoint_id": "2c851f6e3350a8a3d5279d9043795793a67d6919528971110b97fb6529a1e165",
      "role": "voter+workstation",
      "raft_voter": true,
      "verify_kvm": true,
      "store_blobs_port": 9426,
      "vault_alpn": "/onix/vault/1"
    },
    {
      "host": "aspen1",
      "lan_ipv4": "192.168.1.239",
      "kiln_endpoint_id": "71f0f5c4176f7862849059958170948511621652130754980333115551535584",
      "mantle_endpoint_id": "71f0f5c4176f7862849059958170948511621652130754980333115551535584",
      "role": "voter+hub",
      "raft_voter": true,
      "verify_kvm": true,
      "store_blobs_port": 9426,
      "vault_alpn": "/onix/vault/1"
    },
    {
      "host": "aspen3",
      "lan_ipv4": "192.168.1.132",
      "kiln_endpoint_id": "3e0e5afd9d07a21907ebe6e5701727c8258943026ada068d30295916186cf85b",
      "mantle_endpoint_id": "0841dd9524010c7c6a97e997ae2e7c54f56e19d963a4696343c1ab7dc68caf71",
      "role": "voter+builder",
      "raft_voter": true,
      "verify_kvm": true,
      "store_blobs_port": 9426,
      "vault_alpn": "/onix/vault/1"
    },
    {
      "host": "aspen2",
      "lan_ipv4": "192.168.1.130",
      "kiln_endpoint_id": "7599556b6d604900f95517cc868add59230f6abbf2751ade715664cebb5212fa",
      "mantle_endpoint_id": "666610da54a2a0872d81ba91dc213a8b1a2e62b3ef4deb924dfbb8d3fce73d17",
      "role": "onixos+builder",
      "raft_voter": false,
      "verify_kvm": true,
      "store_blobs_port": 9426,
      "vault_alpn": "/onix/vault/1"
    },
    {
      "host": "britton-mac-pro",
      "lan_ipv4": "192.168.1.52",
      "kiln_endpoint_id": "9d8990824c42f3bd230c210d04ecb348d9b8895ee119623a99a84cda0d90c846",
      "mantle_endpoint_id": "3045fa126eced690307e2d86013c8af9315784fb3e7e6d1d0ff9c4cae898ad47",
      "role": "onixos+builder",
      "raft_voter": false,
      "verify_kvm": false,
      "store_blobs_port": 9426,
      "vault_alpn": "/onix/vault/1"
    }
  ]
}"#;

    fn write_file(root: &Path, rel: &str, content: &str) -> Result<(), String> {
        let full = root.join(rel);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        fs::write(&full, content).map_err(|e| e.to_string())
    }

    fn create_symlink(target: &str, link_path: &Path) -> Result<(), String> {
        if let Some(parent) = link_path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let status = std::process::Command::new("ln")
            .args(["-s", target])
            .arg(link_path)
            .status()
            .map_err(|e| e.to_string())?;
        if !status.success() {
            return Err(format!("ln -s {target} failed for {}", link_path.display()));
        }
        Ok(())
    }

    fn create_dev_null_mask(root: &Path, unit_name: &str) -> Result<(), String> {
        create_symlink(
            "/dev/null",
            &root.join("etc/systemd/system").join(unit_name),
        )
    }

    fn build_healthy_mac_pro_generation(root: &Path) -> Result<(), String> {
        write_file(
            root,
            "etc/fstab",
            "/dev/disk/by-uuid/1111-2222 / ext4 defaults 0 1\n\
             /dev/disk/by-uuid/ABCD-1234 /boot vfat defaults,umask=0077 0 2\n",
        )?;
        write_file(
            root,
            "etc/systemd/system/apple-silicon-vendorfw.service",
            "[Unit]\n\
             Description=Extract Apple Silicon vendor firmware\n\
             DefaultDependencies=no\n\
             RequiresMountsFor=/boot\n\
             After=local-fs.target systemd-udevd.service systemd-udev-trigger.service\n\
             Before=sysinit.target network-pre.target\n\
             \n\
             [Service]\n\
             Type=oneshot\n\
             ExecStart=/nix/store/0000-nu/bin/nu /etc/apple-silicon-vendorfw/extract.nu\n",
        )?;
        write_file(
            root,
            "etc/systemd/system/onixos-converged.service",
            "[Unit]\n\
             Description=OnixOS zero-SSH convergence daemon\n\
             After=network-online.target local-fs.target\n\
             \n\
             [Service]\n\
             ExecStart=/nix/store/0000-kiln/bin/kiln iroh-converge daemon --fleet /etc/kiln/iroh-fleet.json --authority-keys-file /etc/kiln/authority-keys.json\n",
        )?;
        write_file(
            root,
            "etc/ssh/sshd_config",
            "HostKey /etc/ssh/ssh_host_ed25519_key\nPasswordAuthentication no\n",
        )?;
        write_file(root, "artifacts.plan", "")?;
        write_file(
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
        create_dev_null_mask(root, "nix-gc.service")?;
        create_dev_null_mask(root, "nix-gc.timer")?;
        Ok(())
    }

    fn valid_key_hex(seed: u8) -> String {
        let key = SigningKey::from_bytes(&[seed; 32]);
        encode_hex_lower(&key.verifying_key().to_bytes())
    }

    fn trusted_set_for(key: &SigningKey) -> BTreeSet<String> {
        let mut set = BTreeSet::new();
        let _ = set.insert(encode_hex_lower(&key.verifying_key().to_bytes()));
        set
    }

    fn sample_5_host_manifest() -> Result<IrohFleetConfig, String> {
        let json = REAL_5_HOST_MANIFEST_JSON
            .replace(
                "2c851f6e3350a8a3d5279d9043795793a67d6919528971110b97fb6529a1e165",
                &valid_key_hex(1),
            )
            .replace(
                "71f0f5c4176f7862849059958170948511621652130754980333115551535584",
                &valid_key_hex(2),
            )
            .replace(
                "3e0e5afd9d07a21907ebe6e5701727c8258943026ada068d30295916186cf85b",
                &valid_key_hex(3),
            )
            .replace(
                "0841dd9524010c7c6a97e997ae2e7c54f56e19d963a4696343c1ab7dc68caf71",
                &valid_key_hex(13),
            )
            .replace(
                "7599556b6d604900f95517cc868add59230f6abbf2751ade715664cebb5212fa",
                &valid_key_hex(4),
            )
            .replace(
                "666610da54a2a0872d81ba91dc213a8b1a2e62b3ef4deb924dfbb8d3fce73d17",
                &valid_key_hex(14),
            )
            .replace(
                "9d8990824c42f3bd230c210d04ecb348d9b8895ee119623a99a84cda0d90c846",
                &valid_key_hex(5),
            )
            .replace(
                "3045fa126eced690307e2d86013c8af9315784fb3e7e6d1d0ff9c4cae898ad47",
                &valid_key_hex(15),
            );
        parse_fleet_manifest_json(&json).map_err(|e| e.to_string())
    }

    #[test]
    fn systemd_escape_handles_mount_and_device_paths() {
        assert_eq!(systemd_escape_mount_path("/"), "-.mount");
        assert_eq!(systemd_escape_mount_path("/boot"), "boot.mount");
        assert_eq!(systemd_escape_mount_path("/boot/efi/"), "boot-efi.mount");
        assert_eq!(
            systemd_escape_mount_path("/var/lib/aspen-vault"),
            "var-lib-aspen\\x2dvault.mount"
        );
        assert_eq!(
            systemd_escape_device_path("/dev/disk/by-uuid/ABCD-1234"),
            "dev-disk-by\\x2duuid-ABCD\\x2d1234.device"
        );
        assert_eq!(
            systemd_escape_device_path("/dev/disk/by-partuuid/0011-2233"),
            "dev-disk-by\\x2dpartuuid-0011\\x2d2233.device"
        );
    }

    #[test]
    fn catches_real_mac_pro_apple_silicon_vendorfw_udevd_boot_deadlock() -> Result<(), String> {
        let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
        write_file(
            tmp.path(),
            "etc/fstab",
            "/dev/disk/by-uuid/ABCD-1234 /boot vfat defaults,umask=0077 0 2\n",
        )?;
        write_file(
            tmp.path(),
            "etc/systemd/system/apple-silicon-vendorfw.service",
            "[Unit]\n\
             Description=Broken early-boot vendorfw ordering\n\
             DefaultDependencies=no\n\
             Before=systemd-udevd.service\n\
             RequiresMountsFor=/boot\n\
             \n\
             [Service]\n\
             Type=oneshot\n\
             ExecStart=/nix/store/0000-nu/bin/nu /etc/apple-silicon-vendorfw/extract.nu\n",
        )?;

        let report = verify_systemd_unit_dag(tmp.path());
        assert!(!report.passed, "expected cycle deadlock to fail DAG check");
        assert_eq!(report.cycles.len(), 1);
        let Some(cycle) = report.cycles.first() else {
            return Err("expected one detected cycle".to_owned());
        };
        assert_eq!(
            cycle.units,
            vec![
                "apple-silicon-vendorfw.service".to_owned(),
                "systemd-udevd.service".to_owned(),
                "dev-disk-by\\x2duuid-ABCD\\x2d1234.device".to_owned(),
                "boot.mount".to_owned(),
                "apple-silicon-vendorfw.service".to_owned(),
            ]
        );
        assert_eq!(cycle.edges.len(), 4);
        assert!(is_canonical_blake3_hex(&report.proof_digest_blake3));
        Ok(())
    }

    #[test]
    fn catches_partuuid_and_dropin_induced_udevd_deadlock() -> Result<(), String> {
        let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
        write_file(
            tmp.path(),
            "etc/fstab",
            "PARTUUID=9988-7766 /boot vfat defaults 0 2\n",
        )?;
        write_file(
            tmp.path(),
            "etc/systemd/system/early-fw.service",
            "[Unit]\n\
             DefaultDependencies=no\n\
             RequiresMountsFor=/boot/vendorfw\n",
        )?;
        write_file(
            tmp.path(),
            "etc/systemd/system/early-fw.service.d/10-deadlock.conf",
            "[Unit]\n\
             Before=systemd-udevd.service\n",
        )?;

        let report = verify_systemd_unit_dag(tmp.path());
        assert!(!report.passed);
        assert_eq!(report.cycles.len(), 1);
        let Some(cycle) = report.cycles.first() else {
            return Err("expected cycle from PARTUUID + drop-in".to_owned());
        };
        assert!(cycle.units.contains(&"early-fw.service".to_owned()));
        assert!(cycle.units.contains(&"boot.mount".to_owned()));
        assert!(
            cycle
                .units
                .contains(&"dev-disk-by\\x2dpartuuid-9988\\x2d7766.device".to_owned())
        );
        assert!(cycle.units.contains(&"systemd-udevd.service".to_owned()));
        Ok(())
    }

    #[test]
    fn catches_cycles_across_alias_symlinks_install_alias_and_template_units() -> Result<(), String>
    {
        // 1. Symlink alias: `b-alias.service -> b.service` with `a -> b-alias` and `b -> a`.
        let tmp1 = tempfile::tempdir().map_err(|e| e.to_string())?;
        write_file(
            tmp1.path(),
            "etc/systemd/system/a.service",
            "[Unit]\nBefore=b-alias.service\n",
        )?;
        write_file(
            tmp1.path(),
            "etc/systemd/system/b.service",
            "[Unit]\nBefore=a.service\n",
        )?;
        create_symlink(
            "b.service",
            &tmp1.path().join("etc/systemd/system/b-alias.service"),
        )?;
        let r1 = verify_systemd_unit_dag(tmp1.path());
        assert!(
            !r1.passed,
            "expected symlink alias cycle to be caught: {r1:?}"
        );
        assert_eq!(r1.cycles.len(), 1);

        // 2. `[Install] Alias=` directive unifying `c-alias.service` with `c.service`.
        let tmp2 = tempfile::tempdir().map_err(|e| e.to_string())?;
        write_file(
            tmp2.path(),
            "etc/systemd/system/c.service",
            "[Unit]\nBefore=d.service\n[Install]\nAlias=c-alias.service\n",
        )?;
        write_file(
            tmp2.path(),
            "etc/systemd/system/d.service",
            "[Unit]\nBefore=c-alias.service\n",
        )?;
        let r2 = verify_systemd_unit_dag(tmp2.path());
        assert!(
            !r2.passed,
            "expected [Install] Alias= cycle to be caught: {r2:?}"
        );
        assert_eq!(r2.cycles.len(), 1);

        // 3. Template unit `vendorfw@.service` instantiated as `vendorfw@boot.service` via symlink.
        let tmp3 = tempfile::tempdir().map_err(|e| e.to_string())?;
        write_file(
            tmp3.path(),
            "etc/fstab",
            "/dev/disk/by-uuid/ABCD-1234 /boot vfat defaults 0 2\n",
        )?;
        write_file(
            tmp3.path(),
            "etc/systemd/system/vendorfw@.service",
            "[Unit]\nDefaultDependencies=no\nBefore=systemd-udevd.service\nRequiresMountsFor=/%i\n",
        )?;
        create_symlink(
            "vendorfw@.service",
            &tmp3.path().join("etc/systemd/system/vendorfw@boot.service"),
        )?;
        let r3 = verify_systemd_unit_dag(tmp3.path());
        assert!(
            !r3.passed,
            "expected template instance cycle to be caught: {r3:?}"
        );
        assert_eq!(r3.cycles.len(), 1);
        let Some(cycle) = r3.cycles.first() else {
            return Err("missing template cycle".to_owned());
        };
        assert!(cycle.units.contains(&"vendorfw@boot.service".to_owned()));
        assert!(cycle.units.contains(&"boot.mount".to_owned()));
        assert!(cycle.units.contains(&"systemd-udevd.service".to_owned()));
        Ok(())
    }

    #[test]
    fn dropin_reset_clears_broken_before_edge_and_passes() -> Result<(), String> {
        let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
        write_file(
            tmp.path(),
            "etc/fstab",
            "/dev/disk/by-uuid/ABCD-1234 /boot vfat defaults 0 2\n",
        )?;
        write_file(
            tmp.path(),
            "etc/systemd/system/apple-silicon-vendorfw.service",
            "[Unit]\n\
             DefaultDependencies=no\n\
             Before=systemd-udevd.service\n\
             RequiresMountsFor=/boot\n",
        )?;
        write_file(
            tmp.path(),
            "etc/systemd/system/apple-silicon-vendorfw.service.d/99-fix.conf",
            "[Unit]\n\
             Before=\n\
             After=local-fs.target systemd-udevd.service\n\
             Before=sysinit.target\n",
        )?;

        let report = verify_systemd_unit_dag(tmp.path());
        assert!(
            report.passed,
            "expected reset drop-in to break cycle: {report:?}"
        );
        assert!(report.cycles.is_empty());
        Ok(())
    }

    #[test]
    fn healthy_generation_requires_trusted_signature_and_binds_content_against_symlink_replay()
    -> Result<(), String> {
        let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
        let gen_a = tmp.path().join("gen-a");
        build_healthy_mac_pro_generation(&gen_a)?;

        let report = verify_generation_preflight_with_options(
            &gen_a,
            &PreflightOptions {
                host_override: None,
                epoch: 7,
                qemu_gate_receipt_digest: Some(
                    "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned(),
                ),
            },
        );
        assert!(
            report.passed,
            "expected healthy generation to pass: {report:?}"
        );
        assert_eq!(report.host, "britton-mac-pro");
        assert!(is_non_zero_blake3_hex(
            &report.proof_bundle.generation_content_blake3
        ));

        let trusted_key = SigningKey::from_bytes(&[42u8; 32]);
        let trusted_signers = trusted_set_for(&trusted_key);
        let untrusted_key = SigningKey::from_bytes(&[77u8; 32]);

        // Unsigned bundle MUST fail closed under authenticated verify_promotion_proof_bundle.
        assert!(matches!(
            verify_promotion_proof_bundle(&report.proof_bundle, &trusted_signers),
            Err(AspenBridgeError::SignatureVerificationFailed { .. })
        ));
        // Integrity-only helper explicitly accepts unsigned well-formed passing bundle.
        verify_promotion_proof_bundle_integrity_only(&report.proof_bundle)
            .map_err(|e| e.to_string())?;

        // Self-signed bundle with an UNTRUSTED key MUST fail closed.
        let self_signed = sign_promotion_proof_bundle(&report.proof_bundle, &untrusted_key)
            .map_err(|e| e.to_string())?;
        assert!(matches!(
            verify_promotion_proof_bundle(&self_signed, &trusted_signers),
            Err(AspenBridgeError::UntrustedSigner { .. })
        ));

        // Signed by trusted authority passes AND matches live generation content.
        let signed = sign_promotion_proof_bundle(&report.proof_bundle, &trusted_key)
            .map_err(|e| e.to_string())?;
        verify_promotion_proof_bundle_against_generation(&signed, &gen_a, &trusted_signers)
            .map_err(|e| e.to_string())?;

        // Explicit Aspen WorldPromotion wire adapter produces `blake3:` prefixed fields.
        let aspen_wire = signed
            .to_aspen_world_promotion_wire(&trusted_signers, 6, 1)
            .map_err(|e| e.to_string())?;
        assert_eq!(aspen_wire.target_host, "britton-mac-pro");
        assert_eq!(aspen_wire.expected_current_epoch, 6);
        assert_eq!(aspen_wire.target_epoch, 7);
        assert!(
            aspen_wire
                .candidate_generation_digest
                .starts_with("blake3:")
        );
        assert_eq!(
            aspen_wire.qemu_gate_receipt.gates_passed_mask,
            ASPEN_QEMU_ALL_11_GATES_MASK
        );

        // Mutating a unit in the directory (or swapping a symlink target) breaks content binding!
        let gen_b = tmp.path().join("gen-b");
        build_healthy_mac_pro_generation(&gen_b)?;
        write_file(
            &gen_b,
            "etc/systemd/system/extra.service",
            "[Unit]\nDescription=Mutated generation\n",
        )?;
        assert!(matches!(
            verify_promotion_proof_bundle_against_generation(&signed, &gen_b, &trusted_signers),
            Err(AspenBridgeError::GenerationContentMismatch { .. })
        ));

        // Tampering with epoch must fail closed on bundle_blake3.
        let mut tampered = signed;
        tampered.epoch = 8;
        assert!(matches!(
            verify_promotion_proof_bundle(&tampered, &trusted_signers),
            Err(AspenBridgeError::ProofDigestMismatch { .. })
        ));
        Ok(())
    }

    #[test]
    fn preflight_catches_empty_artifacts_plan_with_openssh_hostkey_trap() -> Result<(), String> {
        let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
        build_healthy_mac_pro_generation(tmp.path())?;
        write_file(
            tmp.path(),
            "etc/ssh/sshd_config",
            "HostKey /run/artifacts/openssh/ssh_host_ed25519_key\n",
        )?;
        write_file(tmp.path(), "artifacts.plan", "\n")?;

        let report = verify_generation_preflight(tmp.path());
        assert!(!report.passed);
        let sshd_check = report
            .checks
            .iter()
            .find(|c| c.check_id == "sshd_host_keys")
            .ok_or_else(|| "missing sshd_host_keys check".to_owned())?;
        assert!(!sshd_check.passed);
        assert!(
            sshd_check
                .detail
                .contains("/run/artifacts/openssh/ssh_host_ed25519_key")
        );
        assert!(matches!(
            verify_promotion_proof_bundle_integrity_only(&report.proof_bundle),
            Err(AspenBridgeError::ProofVerificationFailed { .. })
        ));

        // Declaring the openssh artifact in artifacts.plan resolves the failure.
        write_file(
            tmp.path(),
            "artifacts.plan",
            "openssh/ssh_host_ed25519_key 1 /run/artifacts/openssh/ssh_host_ed25519_key root root 0400\n",
        )?;
        let fixed = verify_generation_preflight(tmp.path());
        assert!(
            fixed.passed,
            "expected declared openssh artifact to pass: {fixed:?}"
        );
        Ok(())
    }

    #[test]
    fn preflight_catches_missing_onixos_converged_authority_key_trap() -> Result<(), String> {
        let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
        build_healthy_mac_pro_generation(tmp.path())?;
        write_file(
            tmp.path(),
            "etc/systemd/system/onixos-converged.service",
            "[Unit]\n\
             Description=Converged missing authority key\n\
             After=local-fs.target\n\
             \n\
             [Service]\n\
             ExecStart=/nix/store/0000-kiln/bin/kiln iroh-converge daemon --fleet /etc/kiln/iroh-fleet.json\n",
        )?;

        let report = verify_generation_preflight(tmp.path());
        assert!(!report.passed);
        let converged_check = report
            .checks
            .iter()
            .find(|c| c.check_id == "onixos_converged_authority")
            .ok_or_else(|| "missing onixos_converged_authority check".to_owned())?;
        assert!(!converged_check.passed);
        assert!(converged_check.detail.contains("--authority-key"));
        Ok(())
    }

    #[test]
    fn preflight_catches_unmasked_nix_gc_and_wrong_watchdog_values() -> Result<(), String> {
        let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
        build_healthy_mac_pro_generation(tmp.path())?;
        fs::remove_file(tmp.path().join("etc/systemd/system/nix-gc.timer"))
            .map_err(|e| e.to_string())?;
        write_file(
            tmp.path(),
            "etc/onix/boot-bless-policy.json",
            r#"{
  "schema": "onix.boot-bless-policy.v1",
  "host": "britton-mac-pro",
  "watchdog": {
    "runtime_watchdog_sec": "30s",
    "reboot_watchdog_sec": "2min",
    "kexec_watchdog_sec": "5min"
  }
}"#,
        )?;

        let report = verify_generation_preflight(tmp.path());
        assert!(!report.passed);
        let gc_check = report
            .checks
            .iter()
            .find(|c| c.check_id == "nix_gc_masked")
            .ok_or_else(|| "missing nix_gc_masked check".to_owned())?;
        assert!(!gc_check.passed);
        let wd_check = report
            .checks
            .iter()
            .find(|c| c.check_id == "boot_bless_watchdog")
            .ok_or_else(|| "missing boot_bless_watchdog check".to_owned())?;
        assert!(!wd_check.passed);
        assert!(wd_check.detail.contains("runtime_watchdog_sec"));
        assert!(wd_check.detail.contains("kexec_watchdog_sec"));
        Ok(())
    }

    #[test]
    fn vault_failover_plan_orders_local_loopback_then_direct_lan_iroh_peers() -> Result<(), String>
    {
        let manifest = sample_5_host_manifest()?;
        let plan = VaultFailoverPlan::from_fleet_manifest(&manifest, "britton-mac-pro")
            .map_err(|e| e.to_string())?;
        assert_eq!(plan.local_host, "britton-mac-pro");
        assert_eq!(plan.vault_alpn, VAULT_ALPN);
        assert_eq!(plan.vault_iroh_port, 8444);
        assert_eq!(
            plan.quorum,
            VaultQuorumMode::OddRaftVoterQuorum {
                voters: 3,
                quorum_threshold: 2,
                total_replicas: 5,
            }
        );
        assert_eq!(plan.endpoints.len(), 5);

        let Some(first) = plan.endpoints.first() else {
            return Err("missing primary endpoint".to_owned());
        };
        assert_eq!(first.kind, VaultEndpointKind::LocalHttpLoopback);
        assert_eq!(first.uri, LOCAL_VAULT_HTTP_ENDPOINT);

        let remote_hosts: Vec<&str> = plan
            .endpoints
            .iter()
            .skip(1)
            .map(|ep| ep.host.as_str())
            .collect();
        assert_eq!(
            remote_hosts,
            vec!["aspen1", "aspen3", "britton-desktop", "aspen2"]
        );
        for ep in plan.endpoints.iter().skip(1) {
            assert_eq!(ep.kind, VaultEndpointKind::DirectLanIrohVault);
            assert!(ep.uri.starts_with("iroh://"));
            assert!(ep.uri.ends_with(":8444"));
            assert!(ep.uri.contains("@192.168.1."));
        }

        let epoch = FleetWorldEpoch::genesis();
        let deltas = plan
            .build_world_delta_requests(&epoch)
            .map_err(|e| e.to_string())?;
        assert_eq!(deltas.len(), 4);
        for req in &deltas {
            assert_eq!(req.schema, FLEET_WORLD_DELTA_REQUEST_SCHEMA);
            assert_eq!(req.requester_host, "britton-mac-pro");
            assert_eq!(req.from_epoch, epoch);
            assert_eq!(req.target_namespaces.len(), 5);
            assert!(is_canonical_blake3_hex(&req.request_blake3));
        }
        Ok(())
    }

    #[test]
    fn vault_failover_plan_rejects_cgnat_unspecified_and_ts_net_hostnames_across_all_endpoints()
    -> Result<(), String> {
        let mut cgnat_manifest = sample_5_host_manifest()?;
        if let Some(peer) = cgnat_manifest.peers.first_mut() {
            peer.lan_ipv4 = Some("100.100.103.95".to_owned());
        }
        assert!(matches!(
            VaultFailoverPlan::from_fleet_manifest(&cgnat_manifest, "britton-mac-pro"),
            Err(AspenBridgeError::TailscaleCgnatDisallowed { .. })
        ));

        let mut unspec_manifest = sample_5_host_manifest()?;
        if let Some(peer) = unspec_manifest.peers.first_mut() {
            peer.lan_ipv4 = Some("0.0.0.0".to_owned());
        }
        assert!(matches!(
            VaultFailoverPlan::from_fleet_manifest(&unspec_manifest, "britton-mac-pro"),
            Err(AspenBridgeError::UnspecifiedIpDisallowed { .. })
        ));

        // Hostname (`*.ts.net`) in `endpoints["vault"]` must fail closed.
        let mut ts_hostname = sample_5_host_manifest()?;
        if let Some(peer) = ts_hostname.peers.first_mut() {
            let mut map = BTreeMap::new();
            let _ = map.insert(
                "vault".to_owned(),
                "https://aspen1.tailnet.ts.net:8443".to_owned(),
            );
            peer.endpoints = Some(map);
        }
        assert!(matches!(
            VaultFailoverPlan::from_fleet_manifest(&ts_hostname, "britton-mac-pro"),
            Err(AspenBridgeError::DisallowedEndpointHostname { .. })
        ));

        // CGNAT smuggled in a non-vault endpoint key (`endpoints["kiln_rpc"]`) must fail closed.
        let mut other_key_cgnat = sample_5_host_manifest()?;
        if let Some(peer) = other_key_cgnat.peers.first_mut() {
            let mut map = BTreeMap::new();
            let _ = map.insert(
                "kiln_rpc".to_owned(),
                format!("iroh://{}@100.100.103.95:9421", valid_key_hex(1)),
            );
            peer.endpoints = Some(map);
        }
        assert!(matches!(
            VaultFailoverPlan::from_fleet_manifest(&other_key_cgnat, "britton-mac-pro"),
            Err(AspenBridgeError::TailscaleCgnatDisallowed { .. })
        ));
        Ok(())
    }

    #[test]
    fn vault_failover_plan_enforces_quorum_rules() -> Result<(), String> {
        let mut even_voters = sample_5_host_manifest()?;
        if let Some(peer) = even_voters.peers.get_mut(2) {
            peer.raft_voter = false;
        }
        assert!(matches!(
            VaultFailoverPlan::from_fleet_manifest(&even_voters, "britton-mac-pro"),
            Err(AspenBridgeError::InvalidVoterQuorum { voters: 2 })
        ));

        let mut replica_only = sample_5_host_manifest()?;
        for peer in &mut replica_only.peers {
            peer.raft_voter = false;
        }
        let plan = VaultFailoverPlan::from_fleet_manifest(&replica_only, "britton-mac-pro")
            .map_err(|e| e.to_string())?;
        assert_eq!(
            plan.quorum,
            VaultQuorumMode::LocalPlusPeerReplicas {
                total_replicas: 5,
                remote_peers: 4,
            }
        );

        replica_only.peers.retain(|p| p.host == "britton-mac-pro");
        assert!(matches!(
            VaultFailoverPlan::from_fleet_manifest(&replica_only, "britton-mac-pro"),
            Err(AspenBridgeError::InsufficientQuorum { .. })
        ));
        Ok(())
    }

    #[test]
    fn catches_default_dependencies_sysinit_deadlock_self_loop_and_explicit_mount_cycle()
    -> Result<(), String> {
        let tmp1 = tempfile::tempdir().map_err(|e| e.to_string())?;
        write_file(
            tmp1.path(),
            "etc/systemd/system/early-missing-nodefaults.service",
            "[Unit]\nBefore=sysinit.target\n",
        )?;
        let r1 = verify_systemd_unit_dag(tmp1.path());
        assert!(!r1.passed);
        assert_eq!(r1.cycles.len(), 1);

        let tmp2 = tempfile::tempdir().map_err(|e| e.to_string())?;
        write_file(
            tmp2.path(),
            "etc/systemd/system/selfloop.service",
            "[Unit]\nAfter=selfloop.service\n",
        )?;
        write_file(
            tmp2.path(),
            "etc/systemd/system/alpha.service",
            "[Unit]\nAfter=beta.service\n",
        )?;
        write_file(
            tmp2.path(),
            "etc/systemd/system/beta.service",
            "[Unit]\nAfter=alpha.service\n",
        )?;
        let r2 = verify_systemd_unit_dag(tmp2.path());
        assert!(!r2.passed);
        assert_eq!(r2.cycles.len(), 2);

        let tmp3 = tempfile::tempdir().map_err(|e| e.to_string())?;
        write_file(
            tmp3.path(),
            "etc/systemd/system/boot.mount",
            "[Mount]\nWhat=/dev/disk/by-uuid/DEAD-BEEF\nWhere=/boot\nType=vfat\n",
        )?;
        write_file(
            tmp3.path(),
            "etc/systemd/system/vendorfw.service",
            "[Unit]\nDefaultDependencies=no\nBefore=systemd-udevd.service\nRequiresMountsFor=/boot\n",
        )?;
        let r3 = verify_systemd_unit_dag(tmp3.path());
        assert!(!r3.passed);
        assert_eq!(r3.cycles.len(), 1);
        Ok(())
    }

    #[test]
    fn ed25519_strict_verification_rejects_weak_keys_tamper_and_partial_signatures()
    -> Result<(), String> {
        let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
        build_healthy_mac_pro_generation(tmp.path())?;
        let report = verify_generation_preflight(tmp.path());
        assert!(report.passed);

        let key = SigningKey::from_bytes(&[99u8; 32]);
        let trusted = trusted_set_for(&key);
        let signed =
            sign_promotion_proof_bundle(&report.proof_bundle, &key).map_err(|e| e.to_string())?;
        verify_promotion_proof_bundle(&signed, &trusted).map_err(|e| e.to_string())?;

        // Weak / identity point Ed25519 key (0x01 followed by 31 zero bytes) must fail closed.
        let mut weak_set = BTreeSet::new();
        let _ = weak_set
            .insert("0100000000000000000000000000000000000000000000000000000000000000".to_owned());
        assert!(matches!(
            verify_promotion_proof_bundle(&signed, &weak_set),
            Err(AspenBridgeError::WeakSigningKey { .. })
        ));

        // Empty trusted signer set fails closed.
        assert!(matches!(
            verify_promotion_proof_bundle(&signed, &BTreeSet::new()),
            Err(AspenBridgeError::NoTrustedSigners)
        ));

        // Flip a nibble in signature_ed25519.
        let mut bad_sig = signed.clone();
        if let Some(sig) = bad_sig.signature_ed25519.as_mut() {
            let flipped = if sig.starts_with('0') { '1' } else { '0' };
            sig.replace_range(0..1, &flipped.to_string());
        }
        assert!(matches!(
            verify_promotion_proof_bundle(&bad_sig, &trusted),
            Err(AspenBridgeError::SignatureVerificationFailed { .. })
        ));

        // Partial signature (public key without signature).
        let mut partial = signed;
        partial.signature_ed25519 = None;
        assert!(matches!(
            verify_promotion_proof_bundle(&partial, &trusted),
            Err(AspenBridgeError::SignatureVerificationFailed { .. })
        ));
        Ok(())
    }
}
