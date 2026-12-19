//! Cryptographically signed `iroh-smol-kv` fleet desired-state and live-telemetry
//! convergence mesh, pre-ENOSPC disk headroom gate, and pure FCIS zero-SSH
//! pull-convergence planner.
//!
//! # Architecture (Hexagonal / FCIS)
//!
//! - **Pure core**:
//!   - Canonical JSON serialization + domain-separated Ed25519 signing/verification
//!     ([`SignedEnvelope`], [`sign_desired_generation`], [`verify_desired_generation`],
//!     [`sign_live_telemetry`], [`verify_live_telemetry`]).
//!   - Pre-ENOSPC disk headroom evaluator ([`evaluate_disk_health`]) that warns at
//!     `>= 85%` used and blocks convergence at `>= 90%` used, `< min_free_bytes`,
//!     zero total, or corrupted `disk_free_bytes > disk_total_bytes`.
//!   - Fail-closed zero-SSH convergence planner ([`plan_host_convergence`]) with
//!     replay/downgrade, clock-skew, telemetry-staleness, and host-binding checks.
//! - **Async Iroh shell**:
//!   - [`FleetStateMesh`] running `iroh::Endpoint`, allowlist-gated `iroh_gossip::Gossip`,
//!     and bounded-expiry `iroh_smol_kv::Client` over `iroh::protocol::Router`, syncing
//!     `/desired/<endpoint_id>` and `/live/<endpoint_id>` across explicitly allowlisted
//!     peers while rejecting unsigned, untrusted, tampered, or expired records fail-closed.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use iroh::address_lookup::MemoryLookup;
use iroh::endpoint::{Connection, presets};
use iroh::protocol::{AcceptError, ProtocolHandler, Router};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMode, SecretKey, Watcher};
use iroh_gossip::{Gossip, TopicId};
use iroh_smol_kv::{Client as KvClient, Config as KvConfig, ExpiryConfig, WriteScope};
use serde::{Deserialize, Serialize};
use serde_json::{Map as JsonMap, Value as JsonValue};

use crate::framed_wire::{hex_nibble_lower, is_canonical_blake3_hex};

/// Canonical Iroh ALPN for signed fleet desired-state and live-telemetry sync.
pub const FLEET_STATE_ALPN: &[u8] = b"/onix/fleet-state/1";
/// Canonical Iroh ALPN for zero-SSH generation deploy notifications/streams.
pub const DEPLOY_ALPN: &[u8] = b"/onix/deploy/1";

/// Schema identifier for [`DesiredHostGeneration`].
pub const DESIRED_HOST_GENERATION_SCHEMA: &str = "onix.desired-gen.v1";
/// Schema identifier for [`LiveHostTelemetry`].
pub const LIVE_HOST_TELEMETRY_SCHEMA: &str = "onix.live-telemetry.v1";

/// Domain-separation prefix for Ed25519 signatures over [`DesiredHostGeneration`].
pub const SIGNED_ENVELOPE_DOMAIN_DESIRED: &[u8] = b"onix.fleet-state.desired-gen.v1\0";
/// Domain-separation prefix for Ed25519 signatures over [`LiveHostTelemetry`].
pub const SIGNED_ENVELOPE_DOMAIN_LIVE: &[u8] = b"onix.fleet-state.live-telemetry.v1\0";

/// Default minimum free disk bytes required before convergence (1 GiB).
pub const DEFAULT_MIN_FREE_BYTES: u64 = 1024 * 1024 * 1024;
/// Disk usage percentage at or above which a warning is emitted.
pub const DISK_WARN_USED_PCT: u8 = 85;
/// Disk usage percentage at or above which convergence is blocked to prevent ENOSPC.
pub const DISK_CRITICAL_USED_PCT: u8 = 90;
/// Default maximum future clock skew tolerated on `issued_ms` / `reported_ms` (60 seconds).
pub const DEFAULT_MAX_FUTURE_SKEW_MS: u64 = 60_000;
/// Default maximum age tolerated for host live telemetry before failing closed (5 minutes).
pub const DEFAULT_MAX_TELEMETRY_AGE_MS: u64 = 300_000;
/// Default bounded expiry horizon for `iroh-smol-kv` entries (1 hour).
pub const DEFAULT_KV_EXPIRY_HORIZON: Duration = Duration::from_secs(3_600);
/// Default expiry sweep interval for `iroh-smol-kv`.
pub const DEFAULT_KV_EXPIRY_CHECK_INTERVAL: Duration = Duration::from_secs(60);

/// Maximum serialized byte size of a signed fleet-state envelope stored in `iroh-smol-kv`.
pub const MAX_SIGNED_ENVELOPE_BYTES: usize = 32 * 1024;
/// Maximum byte length of a hostname field.
pub const MAX_HOST_NAME_BYTES: usize = 128;
/// Maximum byte length of a `config_rev` identifier.
pub const MAX_CONFIG_REV_BYTES: usize = 128;
/// Maximum byte length of a Nix store path.
pub const MAX_STORE_PATH_BYTES: usize = 512;
/// Maximum number of `running_pid_exe_hashes` entries per telemetry record.
pub const MAX_RUNNING_PID_HASHES: usize = 256;
/// Maximum number of `failed_units` entries per telemetry record.
pub const MAX_FAILED_UNITS: usize = 128;
/// Maximum byte length of a unit or process identifier in telemetry.
pub const MAX_UNIT_NAME_BYTES: usize = 128;
/// Maximum bootstrap peers accepted by [`FleetStateMesh`].
pub const MAX_FLEET_PEERS: usize = 256;
/// Bounded timeout waiting for local Iroh endpoint address initialization.
pub const ENDPOINT_ADDR_INIT_TIMEOUT: Duration = Duration::from_secs(5);
/// Key prefix for desired host generation envelopes in `iroh-smol-kv`.
pub const DESIRED_KEY_PREFIX: &str = "/desired/";
/// Key prefix for live host telemetry envelopes in `iroh-smol-kv`.
pub const LIVE_KEY_PREFIX: &str = "/live/";

const ED25519_PUBLIC_KEY_HEX_LEN: usize = 64;
const ED25519_SIGNATURE_HEX_LEN: usize = 128;
const NIX_STORE_PREFIX: &str = "/nix/store/";
const NIX_STORE_HASH_LEN: usize = 32;
const PEER_DENIED_CLOSE_CODE: u32 = 403;

/// Derive the default deterministic `iroh-gossip` [`TopicId`] bound to [`FLEET_STATE_ALPN`].
#[must_use]
pub fn default_fleet_state_topic_id() -> TopicId {
    let digest = blake3::hash(FLEET_STATE_ALPN);
    TopicId::from_bytes(*digest.as_bytes())
}

/// Format the canonical `iroh-smol-kv` key for a host's desired generation.
#[must_use]
pub fn desired_state_key(endpoint_id: &str) -> String {
    format!("{DESIRED_KEY_PREFIX}{endpoint_id}")
}

/// Format the canonical `iroh-smol-kv` key for a host's live telemetry.
#[must_use]
pub fn live_telemetry_key(endpoint_id: &str) -> String {
    format!("{LIVE_KEY_PREFIX}{endpoint_id}")
}

/// Fail-closed error type for signed fleet state, convergence planning, and mesh sync.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FleetStateError {
    InvalidSchema {
        expected: String,
        actual: String,
    },
    InvalidHostName,
    InvalidConfigRev,
    InvalidEndpointId {
        field: String,
    },
    InvalidStorePath {
        field: String,
    },
    InvalidDigest {
        field: String,
    },
    InvalidTimestampRange {
        issued_ms: u64,
        expires_ms: u64,
    },
    EnvelopeExpired {
        now_ms: u64,
        expires_ms: u64,
    },
    FutureIssuedTimestamp {
        issued_ms: u64,
        now_ms: u64,
        max_future_skew_ms: u64,
    },
    DowngradeOrReplayRejected {
        issued_ms: u64,
        min_issued_ms: u64,
    },
    StaleTelemetry {
        reported_ms: u64,
        now_ms: u64,
        max_telemetry_age_ms: u64,
    },
    TelemetryFromFuture {
        reported_ms: u64,
        now_ms: u64,
        max_future_skew_ms: u64,
    },
    InvalidDiskMetrics {
        disk_free_bytes: u64,
        disk_total_bytes: u64,
    },
    HostMismatch {
        desired_host: String,
        live_host: String,
    },
    EndpointMismatch {
        expected: String,
        actual: String,
    },
    PeerNotAllowlisted {
        peer_id: String,
    },
    UntrustedAuthority {
        signer: String,
    },
    SignerEndpointMismatch {
        signer: String,
        endpoint_id: String,
    },
    InvalidSignatureEncoding,
    InvalidSignature,
    TelemetryLimitExceeded {
        field: String,
        count: usize,
        max: usize,
    },
    InvalidTelemetryEntry {
        field: String,
    },
    EnvelopeTooLarge {
        len: usize,
        max: usize,
    },
    PeerCapacityExceeded {
        max: usize,
    },
    InvalidConfig {
        reason: String,
    },
    Encoding {
        reason: String,
    },
    Transport {
        detail: String,
    },
}

impl fmt::Display for FleetStateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSchema { expected, actual } => {
                write!(f, "invalid schema '{actual}'; expected '{expected}'")
            }
            Self::InvalidHostName => write!(
                f,
                "host name is empty, oversized, or contains disallowed characters"
            ),
            Self::InvalidConfigRev => write!(
                f,
                "config_rev is empty, oversized, or contains control characters"
            ),
            Self::InvalidEndpointId { field } => {
                write!(
                    f,
                    "field '{field}' must be a canonical 64-hex Ed25519 EndpointId"
                )
            }
            Self::InvalidStorePath { field } => {
                write!(
                    f,
                    "field '{field}' must be a valid /nix/store/<32char>-<name> path"
                )
            }
            Self::InvalidDigest { field } => {
                write!(
                    f,
                    "field '{field}' must be a canonical lowercase 64-hex BLAKE3 digest"
                )
            }
            Self::InvalidTimestampRange {
                issued_ms,
                expires_ms,
            } => write!(
                f,
                "invalid envelope timestamp range: issued_ms={issued_ms} must be < expires_ms={expires_ms}"
            ),
            Self::EnvelopeExpired { now_ms, expires_ms } => {
                write!(
                    f,
                    "signed envelope expired at {expires_ms} (now_ms={now_ms})"
                )
            }
            Self::FutureIssuedTimestamp {
                issued_ms,
                now_ms,
                max_future_skew_ms,
            } => write!(
                f,
                "desired envelope issued_ms={issued_ms} exceeds now_ms={now_ms} + max_future_skew_ms={max_future_skew_ms}"
            ),
            Self::DowngradeOrReplayRejected {
                issued_ms,
                min_issued_ms,
            } => write!(
                f,
                "desired envelope issued_ms={issued_ms} is older than minimum monotonic watermark {min_issued_ms}"
            ),
            Self::StaleTelemetry {
                reported_ms,
                now_ms,
                max_telemetry_age_ms,
            } => write!(
                f,
                "live telemetry reported_ms={reported_ms} is stale relative to now_ms={now_ms} (max age {max_telemetry_age_ms}ms)"
            ),
            Self::TelemetryFromFuture {
                reported_ms,
                now_ms,
                max_future_skew_ms,
            } => write!(
                f,
                "live telemetry reported_ms={reported_ms} exceeds now_ms={now_ms} + max_future_skew_ms={max_future_skew_ms}"
            ),
            Self::InvalidDiskMetrics {
                disk_free_bytes,
                disk_total_bytes,
            } => write!(
                f,
                "invalid disk telemetry: disk_free_bytes={disk_free_bytes}, disk_total_bytes={disk_total_bytes}"
            ),
            Self::HostMismatch {
                desired_host,
                live_host,
            } => write!(
                f,
                "desired host '{desired_host}' does not match live telemetry host '{live_host}'"
            ),
            Self::EndpointMismatch { expected, actual } => {
                write!(
                    f,
                    "envelope endpoint_id '{actual}' does not match expected '{expected}'"
                )
            }
            Self::PeerNotAllowlisted { peer_id } => {
                write!(f, "peer '{peer_id}' is not in fleet allowed_peers")
            }
            Self::UntrustedAuthority { signer } => {
                write!(f, "signer '{signer}' is not in trusted_authority_keys")
            }
            Self::SignerEndpointMismatch {
                signer,
                endpoint_id,
            } => write!(
                f,
                "telemetry signer '{signer}' does not match payload endpoint_id '{endpoint_id}'"
            ),
            Self::InvalidSignatureEncoding => {
                write!(
                    f,
                    "signature_hex must be canonical lowercase 128-hex Ed25519 bytes"
                )
            }
            Self::InvalidSignature => write!(f, "Ed25519 signature verification failed"),
            Self::TelemetryLimitExceeded { field, count, max } => {
                write!(
                    f,
                    "telemetry field '{field}' count {count} exceeds limit {max}"
                )
            }
            Self::InvalidTelemetryEntry { field } => {
                write!(
                    f,
                    "telemetry field '{field}' contains an invalid or oversized entry"
                )
            }
            Self::EnvelopeTooLarge { len, max } => {
                write!(f, "signed envelope length {len} exceeds bound {max} bytes")
            }
            Self::PeerCapacityExceeded { max } => {
                write!(f, "bootstrap peer count exceeds maximum {max}")
            }
            Self::InvalidConfig { reason } => {
                write!(f, "invalid fleet state mesh config: {reason}")
            }
            Self::Encoding { reason } => write!(f, "canonical encoding failed: {reason}"),
            Self::Transport { detail } => write!(f, "fleet state transport error: {detail}"),
        }
    }
}

impl std::error::Error for FleetStateError {}

/// Cryptographically signed envelope binding a payload to an Ed25519 signer.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedEnvelope<T> {
    pub payload: T,
    /// Lowercase 64-hex Ed25519 verifying key (matching Iroh [`EndpointId`] encoding).
    pub signer_public_key: String,
    /// Lowercase 128-hex Ed25519 signature over `domain || canonical_json(payload)`.
    pub signature_hex: String,
}

/// Authority-signed desired generation state for a single fleet host.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DesiredHostGeneration {
    pub schema: String,
    pub host: String,
    pub endpoint_id: String,
    pub config_rev: String,
    pub generation_store_path: String,
    pub generation_blake3: String,
    pub receipt_blake3: String,
    pub rollout_wave: u32,
    pub issued_ms: u64,
    pub expires_ms: u64,
}

/// Host-signed live operational telemetry published into `iroh-smol-kv`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LiveHostTelemetry {
    pub schema: String,
    pub host: String,
    pub endpoint_id: String,
    pub current_gen_store_path: String,
    pub current_gen_blake3: String,
    pub running_pid_exe_hashes: BTreeMap<String, String>,
    pub disk_free_bytes: u64,
    pub disk_total_bytes: u64,
    pub failed_units: Vec<String>,
    pub raft_commit_index: Option<u64>,
    pub reported_ms: u64,
}

/// Disk headroom classification returned by [`evaluate_disk_health`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiskHealthStatus {
    Healthy,
    Warning,
    CriticalEnospcRisk,
}

/// Pre-ENOSPC disk headroom assessment for a host.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DiskHealthReport {
    pub status: DiskHealthStatus,
    pub disk_free_bytes: u64,
    pub disk_total_bytes: u64,
    pub used_pct: u8,
    pub min_free_bytes: u64,
    pub blocks_convergence: bool,
    pub reason: String,
}

/// Reason convergence was blocked by local safety gates.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ConvergenceBlockReason {
    DiskHeadroomInsufficient {
        disk_free_bytes: u64,
        disk_total_bytes: u64,
        used_pct: u8,
        min_free_bytes: u64,
    },
}

/// Reason convergence was deferred pending fleet-wide readiness.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ConvergenceDeferReason {
    RaftQuorumUnhealthy,
    EarlierWavesPending { rollout_wave: u32 },
}

/// Pure zero-SSH convergence decision emitted by [`plan_host_convergence`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ConvergenceAction {
    AlreadyConverged,
    Blocked {
        reason: ConvergenceBlockReason,
    },
    Deferred {
        reason: ConvergenceDeferReason,
    },
    Converge {
        generation_store_path: String,
        generation_blake3: String,
        receipt_blake3: String,
    },
}

/// Typed input bundle for [`plan_host_convergence`].
#[derive(Clone, Debug)]
pub struct HostConvergenceInput<'a> {
    pub self_endpoint_id: &'a str,
    pub trusted_authority_keys: &'a BTreeSet<String>,
    pub desired: &'a SignedEnvelope<DesiredHostGeneration>,
    pub live: &'a LiveHostTelemetry,
    pub raft_quorum_ok: bool,
    pub earlier_waves_converged: bool,
    pub now_ms: u64,
    pub min_free_bytes: u64,
    /// Optional monotonic watermark: reject desired envelopes with `issued_ms < min_issued_ms`.
    pub min_issued_ms: Option<u64>,
    /// Maximum allowed future clock skew for `issued_ms` and `reported_ms`.
    pub max_future_skew_ms: u64,
    /// Maximum allowed age for `live.reported_ms` relative to `now_ms`.
    pub max_telemetry_age_ms: u64,
}

/// Validate a canonical `/nix/store/<32char>-<name>` store path.
///
/// Enforces Nix base32 hash characters (`0123456789abcdfghijklmnpqrsvwxyz`),
/// exact 32-character hash prefix, non-empty safe store name, and zero path
/// separators or traversal sequences.
///
/// # Errors
/// Returns [`FleetStateError::InvalidStorePath`] if the store path violates format rules.
pub fn validate_nix_store_path(path: &str, field: &str) -> Result<(), FleetStateError> {
    if path.len() > MAX_STORE_PATH_BYTES {
        return Err(FleetStateError::InvalidStorePath {
            field: field.to_owned(),
        });
    }
    let Some(rest) = path.strip_prefix(NIX_STORE_PREFIX) else {
        return Err(FleetStateError::InvalidStorePath {
            field: field.to_owned(),
        });
    };
    if rest.contains('/') || rest.contains("..") {
        return Err(FleetStateError::InvalidStorePath {
            field: field.to_owned(),
        });
    }
    let Some((hash_part, name_part)) = rest.split_once('-') else {
        return Err(FleetStateError::InvalidStorePath {
            field: field.to_owned(),
        });
    };
    if hash_part.len() != NIX_STORE_HASH_LEN || !hash_part.bytes().all(is_nix_base32_byte) {
        return Err(FleetStateError::InvalidStorePath {
            field: field.to_owned(),
        });
    }
    if name_part.is_empty()
        || name_part.starts_with('.')
        || !name_part.bytes().all(is_valid_store_name_byte)
    {
        return Err(FleetStateError::InvalidStorePath {
            field: field.to_owned(),
        });
    }
    Ok(())
}

fn is_nix_base32_byte(b: u8) -> bool {
    matches!(
        b,
        b'0'..=b'9' | b'a'..=b'd' | b'f'..=b'n' | b'p'..=b's' | b'v'..=b'z'
    )
}

fn is_valid_store_name_byte(b: u8) -> bool {
    matches!(
        b,
        b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' | b'+' | b'-' | b'.' | b'_' | b'?' | b'='
    )
}

/// Validate a canonical lowercase 64-hex Ed25519 public key / Iroh [`EndpointId`].
///
/// # Errors
/// Returns [`FleetStateError::InvalidEndpointId`] if malformed or not a valid Ed25519 point.
pub fn parse_ed25519_public_key_hex(
    hex_str: &str,
    field: &str,
) -> Result<VerifyingKey, FleetStateError> {
    if hex_str.len() != ED25519_PUBLIC_KEY_HEX_LEN
        || !hex_str
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(FleetStateError::InvalidEndpointId {
            field: field.to_owned(),
        });
    }
    let bytes =
        decode_hex_fixed::<32>(hex_str).ok_or_else(|| FleetStateError::InvalidEndpointId {
            field: field.to_owned(),
        })?;
    VerifyingKey::from_bytes(&bytes).map_err(|_| FleetStateError::InvalidEndpointId {
        field: field.to_owned(),
    })
}

/// Encode bytes as canonical lowercase hex.
#[must_use]
pub fn encode_hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len().saturating_mul(2));
    for &byte in bytes {
        let hi = usize::from(byte >> 4);
        let lo = usize::from(byte & 0x0f);
        if let Some(&c) = HEX.get(hi) {
            out.push(char::from(c));
        }
        if let Some(&c) = HEX.get(lo) {
            out.push(char::from(c));
        }
    }
    out
}

/// Return the canonical lowercase 64-hex verifying key string for an Ed25519 [`SigningKey`].
#[must_use]
pub fn signing_key_public_hex(signing_key: &SigningKey) -> String {
    encode_hex_lower(signing_key.verifying_key().as_bytes())
}

/// Derive the canonical lowercase 64-hex Ed25519 public key from a 32-byte secret seed.
#[must_use]
pub fn ed25519_public_key_hex_from_seed(seed: &[u8; 32]) -> String {
    signing_key_public_hex(&SigningKey::from_bytes(seed))
}

/// Convert an Iroh [`SecretKey`] into its underlying Ed25519 [`SigningKey`].
#[must_use]
pub fn ed25519_signing_key_from_iroh(secret_key: &SecretKey) -> SigningKey {
    SigningKey::from_bytes(&secret_key.to_bytes())
}

fn decode_hex_fixed<const N: usize>(hex: &str) -> Option<[u8; N]> {
    let expected_len = N.checked_mul(2)?;
    if hex.len() != expected_len {
        return None;
    }
    let mut out = [0u8; N];
    let bytes = hex.as_bytes();
    for (idx, slot) in out.iter_mut().enumerate() {
        let hi_idx = idx.checked_mul(2)?;
        let lo_idx = hi_idx.checked_add(1)?;
        let hi = hex_nibble_lower(*bytes.get(hi_idx)?)?;
        let lo = hex_nibble_lower(*bytes.get(lo_idx)?)?;
        *slot = (hi << 4) | lo;
    }
    Some(out)
}

fn validate_host_name(host: &str) -> Result<(), FleetStateError> {
    if host.is_empty()
        || host.len() > MAX_HOST_NAME_BYTES
        || !host
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' | b'-' | b'.' | b'_'))
    {
        return Err(FleetStateError::InvalidHostName);
    }
    Ok(())
}

fn validate_config_rev(rev: &str) -> Result<(), FleetStateError> {
    if rev.is_empty()
        || rev.len() > MAX_CONFIG_REV_BYTES
        || rev
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err(FleetStateError::InvalidConfigRev);
    }
    Ok(())
}

fn validate_unit_name(name: &str, field: &str) -> Result<(), FleetStateError> {
    if name.is_empty()
        || name.len() > MAX_UNIT_NAME_BYTES
        || name.bytes().any(|b| b.is_ascii_control())
    {
        return Err(FleetStateError::InvalidTelemetryEntry {
            field: field.to_owned(),
        });
    }
    Ok(())
}

const MAX_JSON_CANONICAL_DEPTH: usize = 64;
const MAX_VERIFIED_FLEET_HOSTS: usize = 512;

/// Produce deterministic canonical JSON bytes (sorted object keys, compact encoding).
///
/// # Errors
/// Returns [`FleetStateError::Encoding`] if serialization fails or JSON nesting exceeds [`MAX_JSON_CANONICAL_DEPTH`].
pub fn canonical_json_bytes<T: Serialize>(value: &T) -> Result<Vec<u8>, FleetStateError> {
    let raw = serde_json::to_value(value).map_err(|err| FleetStateError::Encoding {
        reason: err.to_string(),
    })?;
    let canonical = canonicalize_json_value(raw)?;
    serde_json::to_vec(&canonical).map_err(|err| FleetStateError::Encoding {
        reason: err.to_string(),
    })
}

enum CanonFrame {
    Object {
        pending: std::vec::IntoIter<(String, JsonValue)>,
        current_key: String,
        sorted: BTreeMap<String, JsonValue>,
        max_entries: usize,
    },
    Array {
        pending: std::vec::IntoIter<JsonValue>,
        items: Vec<JsonValue>,
        cap: usize,
    },
}

enum CanonStep {
    Descend(JsonValue),
    Deliver(JsonValue),
}

fn canonicalize_json_value(root: JsonValue) -> Result<JsonValue, FleetStateError> {
    let mut stack: Vec<CanonFrame> = Vec::with_capacity(MAX_JSON_CANONICAL_DEPTH);
    let mut step = CanonStep::Descend(root);

    loop {
        match step {
            CanonStep::Descend(JsonValue::Object(map)) => {
                if map.is_empty() {
                    step = CanonStep::Deliver(JsonValue::Object(JsonMap::new()));
                    continue;
                }
                if stack.len() >= MAX_JSON_CANONICAL_DEPTH {
                    return Err(FleetStateError::Encoding {
                        reason: format!(
                            "JSON nesting depth exceeds maximum {MAX_JSON_CANONICAL_DEPTH}"
                        ),
                    });
                }
                let max_entries = map.len();
                let mut pairs = Vec::with_capacity(max_entries);
                for pair in map {
                    if pairs.len() < max_entries {
                        pairs.push(pair);
                    }
                }
                let mut pending = pairs.into_iter();
                if let Some((first_key, first_val)) = pending.next() {
                    stack.push(CanonFrame::Object {
                        pending,
                        current_key: first_key,
                        sorted: BTreeMap::new(),
                        max_entries,
                    });
                    step = CanonStep::Descend(first_val);
                } else {
                    step = CanonStep::Deliver(JsonValue::Object(JsonMap::new()));
                }
            }
            CanonStep::Descend(JsonValue::Array(arr)) => {
                if arr.is_empty() {
                    step = CanonStep::Deliver(JsonValue::Array(Vec::new()));
                    continue;
                }
                if stack.len() >= MAX_JSON_CANONICAL_DEPTH {
                    return Err(FleetStateError::Encoding {
                        reason: format!(
                            "JSON nesting depth exceeds maximum {MAX_JSON_CANONICAL_DEPTH}"
                        ),
                    });
                }
                let cap = arr.len();
                let mut pending = arr.into_iter();
                if let Some(first_val) = pending.next() {
                    stack.push(CanonFrame::Array {
                        pending,
                        items: Vec::with_capacity(cap),
                        cap,
                    });
                    step = CanonStep::Descend(first_val);
                } else {
                    step = CanonStep::Deliver(JsonValue::Array(Vec::new()));
                }
            }
            CanonStep::Descend(other) => {
                step = CanonStep::Deliver(other);
            }
            CanonStep::Deliver(ready) => match stack.pop() {
                None => return Ok(ready),
                Some(CanonFrame::Object {
                    mut pending,
                    current_key,
                    mut sorted,
                    max_entries,
                }) => {
                    if sorted.len() < max_entries {
                        sorted.insert(current_key, ready);
                    }
                    if let Some((next_key, next_val)) = pending.next() {
                        if stack.len() < MAX_JSON_CANONICAL_DEPTH {
                            stack.push(CanonFrame::Object {
                                pending,
                                current_key: next_key,
                                sorted,
                                max_entries,
                            });
                        }
                        step = CanonStep::Descend(next_val);
                    } else {
                        let out_cap = sorted.len();
                        let mut out = JsonMap::with_capacity(out_cap);
                        for (k, v) in sorted {
                            if out.len() < out_cap {
                                out.insert(k, v);
                            }
                        }
                        step = CanonStep::Deliver(JsonValue::Object(out));
                    }
                }
                Some(CanonFrame::Array {
                    mut pending,
                    mut items,
                    cap,
                }) => {
                    if items.len() < cap {
                        items.push(ready);
                    }
                    if let Some(next_val) = pending.next() {
                        if stack.len() < MAX_JSON_CANONICAL_DEPTH {
                            stack.push(CanonFrame::Array {
                                pending,
                                items,
                                cap,
                            });
                        }
                        step = CanonStep::Descend(next_val);
                    } else {
                        step = CanonStep::Deliver(JsonValue::Array(items));
                    }
                }
            },
        }
    }
}

fn signing_preimage<T: Serialize>(domain: &[u8], payload: &T) -> Result<Vec<u8>, FleetStateError> {
    let canonical = canonical_json_bytes(payload)?;
    let mut preimage = Vec::with_capacity(domain.len().saturating_add(canonical.len()));
    preimage.extend_from_slice(domain);
    preimage.extend_from_slice(&canonical);
    Ok(preimage)
}

fn sign_envelope<T: Serialize>(
    domain: &[u8],
    payload: T,
    signing_key: &SigningKey,
) -> Result<SignedEnvelope<T>, FleetStateError> {
    let preimage = signing_preimage(domain, &payload)?;
    let signature = signing_key.sign(&preimage);
    Ok(SignedEnvelope {
        payload,
        signer_public_key: signing_key_public_hex(signing_key),
        signature_hex: encode_hex_lower(&signature.to_bytes()),
    })
}

fn verify_envelope_signature<T: Serialize>(
    domain: &[u8],
    envelope: &SignedEnvelope<T>,
) -> Result<VerifyingKey, FleetStateError> {
    let verifying_key =
        parse_ed25519_public_key_hex(&envelope.signer_public_key, "signer_public_key")?;
    if envelope.signature_hex.len() != ED25519_SIGNATURE_HEX_LEN
        || !envelope
            .signature_hex
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(FleetStateError::InvalidSignatureEncoding);
    }
    let sig_bytes = decode_hex_fixed::<64>(&envelope.signature_hex)
        .ok_or(FleetStateError::InvalidSignatureEncoding)?;
    let signature = Signature::from_bytes(&sig_bytes);
    let preimage = signing_preimage(domain, &envelope.payload)?;
    verifying_key
        .verify_strict(&preimage, &signature)
        .map_err(|_| FleetStateError::InvalidSignature)?;
    Ok(verifying_key)
}

impl DesiredHostGeneration {
    /// Validate structural fields, store path, digests, and timestamp bounds.
    ///
    /// # Errors
    /// Returns [`FleetStateError`] on any malformed field.
    pub fn validate(&self) -> Result<(), FleetStateError> {
        if self.schema != DESIRED_HOST_GENERATION_SCHEMA {
            return Err(FleetStateError::InvalidSchema {
                expected: DESIRED_HOST_GENERATION_SCHEMA.to_owned(),
                actual: self.schema.clone(),
            });
        }
        validate_host_name(&self.host)?;
        let _ = parse_ed25519_public_key_hex(&self.endpoint_id, "desired.endpoint_id")?;
        validate_config_rev(&self.config_rev)?;
        validate_nix_store_path(&self.generation_store_path, "desired.generation_store_path")?;
        if !is_canonical_blake3_hex(&self.generation_blake3) {
            return Err(FleetStateError::InvalidDigest {
                field: "desired.generation_blake3".to_owned(),
            });
        }
        if !is_canonical_blake3_hex(&self.receipt_blake3) {
            return Err(FleetStateError::InvalidDigest {
                field: "desired.receipt_blake3".to_owned(),
            });
        }
        if self.issued_ms == 0 || self.expires_ms <= self.issued_ms {
            return Err(FleetStateError::InvalidTimestampRange {
                issued_ms: self.issued_ms,
                expires_ms: self.expires_ms,
            });
        }
        Ok(())
    }
}

impl LiveHostTelemetry {
    /// Validate structural fields, store path, digests, disk consistency, and bounded sizes.
    ///
    /// # Errors
    /// Returns [`FleetStateError`] on any malformed, inconsistent, or oversized field.
    pub fn validate(&self) -> Result<(), FleetStateError> {
        if self.schema != LIVE_HOST_TELEMETRY_SCHEMA {
            return Err(FleetStateError::InvalidSchema {
                expected: LIVE_HOST_TELEMETRY_SCHEMA.to_owned(),
                actual: self.schema.clone(),
            });
        }
        validate_host_name(&self.host)?;
        let _ = parse_ed25519_public_key_hex(&self.endpoint_id, "live.endpoint_id")?;
        validate_nix_store_path(&self.current_gen_store_path, "live.current_gen_store_path")?;
        if !is_canonical_blake3_hex(&self.current_gen_blake3) {
            return Err(FleetStateError::InvalidDigest {
                field: "live.current_gen_blake3".to_owned(),
            });
        }
        if self.disk_total_bytes == 0 || self.disk_free_bytes > self.disk_total_bytes {
            return Err(FleetStateError::InvalidDiskMetrics {
                disk_free_bytes: self.disk_free_bytes,
                disk_total_bytes: self.disk_total_bytes,
            });
        }
        if self.reported_ms == 0 {
            return Err(FleetStateError::InvalidTelemetryEntry {
                field: "live.reported_ms".to_owned(),
            });
        }
        if self.running_pid_exe_hashes.len() > MAX_RUNNING_PID_HASHES {
            return Err(FleetStateError::TelemetryLimitExceeded {
                field: "live.running_pid_exe_hashes".to_owned(),
                count: self.running_pid_exe_hashes.len(),
                max: MAX_RUNNING_PID_HASHES,
            });
        }
        for (proc_name, exe_hash) in &self.running_pid_exe_hashes {
            validate_unit_name(proc_name, "live.running_pid_exe_hashes")?;
            if !is_canonical_blake3_hex(exe_hash) {
                return Err(FleetStateError::InvalidDigest {
                    field: "live.running_pid_exe_hashes".to_owned(),
                });
            }
        }
        if self.failed_units.len() > MAX_FAILED_UNITS {
            return Err(FleetStateError::TelemetryLimitExceeded {
                field: "live.failed_units".to_owned(),
                count: self.failed_units.len(),
                max: MAX_FAILED_UNITS,
            });
        }
        for unit in &self.failed_units {
            validate_unit_name(unit, "live.failed_units")?;
        }
        Ok(())
    }
}

/// Validate and sign a [`DesiredHostGeneration`] with an operator/authority Ed25519 key.
///
/// # Errors
/// Returns [`FleetStateError`] if the payload fails validation or encoding.
pub fn sign_desired_generation(
    payload: DesiredHostGeneration,
    authority_key: &SigningKey,
) -> Result<SignedEnvelope<DesiredHostGeneration>, FleetStateError> {
    payload.validate()?;
    sign_envelope(SIGNED_ENVELOPE_DOMAIN_DESIRED, payload, authority_key)
}

/// Validate and sign a [`DesiredHostGeneration`] using a raw 32-byte Ed25519 secret seed.
///
/// # Errors
/// Returns [`FleetStateError`] if the payload fails validation or encoding.
pub fn sign_desired_generation_from_seed(
    payload: DesiredHostGeneration,
    authority_seed: &[u8; 32],
) -> Result<SignedEnvelope<DesiredHostGeneration>, FleetStateError> {
    let key = SigningKey::from_bytes(authority_seed);
    sign_desired_generation(payload, &key)
}

/// Verify a signed [`DesiredHostGeneration`] fail-closed against `trusted_authority_keys`
/// and `now_ms`.
///
/// # Errors
/// Returns [`FleetStateError`] if untrusted, tampered, expired, or structurally invalid.
pub fn verify_desired_generation(
    envelope: &SignedEnvelope<DesiredHostGeneration>,
    trusted_authority_keys: &BTreeSet<String>,
    now_ms: u64,
) -> Result<(), FleetStateError> {
    if !trusted_authority_keys.contains(&envelope.signer_public_key) {
        return Err(FleetStateError::UntrustedAuthority {
            signer: envelope.signer_public_key.clone(),
        });
    }
    let _ = verify_envelope_signature(SIGNED_ENVELOPE_DOMAIN_DESIRED, envelope)?;
    envelope.payload.validate()?;
    if now_ms >= envelope.payload.expires_ms {
        return Err(FleetStateError::EnvelopeExpired {
            now_ms,
            expires_ms: envelope.payload.expires_ms,
        });
    }
    Ok(())
}

/// Validate and sign a [`LiveHostTelemetry`] record using the host's own Ed25519 key.
///
/// # Errors
/// Returns [`FleetStateError`] if the host key does not match `payload.endpoint_id` or
/// payload validation fails.
pub fn sign_live_telemetry(
    payload: LiveHostTelemetry,
    host_signing_key: &SigningKey,
) -> Result<SignedEnvelope<LiveHostTelemetry>, FleetStateError> {
    payload.validate()?;
    let signer_hex = signing_key_public_hex(host_signing_key);
    if signer_hex != payload.endpoint_id {
        return Err(FleetStateError::SignerEndpointMismatch {
            signer: signer_hex,
            endpoint_id: payload.endpoint_id,
        });
    }
    sign_envelope(SIGNED_ENVELOPE_DOMAIN_LIVE, payload, host_signing_key)
}

/// Verify a host-signed [`LiveHostTelemetry`] envelope fail-closed against its own `endpoint_id`.
///
/// # Errors
/// Returns [`FleetStateError`] if the signer does not match `payload.endpoint_id`,
/// the signature is invalid, or any payload field fails validation.
pub fn verify_live_telemetry(
    envelope: &SignedEnvelope<LiveHostTelemetry>,
) -> Result<(), FleetStateError> {
    if envelope.signer_public_key != envelope.payload.endpoint_id {
        return Err(FleetStateError::SignerEndpointMismatch {
            signer: envelope.signer_public_key.clone(),
            endpoint_id: envelope.payload.endpoint_id.clone(),
        });
    }
    let _ = verify_envelope_signature(SIGNED_ENVELOPE_DOMAIN_LIVE, envelope)?;
    envelope.payload.validate()?;
    Ok(())
}

/// Evaluate pre-ENOSPC disk headroom without division-by-zero or overflow.
///
/// - `disk_total_bytes == 0` OR `disk_free_bytes > disk_total_bytes` ->
///   [`DiskHealthStatus::CriticalEnospcRisk`] (`used_pct = 100`, `blocks_convergence = true`).
/// - `used_pct >= 90%` OR `disk_free_bytes < min_free_bytes` ->
///   [`DiskHealthStatus::CriticalEnospcRisk`] (`blocks_convergence = true`).
/// - `used_pct >= 85%` -> [`DiskHealthStatus::Warning`] (`blocks_convergence = false`).
/// - Otherwise -> [`DiskHealthStatus::Healthy`] (`blocks_convergence = false`).
#[must_use]
pub fn evaluate_disk_health(
    disk_free_bytes: u64,
    disk_total_bytes: u64,
    min_free_bytes: u64,
) -> DiskHealthReport {
    if disk_total_bytes == 0 {
        return DiskHealthReport {
            status: DiskHealthStatus::CriticalEnospcRisk,
            disk_free_bytes,
            disk_total_bytes,
            used_pct: 100,
            min_free_bytes,
            blocks_convergence: true,
            reason: "disk_total_bytes is zero; blocking convergence fail-closed".to_owned(),
        };
    }

    if disk_free_bytes > disk_total_bytes {
        return DiskHealthReport {
            status: DiskHealthStatus::CriticalEnospcRisk,
            disk_free_bytes,
            disk_total_bytes,
            used_pct: 100,
            min_free_bytes,
            blocks_convergence: true,
            reason: format!(
                "invalid disk telemetry: disk_free_bytes ({disk_free_bytes}) exceeds disk_total_bytes ({disk_total_bytes}); blocking convergence fail-closed"
            ),
        };
    }

    let used_bytes = disk_total_bytes.saturating_sub(disk_free_bytes);
    let Some(raw_pct) = u128::from(used_bytes)
        .saturating_mul(100)
        .checked_div(u128::from(disk_total_bytes))
    else {
        return DiskHealthReport {
            status: DiskHealthStatus::CriticalEnospcRisk,
            disk_free_bytes,
            disk_total_bytes,
            used_pct: 100,
            min_free_bytes,
            blocks_convergence: true,
            reason: "disk_total_bytes is zero; blocking convergence fail-closed".to_owned(),
        };
    };
    let used_pct = u8::try_from(raw_pct.min(100)).unwrap_or(100);

    if used_pct >= DISK_CRITICAL_USED_PCT || disk_free_bytes < min_free_bytes {
        let reason = if used_pct >= DISK_CRITICAL_USED_PCT && disk_free_bytes < min_free_bytes {
            format!(
                "critical ENOSPC risk: disk {used_pct}% used (>= {DISK_CRITICAL_USED_PCT}%) and {disk_free_bytes}B free (< {min_free_bytes}B)"
            )
        } else if used_pct >= DISK_CRITICAL_USED_PCT {
            format!("critical ENOSPC risk: disk {used_pct}% used (>= {DISK_CRITICAL_USED_PCT}%)")
        } else {
            format!(
                "critical ENOSPC risk: {disk_free_bytes}B free is below minimum {min_free_bytes}B"
            )
        };
        return DiskHealthReport {
            status: DiskHealthStatus::CriticalEnospcRisk,
            disk_free_bytes,
            disk_total_bytes,
            used_pct,
            min_free_bytes,
            blocks_convergence: true,
            reason,
        };
    }

    if used_pct >= DISK_WARN_USED_PCT {
        return DiskHealthReport {
            status: DiskHealthStatus::Warning,
            disk_free_bytes,
            disk_total_bytes,
            used_pct,
            min_free_bytes,
            blocks_convergence: false,
            reason: format!(
                "disk headroom warning: {used_pct}% used (>= {DISK_WARN_USED_PCT}%), {disk_free_bytes}B free"
            ),
        };
    }

    DiskHealthReport {
        status: DiskHealthStatus::Healthy,
        disk_free_bytes,
        disk_total_bytes,
        used_pct,
        min_free_bytes,
        blocks_convergence: false,
        reason: format!("disk healthy: {used_pct}% used, {disk_free_bytes}B free"),
    }
}

/// Pure fail-closed zero-SSH convergence planner for a single host.
///
/// Enforces checks in strict order:
/// 1. Verify Ed25519 signature under `trusted_authority_keys`, non-expiration,
///    clock-skew / replay-downgrade watermark (`min_issued_ms`), `endpoint_id == self_endpoint_id`,
///    valid `/nix/store/<32char>-<name>`, canonical 64-hex digests, host binding
///    (`desired.host == live.host`), and live telemetry validity & freshness.
/// 2. Already converged (`live.current_gen_blake3 == desired.generation_blake3`) ->
///    [`ConvergenceAction::AlreadyConverged`].
/// 3. Pre-ENOSPC disk headroom gate -> [`ConvergenceAction::Blocked`] with
///    [`ConvergenceBlockReason::DiskHeadroomInsufficient`] if `blocks_convergence`.
/// 4. Raft quorum & wave gate -> [`ConvergenceAction::Deferred`] if `!raft_quorum_ok`
///    or `!earlier_waves_converged`.
/// 5. Otherwise -> [`ConvergenceAction::Converge`].
///
/// # Errors
/// Returns [`FleetStateError`] if step 1 fails closed.
pub fn plan_host_convergence(
    input: &HostConvergenceInput<'_>,
) -> Result<ConvergenceAction, FleetStateError> {
    let _ = parse_ed25519_public_key_hex(input.self_endpoint_id, "self_endpoint_id")?;

    // 1. Fail-closed cryptographic, temporal, replay, and binding verification.
    verify_desired_generation(input.desired, input.trusted_authority_keys, input.now_ms)?;
    if input.desired.payload.issued_ms > input.now_ms.saturating_add(input.max_future_skew_ms) {
        return Err(FleetStateError::FutureIssuedTimestamp {
            issued_ms: input.desired.payload.issued_ms,
            now_ms: input.now_ms,
            max_future_skew_ms: input.max_future_skew_ms,
        });
    }
    if let Some(min_issued_ms) = input.min_issued_ms
        && input.desired.payload.issued_ms < min_issued_ms
    {
        return Err(FleetStateError::DowngradeOrReplayRejected {
            issued_ms: input.desired.payload.issued_ms,
            min_issued_ms,
        });
    }
    if input.desired.payload.endpoint_id != input.self_endpoint_id {
        return Err(FleetStateError::EndpointMismatch {
            expected: input.self_endpoint_id.to_owned(),
            actual: input.desired.payload.endpoint_id.clone(),
        });
    }

    input.live.validate()?;
    if input.live.endpoint_id != input.self_endpoint_id {
        return Err(FleetStateError::EndpointMismatch {
            expected: input.self_endpoint_id.to_owned(),
            actual: input.live.endpoint_id.clone(),
        });
    }
    if input.desired.payload.host != input.live.host {
        return Err(FleetStateError::HostMismatch {
            desired_host: input.desired.payload.host.clone(),
            live_host: input.live.host.clone(),
        });
    }
    if input.live.reported_ms > input.now_ms.saturating_add(input.max_future_skew_ms) {
        return Err(FleetStateError::TelemetryFromFuture {
            reported_ms: input.live.reported_ms,
            now_ms: input.now_ms,
            max_future_skew_ms: input.max_future_skew_ms,
        });
    }
    if input.now_ms.saturating_sub(input.live.reported_ms) > input.max_telemetry_age_ms {
        return Err(FleetStateError::StaleTelemetry {
            reported_ms: input.live.reported_ms,
            now_ms: input.now_ms,
            max_telemetry_age_ms: input.max_telemetry_age_ms,
        });
    }

    // 2. Already converged check.
    if input.live.current_gen_blake3 == input.desired.payload.generation_blake3 {
        return Ok(ConvergenceAction::AlreadyConverged);
    }

    // 3. Pre-ENOSPC disk headroom gate.
    let disk = evaluate_disk_health(
        input.live.disk_free_bytes,
        input.live.disk_total_bytes,
        input.min_free_bytes,
    );
    if disk.blocks_convergence {
        return Ok(ConvergenceAction::Blocked {
            reason: ConvergenceBlockReason::DiskHeadroomInsufficient {
                disk_free_bytes: disk.disk_free_bytes,
                disk_total_bytes: disk.disk_total_bytes,
                used_pct: disk.used_pct,
                min_free_bytes: disk.min_free_bytes,
            },
        });
    }

    // 4. Raft quorum & rollout-wave gate.
    if !input.raft_quorum_ok {
        return Ok(ConvergenceAction::Deferred {
            reason: ConvergenceDeferReason::RaftQuorumUnhealthy,
        });
    }
    if !input.earlier_waves_converged {
        return Ok(ConvergenceAction::Deferred {
            reason: ConvergenceDeferReason::EarlierWavesPending {
                rollout_wave: input.desired.payload.rollout_wave,
            },
        });
    }

    // 5. Admitted for zero-SSH pull convergence.
    Ok(ConvergenceAction::Converge {
        generation_store_path: input.desired.payload.generation_store_path.clone(),
        generation_blake3: input.desired.payload.generation_blake3.clone(),
        receipt_blake3: input.desired.payload.receipt_blake3.clone(),
    })
}

/// Configuration for [`FleetStateMesh`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FleetStateMeshConfig {
    pub topic_id: TopicId,
    pub trusted_authority_keys: BTreeSet<String>,
    /// Explicit peer [`EndpointId`] allowlist enforced at the gossip `ProtocolHandler`
    /// boundary and when reading replicated telemetry.
    pub allowed_peers: BTreeSet<EndpointId>,
    pub relay_enabled: bool,
    pub bind_loopback_only: bool,
    pub anti_entropy_interval: Duration,
    pub fast_anti_entropy_interval: Duration,
    /// Bounded expiry horizon for `iroh-smol-kv` entries.
    pub kv_expiry_horizon: Duration,
}

impl FleetStateMeshConfig {
    /// Loopback configuration tuned for fast deterministic multi-peer tests.
    #[must_use]
    pub fn loopback_test(
        topic_id: TopicId,
        trusted_authority_keys: BTreeSet<String>,
        allowed_peers: BTreeSet<EndpointId>,
    ) -> Self {
        Self {
            topic_id,
            trusted_authority_keys,
            allowed_peers,
            relay_enabled: false,
            bind_loopback_only: true,
            anti_entropy_interval: Duration::from_millis(200),
            fast_anti_entropy_interval: Duration::from_millis(40),
            kv_expiry_horizon: DEFAULT_KV_EXPIRY_HORIZON,
        }
    }

    /// Validate mesh configuration bounds without performing I/O.
    ///
    /// # Errors
    /// Returns [`FleetStateError`] if authority keys, expiry, or intervals are invalid.
    pub fn validate(&self) -> Result<(), FleetStateError> {
        if self.trusted_authority_keys.is_empty() {
            return Err(FleetStateError::InvalidConfig {
                reason: "trusted_authority_keys must not be empty".to_owned(),
            });
        }
        for key in &self.trusted_authority_keys {
            let _ = parse_ed25519_public_key_hex(key, "trusted_authority_keys")?;
        }
        if self.anti_entropy_interval.is_zero() || self.fast_anti_entropy_interval.is_zero() {
            return Err(FleetStateError::InvalidConfig {
                reason: "anti-entropy intervals must be non-zero".to_owned(),
            });
        }
        if self.kv_expiry_horizon.is_zero() {
            return Err(FleetStateError::InvalidConfig {
                reason: "kv_expiry_horizon must be non-zero".to_owned(),
            });
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
struct AllowlistedGossipHandler {
    allowed_peers: Arc<BTreeSet<EndpointId>>,
    inner: Gossip,
}

impl ProtocolHandler for AllowlistedGossipHandler {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        if !self.allowed_peers.contains(&connection.remote_id()) {
            connection.close(PEER_DENIED_CLOSE_CODE.into(), b"peer not allowlisted");
            return Ok(());
        }
        self.inner.accept(connection).await
    }
}

/// Live `iroh::Endpoint` + allowlist-gated `iroh_gossip::Gossip` + bounded-expiry
/// `iroh_smol_kv::Client` mesh synchronizing signed `/desired/<endpoint_id>` and
/// `/live/<endpoint_id>` state.
pub struct FleetStateMesh {
    endpoint: Endpoint,
    router: Router,
    kv: KvClient,
    write_scope: WriteScope,
    host_signing_key: SigningKey,
    address_lookup: MemoryLookup,
    allowed_peers: Arc<BTreeSet<EndpointId>>,
    config: FleetStateMeshConfig,
}

impl fmt::Debug for FleetStateMesh {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FleetStateMesh")
            .field("endpoint_id", &self.endpoint.id().to_string())
            .field("topic_id", &self.config.topic_id)
            .field(
                "trusted_authority_count",
                &self.config.trusted_authority_keys.len(),
            )
            .field("allowed_peer_count", &self.allowed_peers.len())
            .finish_non_exhaustive()
    }
}

impl FleetStateMesh {
    /// Bind a new [`FleetStateMesh`] node with a fresh Ed25519 [`SecretKey`].
    ///
    /// # Errors
    /// Returns [`FleetStateError`] on invalid config or endpoint initialization failure.
    pub async fn bind(
        config: FleetStateMeshConfig,
        bootstrap: &[EndpointAddr],
    ) -> Result<Self, FleetStateError> {
        Self::bind_with_secret_key(SecretKey::generate(), config, bootstrap).await
    }

    /// Bind a new [`FleetStateMesh`] node with an explicit Ed25519 [`SecretKey`].
    ///
    /// # Errors
    /// Returns [`FleetStateError`] on invalid config, unallowlisted bootstrap peer, or
    /// endpoint initialization failure.
    pub async fn bind_with_secret_key(
        secret_key: SecretKey,
        config: FleetStateMeshConfig,
        bootstrap: &[EndpointAddr],
    ) -> Result<Self, FleetStateError> {
        config.validate()?;
        if bootstrap.len() > MAX_FLEET_PEERS {
            return Err(FleetStateError::PeerCapacityExceeded {
                max: MAX_FLEET_PEERS,
            });
        }

        let mut effective_allowlist = config.allowed_peers.clone();
        effective_allowlist.insert(secret_key.public());
        let allowed_peers = Arc::new(effective_allowlist);

        let address_lookup = MemoryLookup::new();
        let mut bootstrap_ids = BTreeSet::new();
        for addr in bootstrap {
            if !allowed_peers.contains(&addr.id) {
                return Err(FleetStateError::PeerNotAllowlisted {
                    peer_id: addr.id.to_string(),
                });
            }
            address_lookup.add_endpoint_info(addr.clone());
            bootstrap_ids.insert(addr.id);
        }

        let mut builder = if config.relay_enabled {
            Endpoint::builder(presets::N0)
        } else {
            Endpoint::builder(presets::Minimal).relay_mode(RelayMode::Disabled)
        };
        builder = builder
            .secret_key(secret_key.clone())
            .address_lookup(address_lookup.clone());

        if config.bind_loopback_only {
            let loopback_v4 = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0));
            builder = builder
                .bind_addr(loopback_v4)
                .map_err(|err| FleetStateError::Transport {
                    detail: format!("bind_addr failed: {err}"),
                })?;
        }

        let endpoint = builder
            .bind()
            .await
            .map_err(|err| FleetStateError::Transport {
                detail: format!("endpoint bind failed: {err}"),
            })?;

        let mut addr_watcher = endpoint.watch_addr();
        tokio::time::timeout(ENDPOINT_ADDR_INIT_TIMEOUT, async {
            loop {
                if !addr_watcher.get().addrs.is_empty() {
                    return Ok::<(), FleetStateError>(());
                }
                if addr_watcher.updated().await.is_err() {
                    return Err(FleetStateError::Transport {
                        detail: "endpoint address watcher closed before initialization".to_owned(),
                    });
                }
            }
        })
        .await
        .map_err(|_| FleetStateError::Transport {
            detail: "timed out waiting for endpoint address initialization".to_owned(),
        })??;

        let gossip = Gossip::builder().spawn(endpoint.clone());
        let gossip_handler = AllowlistedGossipHandler {
            allowed_peers: Arc::clone(&allowed_peers),
            inner: gossip.clone(),
        };
        let router = Router::builder(endpoint.clone())
            .accept(iroh_gossip::ALPN, gossip_handler)
            .spawn();

        let bootstrap_vec: Vec<EndpointId> = bootstrap_ids.into_iter().collect();
        let topic = gossip
            .subscribe(config.topic_id, bootstrap_vec)
            .await
            .map_err(|err| FleetStateError::Transport {
                detail: format!("gossip subscribe failed: {err}"),
            })?;

        let kv_config = KvConfig {
            anti_entropy_interval: config.anti_entropy_interval,
            fast_anti_entropy_interval: config.fast_anti_entropy_interval,
            expiry: Some(ExpiryConfig {
                horizon: config.kv_expiry_horizon,
                check_interval: DEFAULT_KV_EXPIRY_CHECK_INTERVAL,
            }),
        };
        let kv = KvClient::local(topic, kv_config);
        let host_signing_key = ed25519_signing_key_from_iroh(&secret_key);
        let write_scope = kv.write(secret_key);

        Ok(Self {
            endpoint,
            router,
            kv,
            write_scope,
            host_signing_key,
            address_lookup,
            allowed_peers,
            config,
        })
    }

    /// Return this node's [`EndpointId`].
    #[must_use]
    pub fn endpoint_id(&self) -> EndpointId {
        self.endpoint.id()
    }

    /// Return this node's canonical 64-hex endpoint ID string.
    #[must_use]
    pub fn endpoint_id_hex(&self) -> String {
        self.endpoint.id().to_string()
    }

    /// Return this node's current [`EndpointAddr`] for peer bootstrapping.
    #[must_use]
    pub fn endpoint_addr(&self) -> EndpointAddr {
        self.endpoint.addr()
    }

    /// Register an allowlisted peer's [`EndpointAddr`] and join it on the gossip topic.
    ///
    /// # Errors
    /// Returns [`FleetStateError::PeerNotAllowlisted`] if the peer is not allowlisted,
    /// or [`FleetStateError::Transport`] if the gossip actor rejects the join.
    pub async fn join_peer(&self, peer_addr: EndpointAddr) -> Result<(), FleetStateError> {
        let peer_id = peer_addr.id;
        if !self.allowed_peers.contains(&peer_id) {
            return Err(FleetStateError::PeerNotAllowlisted {
                peer_id: peer_id.to_string(),
            });
        }
        self.address_lookup.add_endpoint_info(peer_addr);
        self.kv
            .join_peers([peer_id])
            .await
            .map_err(|err| FleetStateError::Transport {
                detail: format!("join_peers failed: {err}"),
            })
    }

    /// Verify and publish an authority-signed [`DesiredHostGeneration`] under
    /// `/desired/<endpoint_id>`.
    ///
    /// # Errors
    /// Returns [`FleetStateError`] if the envelope fails signature/expiry/size checks
    /// or `iroh-smol-kv` publication fails.
    pub async fn publish_desired_generation(
        &self,
        envelope: &SignedEnvelope<DesiredHostGeneration>,
        now_ms: u64,
    ) -> Result<(), FleetStateError> {
        verify_desired_generation(envelope, &self.config.trusted_authority_keys, now_ms)?;
        let bytes = encode_bounded_envelope(envelope)?;
        let key = desired_state_key(&envelope.payload.endpoint_id);
        self.write_scope
            .put(key, bytes)
            .await
            .map_err(|err| FleetStateError::Transport {
                detail: format!("kv put desired generation failed: {err}"),
            })
    }

    /// Sign and publish this host's [`LiveHostTelemetry`] under `/live/<self_endpoint_id>`.
    ///
    /// # Errors
    /// Returns [`FleetStateError`] if telemetry validation fails or KV publication fails.
    pub async fn publish_live_telemetry(
        &self,
        telemetry: LiveHostTelemetry,
    ) -> Result<SignedEnvelope<LiveHostTelemetry>, FleetStateError> {
        let envelope = sign_live_telemetry(telemetry, &self.host_signing_key)?;
        let bytes = encode_bounded_envelope(&envelope)?;
        let key = live_telemetry_key(&envelope.payload.endpoint_id);
        self.write_scope
            .put(key, bytes)
            .await
            .map_err(|err| FleetStateError::Transport {
                detail: format!("kv put live telemetry failed: {err}"),
            })?;
        Ok(envelope)
    }

    /// Collect all cryptographically verified, non-expired desired generations
    /// replicated across the mesh, keyed by target `endpoint_id`.
    ///
    /// Any unsigned, untrusted, tampered, expired, oversized, or key-mismatched
    /// KV entry is rejected fail-closed and excluded.
    ///
    /// # Errors
    /// Returns [`FleetStateError::Transport`] if iterating the local KV actor fails.
    pub async fn verified_desired_generations_at(
        &self,
        now_ms: u64,
    ) -> Result<BTreeMap<String, SignedEnvelope<DesiredHostGeneration>>, FleetStateError> {
        let raw_entries: Vec<_> =
            self.kv
                .iter()
                .collect()
                .await
                .map_err(|err| FleetStateError::Transport {
                    detail: format!("kv iter failed: {err}"),
                })?;

        let mut verified: BTreeMap<String, SignedEnvelope<DesiredHostGeneration>> = BTreeMap::new();
        for (_writer_id, key_bytes, val_bytes) in raw_entries {
            let Ok(key_str) = std::str::from_utf8(&key_bytes) else {
                continue;
            };
            let Some(target_endpoint) = key_str.strip_prefix(DESIRED_KEY_PREFIX) else {
                continue;
            };
            let Ok(envelope) =
                decode_bounded_envelope::<SignedEnvelope<DesiredHostGeneration>>(&val_bytes)
            else {
                continue;
            };
            if envelope.payload.endpoint_id != target_endpoint {
                continue;
            }
            if verify_desired_generation(&envelope, &self.config.trusted_authority_keys, now_ms)
                .is_err()
            {
                continue;
            }

            let replace = match verified.get(target_endpoint) {
                None => true,
                Some(existing) => {
                    (
                        envelope.payload.issued_ms,
                        &envelope.payload.generation_blake3,
                    ) > (
                        existing.payload.issued_ms,
                        &existing.payload.generation_blake3,
                    )
                }
            };
            if replace
                && (verified.contains_key(target_endpoint)
                    || verified.len() < MAX_VERIFIED_FLEET_HOSTS)
            {
                verified.insert(target_endpoint.to_owned(), envelope);
            }
        }

        Ok(verified)
    }

    /// Collect all cryptographically verified host-signed live telemetry records
    /// replicated across the mesh from allowlisted peers, keyed by host `endpoint_id`.
    ///
    /// Enforces defense-in-depth: the KV writer scope `EndpointId` must be in
    /// `allowed_peers`, the key path `/live/<endpoint_id>`, `signer_public_key`, and
    /// `payload.endpoint_id` must all match, and the Ed25519 signature must pass
    /// strict verification.
    ///
    /// # Errors
    /// Returns [`FleetStateError::Transport`] if iterating the local KV actor fails.
    pub async fn verified_live_telemetry(
        &self,
    ) -> Result<BTreeMap<String, SignedEnvelope<LiveHostTelemetry>>, FleetStateError> {
        let raw_entries: Vec<_> =
            self.kv
                .iter()
                .collect()
                .await
                .map_err(|err| FleetStateError::Transport {
                    detail: format!("kv iter failed: {err}"),
                })?;

        let mut verified: BTreeMap<String, SignedEnvelope<LiveHostTelemetry>> = BTreeMap::new();
        for (writer_id, key_bytes, val_bytes) in raw_entries {
            if !self.allowed_peers.contains(&writer_id) {
                continue;
            }
            let Ok(key_str) = std::str::from_utf8(&key_bytes) else {
                continue;
            };
            let Some(host_endpoint) = key_str.strip_prefix(LIVE_KEY_PREFIX) else {
                continue;
            };
            if writer_id.to_string() != host_endpoint {
                continue;
            }
            let Ok(envelope) =
                decode_bounded_envelope::<SignedEnvelope<LiveHostTelemetry>>(&val_bytes)
            else {
                continue;
            };
            if envelope.payload.endpoint_id != host_endpoint {
                continue;
            }
            if verify_live_telemetry(&envelope).is_err() {
                continue;
            }

            let replace = match verified.get(host_endpoint) {
                None => true,
                Some(existing) => envelope.payload.reported_ms > existing.payload.reported_ms,
            };
            if replace
                && (verified.contains_key(host_endpoint)
                    || verified.len() < MAX_VERIFIED_FLEET_HOSTS)
            {
                verified.insert(host_endpoint.to_owned(), envelope);
            }
        }

        Ok(verified)
    }

    /// Gracefully shut down the `iroh-smol-kv` client and Iroh router.
    ///
    /// # Errors
    /// Returns [`FleetStateError::Transport`] if router or KV shutdown fails.
    pub async fn shutdown(self) -> Result<(), FleetStateError> {
        let kv_res = self.kv.shutdown().await;
        let router_res = self.router.shutdown().await;
        if let Err(err) = router_res {
            return Err(FleetStateError::Transport {
                detail: format!("router shutdown failed: {err}"),
            });
        }
        kv_res.map_err(|err| FleetStateError::Transport {
            detail: format!("kv shutdown failed: {err}"),
        })
    }

    #[cfg(test)]
    async fn put_raw_unverified_for_test(
        &self,
        key: &str,
        bytes: Vec<u8>,
    ) -> Result<(), FleetStateError> {
        self.write_scope
            .put(key.to_owned(), bytes)
            .await
            .map_err(|err| FleetStateError::Transport {
                detail: format!("raw test put failed: {err}"),
            })
    }
}

fn encode_bounded_envelope<T: Serialize>(envelope: &T) -> Result<Vec<u8>, FleetStateError> {
    let bytes = canonical_json_bytes(envelope)?;
    if bytes.len() > MAX_SIGNED_ENVELOPE_BYTES {
        return Err(FleetStateError::EnvelopeTooLarge {
            len: bytes.len(),
            max: MAX_SIGNED_ENVELOPE_BYTES,
        });
    }
    Ok(bytes)
}

fn decode_bounded_envelope<T: for<'de> Deserialize<'de>>(
    bytes: &[u8],
) -> Result<T, FleetStateError> {
    if bytes.len() > MAX_SIGNED_ENVELOPE_BYTES {
        return Err(FleetStateError::EnvelopeTooLarge {
            len: bytes.len(),
            max: MAX_SIGNED_ENVELOPE_BYTES,
        });
    }
    serde_json::from_slice(bytes).map_err(|err| FleetStateError::Encoding {
        reason: err.to_string(),
    })
}

/// Parse a canonical 64-hex string into an Iroh [`EndpointId`].
///
/// # Errors
/// Returns [`FleetStateError::InvalidEndpointId`] if parsing fails.
pub fn parse_endpoint_id(hex: &str, field: &str) -> Result<EndpointId, FleetStateError> {
    let _ = parse_ed25519_public_key_hex(hex, field)?;
    EndpointId::from_str(hex).map_err(|_| FleetStateError::InvalidEndpointId {
        field: field.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_GEN_STORE_PATH: &str =
        "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-nixos-system-aspen1-25.05";
    const SAMPLE_NEW_GEN_STORE_PATH: &str =
        "/nix/store/zyxwvsqrpnmlkjihgfdcba9876543210-nixos-system-aspen1-25.05";

    fn hash_of(label: &str) -> String {
        blake3::hash(label.as_bytes()).to_hex().to_string()
    }

    fn authority_signing_key(seed_byte: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed_byte; 32])
    }

    fn sample_desired(
        endpoint_id: &str,
        issued_ms: u64,
        expires_ms: u64,
        wave: u32,
    ) -> DesiredHostGeneration {
        DesiredHostGeneration {
            schema: DESIRED_HOST_GENERATION_SCHEMA.to_owned(),
            host: "aspen1".to_owned(),
            endpoint_id: endpoint_id.to_owned(),
            config_rev: "rev-2026-12-18-abc123".to_owned(),
            generation_store_path: SAMPLE_NEW_GEN_STORE_PATH.to_owned(),
            generation_blake3: hash_of("desired-gen-v2"),
            receipt_blake3: hash_of("verify-receipt-v2"),
            rollout_wave: wave,
            issued_ms,
            expires_ms,
        }
    }

    fn sample_live(
        endpoint_id: &str,
        gen_blake3: String,
        disk_free_bytes: u64,
        disk_total_bytes: u64,
        reported_ms: u64,
    ) -> LiveHostTelemetry {
        let mut running = BTreeMap::new();
        running.insert("kiln-fleet".to_owned(), hash_of("kiln-fleet-exe"));
        LiveHostTelemetry {
            schema: LIVE_HOST_TELEMETRY_SCHEMA.to_owned(),
            host: "aspen1".to_owned(),
            endpoint_id: endpoint_id.to_owned(),
            current_gen_store_path: SAMPLE_GEN_STORE_PATH.to_owned(),
            current_gen_blake3: gen_blake3,
            running_pid_exe_hashes: running,
            disk_free_bytes,
            disk_total_bytes,
            failed_units: Vec::new(),
            raft_commit_index: Some(42),
            reported_ms,
        }
    }

    fn test_topic(tag: u8) -> TopicId {
        let mut bytes = *blake3::hash(FLEET_STATE_ALPN).as_bytes();
        if let Some(last) = bytes.last_mut() {
            *last = tag;
        }
        TopicId::from_bytes(bytes)
    }

    fn plan_input<'a>(
        self_endpoint_id: &'a str,
        trusted_authority_keys: &'a BTreeSet<String>,
        desired: &'a SignedEnvelope<DesiredHostGeneration>,
        live: &'a LiveHostTelemetry,
        now_ms: u64,
    ) -> HostConvergenceInput<'a> {
        HostConvergenceInput {
            self_endpoint_id,
            trusted_authority_keys,
            desired,
            live,
            raft_quorum_ok: true,
            earlier_waves_converged: true,
            now_ms,
            min_free_bytes: DEFAULT_MIN_FREE_BYTES,
            min_issued_ms: None,
            max_future_skew_ms: DEFAULT_MAX_FUTURE_SKEW_MS,
            max_telemetry_age_ms: DEFAULT_MAX_TELEMETRY_AGE_MS,
        }
    }

    #[test]
    fn disk_health_gate_warns_at_85_and_fails_closed_on_90_low_free_zero_or_corrupt() {
        let gib = DEFAULT_MIN_FREE_BYTES;
        let total_100g = 100 * gib;

        let healthy = evaluate_disk_health(20 * gib, total_100g, gib);
        assert_eq!(healthy.status, DiskHealthStatus::Healthy);
        assert_eq!(healthy.used_pct, 80);
        assert!(!healthy.blocks_convergence);

        let warn = evaluate_disk_health(15 * gib, total_100g, gib);
        assert_eq!(warn.status, DiskHealthStatus::Warning);
        assert_eq!(warn.used_pct, 85);
        assert!(!warn.blocks_convergence);

        let critical_pct = evaluate_disk_health(8 * gib, total_100g, gib);
        assert_eq!(critical_pct.status, DiskHealthStatus::CriticalEnospcRisk);
        assert_eq!(critical_pct.used_pct, 92);
        assert!(critical_pct.blocks_convergence);

        let critical_free = evaluate_disk_health(512 * 1024 * 1024, 2 * gib, gib);
        assert_eq!(critical_free.status, DiskHealthStatus::CriticalEnospcRisk);
        assert_eq!(critical_free.used_pct, 75);
        assert!(critical_free.blocks_convergence);

        let zero_total = evaluate_disk_health(0, 0, gib);
        assert_eq!(zero_total.status, DiskHealthStatus::CriticalEnospcRisk);
        assert_eq!(zero_total.used_pct, 100);
        assert!(zero_total.blocks_convergence);

        // Regression test (Blocker 4): disk_free_bytes > disk_total_bytes must fail closed!
        let corrupt = evaluate_disk_health(120 * gib, 100 * gib, gib);
        assert_eq!(corrupt.status, DiskHealthStatus::CriticalEnospcRisk);
        assert_eq!(corrupt.used_pct, 100);
        assert!(corrupt.blocks_convergence);
    }

    #[test]
    fn live_telemetry_rejects_corrupt_disk_and_zero_timestamp() {
        let host_id = signing_key_public_hex(&authority_signing_key(3));
        let gib = DEFAULT_MIN_FREE_BYTES;

        let corrupt_disk = sample_live(&host_id, hash_of("g1"), 120 * gib, 100 * gib, 1_000);
        assert_eq!(
            corrupt_disk.validate(),
            Err(FleetStateError::InvalidDiskMetrics {
                disk_free_bytes: 120 * gib,
                disk_total_bytes: 100 * gib,
            })
        );

        let zero_total = sample_live(&host_id, hash_of("g1"), 0, 0, 1_000);
        assert!(matches!(
            zero_total.validate(),
            Err(FleetStateError::InvalidDiskMetrics { .. })
        ));

        let zero_ts = sample_live(&host_id, hash_of("g1"), 50 * gib, 100 * gib, 0);
        assert_eq!(
            zero_ts.validate(),
            Err(FleetStateError::InvalidTelemetryEntry {
                field: "live.reported_ms".to_owned(),
            })
        );
    }

    #[test]
    fn convergence_planner_enforces_strict_fail_closed_order_replay_skew_and_host_binding()
    -> Result<(), FleetStateError> {
        let auth_key = authority_signing_key(7);
        let untrusted_key = authority_signing_key(9);
        let host_key = authority_signing_key(3);
        let host_id = signing_key_public_hex(&host_key);

        let mut trusted = BTreeSet::new();
        trusted.insert(signing_key_public_hex(&auth_key));

        let now = 1_700_000_000_000u64;
        let desired = sign_desired_generation(
            sample_desired(&host_id, now - 10_000, now + 60_000, 1),
            &auth_key,
        )?;
        let gib = DEFAULT_MIN_FREE_BYTES;
        let live_old = sample_live(&host_id, hash_of("old-gen-v1"), 40 * gib, 100 * gib, now);

        // 1. Happy path -> Converge.
        let action =
            plan_host_convergence(&plan_input(&host_id, &trusted, &desired, &live_old, now))?;
        assert_eq!(
            action,
            ConvergenceAction::Converge {
                generation_store_path: SAMPLE_NEW_GEN_STORE_PATH.to_owned(),
                generation_blake3: hash_of("desired-gen-v2"),
                receipt_blake3: hash_of("verify-receipt-v2"),
            }
        );

        // 2. Untrusted authority fails closed.
        let untrusted_desired = sign_desired_generation(
            sample_desired(&host_id, now - 10_000, now + 60_000, 1),
            &untrusted_key,
        )?;
        assert!(matches!(
            plan_host_convergence(&plan_input(
                &host_id,
                &trusted,
                &untrusted_desired,
                &live_old,
                now,
            )),
            Err(FleetStateError::UntrustedAuthority { .. })
        ));

        // 3. Tampered payload fails Ed25519 signature verification.
        let mut tampered = desired.clone();
        tampered.payload.rollout_wave = 99;
        assert_eq!(
            plan_host_convergence(&plan_input(&host_id, &trusted, &tampered, &live_old, now)),
            Err(FleetStateError::InvalidSignature)
        );

        // 4. Expired desired envelope fails closed even if already converged.
        let live_same = sample_live(
            &host_id,
            hash_of("desired-gen-v2"),
            40 * gib,
            100 * gib,
            now + 60_000,
        );
        assert!(matches!(
            plan_host_convergence(&plan_input(
                &host_id,
                &trusted,
                &desired,
                &live_same,
                now + 60_000,
            )),
            Err(FleetStateError::EnvelopeExpired { .. })
        ));

        // 5. Downgrade / replay watermark rejects older issued_ms.
        let mut downgrade_in = plan_input(&host_id, &trusted, &desired, &live_old, now);
        downgrade_in.min_issued_ms = Some(now - 5_000);
        assert_eq!(
            plan_host_convergence(&downgrade_in),
            Err(FleetStateError::DowngradeOrReplayRejected {
                issued_ms: now - 10_000,
                min_issued_ms: now - 5_000,
            })
        );

        // 6. Future issued_ms beyond clock skew is rejected.
        let future_desired = sign_desired_generation(
            sample_desired(
                &host_id,
                now + DEFAULT_MAX_FUTURE_SKEW_MS + 1,
                now + DEFAULT_MAX_FUTURE_SKEW_MS + 60_000,
                1,
            ),
            &auth_key,
        )?;
        assert!(matches!(
            plan_host_convergence(&plan_input(
                &host_id,
                &trusted,
                &future_desired,
                &live_old,
                now,
            )),
            Err(FleetStateError::FutureIssuedTimestamp { .. })
        ));

        // 7. Host name mismatch between desired and live is rejected.
        let mut wrong_host_live = live_old.clone();
        wrong_host_live.host = "aspen2".to_owned();
        assert_eq!(
            plan_host_convergence(&plan_input(
                &host_id,
                &trusted,
                &desired,
                &wrong_host_live,
                now,
            )),
            Err(FleetStateError::HostMismatch {
                desired_host: "aspen1".to_owned(),
                live_host: "aspen2".to_owned(),
            })
        );

        // 8. Stale live telemetry is rejected fail-closed.
        let stale_live = sample_live(
            &host_id,
            hash_of("old-gen-v1"),
            40 * gib,
            100 * gib,
            now - DEFAULT_MAX_TELEMETRY_AGE_MS - 1,
        );
        assert!(matches!(
            plan_host_convergence(&plan_input(&host_id, &trusted, &desired, &stale_live, now)),
            Err(FleetStateError::StaleTelemetry { .. })
        ));

        // 9. Future live telemetry beyond skew is rejected fail-closed.
        let future_live = sample_live(
            &host_id,
            hash_of("old-gen-v1"),
            40 * gib,
            100 * gib,
            now + DEFAULT_MAX_FUTURE_SKEW_MS + 1,
        );
        assert!(matches!(
            plan_host_convergence(&plan_input(&host_id, &trusted, &desired, &future_live, now,)),
            Err(FleetStateError::TelemetryFromFuture { .. })
        ));

        // 10. Already converged beats disk headroom & quorum checks.
        let live_same_full_disk = sample_live(
            &host_id,
            hash_of("desired-gen-v2"),
            100 * 1024 * 1024,
            100 * gib,
            now,
        );
        let mut converged_in = plan_input(&host_id, &trusted, &desired, &live_same_full_disk, now);
        converged_in.raft_quorum_ok = false;
        converged_in.earlier_waves_converged = false;
        assert_eq!(
            plan_host_convergence(&converged_in)?,
            ConvergenceAction::AlreadyConverged
        );

        // 11. Pre-ENOSPC disk alarm blocks at 92% used (aspen1 incident prevention).
        let live_92pct = sample_live(&host_id, hash_of("old-gen-v1"), 8 * gib, 100 * gib, now);
        assert_eq!(
            plan_host_convergence(&plan_input(&host_id, &trusted, &desired, &live_92pct, now))?,
            ConvergenceAction::Blocked {
                reason: ConvergenceBlockReason::DiskHeadroomInsufficient {
                    disk_free_bytes: 8 * gib,
                    disk_total_bytes: 100 * gib,
                    used_pct: 92,
                    min_free_bytes: gib,
                },
            }
        );

        // 12. Pre-ENOSPC disk alarm blocks at <1 GiB free even when used_pct < 90%.
        let live_low_free = sample_live(
            &host_id,
            hash_of("old-gen-v1"),
            512 * 1024 * 1024,
            4 * gib,
            now,
        );
        assert!(matches!(
            plan_host_convergence(&plan_input(
                &host_id,
                &trusted,
                &desired,
                &live_low_free,
                now,
            ))?,
            ConvergenceAction::Blocked {
                reason: ConvergenceBlockReason::DiskHeadroomInsufficient { .. }
            }
        ));

        // 13. Unhealthy Raft quorum defers convergence.
        let mut no_quorum = plan_input(&host_id, &trusted, &desired, &live_old, now);
        no_quorum.raft_quorum_ok = false;
        assert_eq!(
            plan_host_convergence(&no_quorum)?,
            ConvergenceAction::Deferred {
                reason: ConvergenceDeferReason::RaftQuorumUnhealthy,
            }
        );

        // 14. Earlier waves not converged defers convergence.
        let mut wave_pending = plan_input(&host_id, &trusted, &desired, &live_old, now);
        wave_pending.earlier_waves_converged = false;
        assert_eq!(
            plan_host_convergence(&wave_pending)?,
            ConvergenceAction::Deferred {
                reason: ConvergenceDeferReason::EarlierWavesPending { rollout_wave: 1 },
            }
        );

        Ok(())
    }

    #[test]
    fn store_path_validation_rejects_traversal_and_bad_hashes() {
        assert!(validate_nix_store_path(SAMPLE_GEN_STORE_PATH, "p").is_ok());
        for bad in [
            "/tmp/not-nix-store",
            "/nix/store/short-name",
            "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-../escape",
            "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-a/b",
            "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-.hidden",
            "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-",
            "/nix/store/eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee-badbase32",
            "/nix/store/AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA-uppercase",
        ] {
            assert!(
                validate_nix_store_path(bad, "p").is_err(),
                "expected invalid store path rejection for {bad}"
            );
        }
    }

    #[tokio::test]
    async fn allowlisted_loopback_peers_sync_and_reject_tampered_and_unallowlisted_peer()
    -> Result<(), FleetStateError> {
        let authority = authority_signing_key(42);
        let mut trusted = BTreeSet::new();
        trusted.insert(signing_key_public_hex(&authority));

        let key_a = SecretKey::generate();
        let key_b = SecretKey::generate();
        let key_c = SecretKey::generate();

        let mut allowed_ab = BTreeSet::new();
        allowed_ab.insert(key_a.public());
        allowed_ab.insert(key_b.public());

        let topic = test_topic(11);
        let peer_a = FleetStateMesh::bind_with_secret_key(
            key_a,
            FleetStateMeshConfig::loopback_test(topic, trusted.clone(), allowed_ab.clone()),
            &[],
        )
        .await?;
        let peer_b = FleetStateMesh::bind_with_secret_key(
            key_b,
            FleetStateMeshConfig::loopback_test(topic, trusted.clone(), allowed_ab),
            &[peer_a.endpoint_addr()],
        )
        .await?;

        // Unallowlisted Peer C attempts to bootstrap to Peer A (Peer C allows A,
        // but Peer A does NOT allow C).
        let mut allowed_c = BTreeSet::new();
        allowed_c.insert(peer_a.endpoint_id());
        allowed_c.insert(key_c.public());
        let peer_c = FleetStateMesh::bind_with_secret_key(
            key_c,
            FleetStateMeshConfig::loopback_test(topic, trusted.clone(), allowed_c),
            &[peer_a.endpoint_addr()],
        )
        .await?;

        // Peer A also refuses explicit join_peer for unallowlisted Peer C.
        assert!(matches!(
            peer_a.join_peer(peer_c.endpoint_addr()).await,
            Err(FleetStateError::PeerNotAllowlisted { .. })
        ));

        let now: u64 = 1_750_000_000_000;
        let peer_b_id = peer_b.endpoint_id_hex();
        let peer_c_id = peer_c.endpoint_id_hex();
        let desired_for_b = sign_desired_generation(
            sample_desired(&peer_b_id, now.saturating_sub(1_000), now + 120_000, 0),
            &authority,
        )?;

        peer_a
            .publish_desired_generation(&desired_for_b, now)
            .await?;

        // Inject a tampered desired generation and an expired desired generation directly.
        let victim_id = signing_key_public_hex(&authority_signing_key(88));
        let mut tampered_env = sign_desired_generation(
            sample_desired(&victim_id, now.saturating_sub(1_000), now + 120_000, 0),
            &authority,
        )?;
        tampered_env.payload.config_rev = "tampered-rev".to_owned();
        peer_a
            .put_raw_unverified_for_test(
                &desired_state_key(&victim_id),
                encode_bounded_envelope(&tampered_env)?,
            )
            .await?;

        let expired_id = signing_key_public_hex(&authority_signing_key(99));
        let expired_env =
            sign_desired_generation(sample_desired(&expired_id, 100, 200, 0), &authority)?;
        peer_a
            .put_raw_unverified_for_test(
                &desired_state_key(&expired_id),
                encode_bounded_envelope(&expired_env)?,
            )
            .await?;

        // Peer B publishes its own host-signed live telemetry (92% disk usage).
        let gib = DEFAULT_MIN_FREE_BYTES;
        let live_b = sample_live(&peer_b_id, hash_of("old-gen-v1"), 8 * gib, 100 * gib, now);
        let signed_live_b = peer_b.publish_live_telemetry(live_b).await?;

        // Unallowlisted Peer C publishes live telemetry attempting to join Peer A's mesh.
        let live_c = sample_live(&peer_c_id, hash_of("rogue-gen"), 50 * gib, 100 * gib, now);
        let _ = peer_c.publish_live_telemetry(live_c).await?;

        let (synced_desired_on_b, synced_live_on_a) =
            tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    let desired_map = peer_b.verified_desired_generations_at(now).await?;
                    let live_map = peer_a.verified_live_telemetry().await?;
                    if desired_map.contains_key(&peer_b_id) && live_map.contains_key(&peer_b_id) {
                        return Ok::<_, FleetStateError>((desired_map, live_map));
                    }
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
            })
            .await
            .map_err(|_| FleetStateError::Transport {
                detail: "timed out waiting for 2-peer fleet-state replication".to_owned(),
            })??;

        assert_eq!(synced_desired_on_b.get(&peer_b_id), Some(&desired_for_b));
        assert_eq!(synced_live_on_a.get(&peer_b_id), Some(&signed_live_b));
        assert!(!synced_desired_on_b.contains_key(&victim_id));
        assert!(!synced_desired_on_b.contains_key(&expired_id));
        // Unallowlisted Peer C telemetry must never appear in Peer A's verified live view!
        assert!(!synced_live_on_a.contains_key(&peer_c_id));

        let Some(replicated_desired) = synced_desired_on_b.get(&peer_b_id) else {
            return Err(FleetStateError::Transport {
                detail: "missing replicated desired state".to_owned(),
            });
        };
        let Some(replicated_live) = synced_live_on_a.get(&peer_b_id) else {
            return Err(FleetStateError::Transport {
                detail: "missing replicated live telemetry".to_owned(),
            });
        };
        let planned = plan_host_convergence(&plan_input(
            &peer_b_id,
            &trusted,
            replicated_desired,
            &replicated_live.payload,
            now,
        ))?;
        assert_eq!(
            planned,
            ConvergenceAction::Blocked {
                reason: ConvergenceBlockReason::DiskHeadroomInsufficient {
                    disk_free_bytes: 8 * gib,
                    disk_total_bytes: 100 * gib,
                    used_pct: 92,
                    min_free_bytes: gib,
                },
            }
        );

        peer_c.shutdown().await?;
        peer_b.shutdown().await?;
        peer_a.shutdown().await?;
        Ok(())
    }
}
