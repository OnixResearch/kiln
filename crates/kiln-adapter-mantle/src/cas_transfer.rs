//! Direct-LAN Mantle Iroh CAS store-transfer and native `mantle store add-path` adapter.
//!
//! Pure-core argv builders, strict fail-closed direct-LAN peer and path validators,
//! structured JSON output parsers, and bounded [`MantleRuntime`] execution helpers for:
//! - `mantle rust-cache cas-push-store --to iroh://<64-hex>@<rfc1918>:<port> <STORE_PATHS>...`
//! - `mantle rust-cache cas-pull-store --from iroh://<64-hex>@<rfc1918>:<port> --object <64-hex>`
//! - `mantle store add-path --name <NAME> [--export] <PATH> --json` (zero `nix store add-path`)
//!
//! Security invariants (fail-closed):
//! - Transport ALPN is pinned to `/onix/mantle-cas/1`.
//! - Peer URIs MUST carry a cryptographically valid, non-weak 32-byte Ed25519 verifying key
//!   (64 lowercase hex chars) and an RFC1918 private direct-LAN IPv4 literal (`10/8`,
//!   `172.16/12`, `192.168/16`). Tailscale CGNAT (`100.64.0.0/10`), unspecified (`0.0.0.0`),
//!   loopback (`127.0.0.0/8`), link-local (`169.254.0.0/16`), public IPs, IPv6, and ALL DNS
//!   hostnames are rejected.
//! - Path traversal (`..`), NUL/control characters, flag-injection leading `-`, and invalid
//!   Nix/Mantle store path names or Nix base32 hashes are rejected before process execution.
//! - Structured JSON outputs are size-bounded, parsed with `#[serde(deny_unknown_fields)]`,
//!   and cross-checked against requested peer/object/name/store-prefix invariants.

use std::ffi::OsString;
use std::fmt;
use std::net::Ipv4Addr;
use std::path::{Component, Path, PathBuf};

use bounded_exec::ExecutionLimits;
use ed25519_dalek::VerifyingKey;
use serde::{Deserialize, Serialize};

use crate::runtime::{MantleProcessOutput, MantleRuntime, ProcessInvocation};

/// Canonical Iroh ALPN for direct-LAN Mantle CAS object and store-closure transfers.
pub const MANTLE_CAS_IROH_ALPN: &str = "/onix/mantle-cas/1";
/// Default UDP port for Mantle Iroh QUIC CAS endpoints.
pub const DEFAULT_MANTLE_CAS_IROH_PORT: u16 = 7781;
/// Default logical store prefix for native Mantle stores.
pub const DEFAULT_MANTLE_STORE_PREFIX: &str = "/mantle/store";
/// Nix-compatible logical store prefix (`--nix-compat`).
pub const NIX_COMPAT_STORE_PREFIX: &str = "/nix/store";

/// Maximum number of store paths accepted in a single CAS push/pull transfer.
pub const MAX_CAS_STORE_PATHS: usize = 256;
/// Maximum number of explicit trusted public keys accepted for a CAS pull.
pub const MAX_TRUSTED_PUBLIC_KEYS: usize = 64;
/// Maximum byte length of a Nix/Mantle store path name segment (`<hash>-<name>`).
pub const MAX_STORE_NAME_BYTES: usize = 211;
/// Maximum byte length of a full logical store path.
pub const MAX_STORE_PATH_BYTES: usize = 1_024;
/// Maximum byte length of a local filesystem path passed to Mantle.
pub const MAX_LOCAL_PATH_BYTES: usize = 4_096;
/// Maximum byte length of a peer URI string.
pub const MAX_PEER_URI_BYTES: usize = 256;
/// Maximum byte length of a single trusted public key string (`name:base64`).
pub const MAX_TRUSTED_KEY_BYTES: usize = 256;
/// Maximum structured JSON stdout payload parsed from Mantle CAS/store commands (1 MiB).
pub const MAX_CAS_JSON_OUTPUT_BYTES: usize = 1_048_576;

const ED25519_PUBLIC_KEY_BYTES: usize = 32;
const ED25519_PUBLIC_KEY_HEX_LEN: usize = 64;
const BLAKE3_HEX_LEN: usize = 64;
const SHA256_HEX_LEN: usize = 64;
const NIX_BASE32_HASH_LEN: usize = 32;
const NIX_SHA256_BASE32_LEN: usize = 52;
const SRI_SHA256_BASE64_LEN: usize = 44;

/// Fail-closed error type for Mantle Iroh CAS store transfers and `mantle store add-path`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MantleCasTransferError {
    InvalidPeerUri {
        uri: String,
        reason: String,
    },
    TailscaleCgnatDisallowed {
        uri: String,
        ip: String,
    },
    UnspecifiedIpDisallowed {
        uri: String,
        ip: String,
    },
    NonPrivateLanIpDisallowed {
        uri: String,
        ip: String,
    },
    DisallowedPeerHostname {
        uri: String,
    },
    InvalidEndpointKey {
        uri: String,
        reason: String,
    },
    InvalidPort {
        uri: String,
        port: String,
    },
    EmptyStorePaths,
    TooManyStorePaths {
        count: usize,
        max: usize,
    },
    InvalidStorePrefix {
        prefix: String,
        reason: String,
    },
    ConflictingStorePrefixOptions {
        prefix: String,
    },
    InvalidStorePath {
        path: String,
        reason: String,
    },
    PathTraversalDisallowed {
        path: String,
    },
    InvalidStoreName {
        name: String,
        reason: String,
    },
    InvalidLocalPath {
        path: String,
        reason: String,
    },
    InvalidBlake3Hex {
        field: &'static str,
        value: String,
    },
    InvalidTrustedPublicKey {
        key: String,
        reason: String,
    },
    TooManyTrustedPublicKeys {
        count: usize,
        max: usize,
    },
    ConflictingTrustOptions,
    OutputTooLarge {
        len: usize,
        max: usize,
    },
    InvalidUtf8Output {
        detail: String,
    },
    InvalidJsonOutput {
        context: &'static str,
        detail: String,
    },
    UnexpectedStatus {
        context: &'static str,
        expected: &'static str,
        actual: String,
    },
    OutputMismatch {
        context: &'static str,
        field: &'static str,
        expected: String,
        actual: String,
    },
    EmptyOutputField {
        context: &'static str,
        field: &'static str,
    },
    InvalidOutputField {
        context: &'static str,
        field: &'static str,
        reason: String,
    },
    ProcessFailed {
        context: &'static str,
        detail: String,
    },
    RuntimeFailure {
        context: &'static str,
        detail: String,
    },
}

impl fmt::Display for MantleCasTransferError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPeerUri { uri, reason } => {
                write!(f, "invalid Mantle Iroh peer URI '{uri}': {reason}")
            }
            Self::TailscaleCgnatDisallowed { uri, ip } => write!(
                f,
                "disallowed Tailscale CGNAT address '{ip}' in peer URI '{uri}' (100.64.0.0/10 forbidden)"
            ),
            Self::UnspecifiedIpDisallowed { uri, ip } => {
                write!(f, "disallowed unspecified IP '{ip}' in peer URI '{uri}'")
            }
            Self::NonPrivateLanIpDisallowed { uri, ip } => write!(
                f,
                "disallowed non-RFC1918 IP '{ip}' in peer URI '{uri}' (direct-LAN 10/8, 172.16/12, or 192.168/16 required)"
            ),
            Self::DisallowedPeerHostname { uri } => write!(
                f,
                "DNS hostnames and non-IPv4 hosts are disallowed in direct-LAN peer URI '{uri}'"
            ),
            Self::InvalidEndpointKey { uri, reason } => write!(
                f,
                "invalid Ed25519 endpoint key in peer URI '{uri}': {reason}"
            ),
            Self::InvalidPort { uri, port } => {
                write!(f, "invalid port '{port}' in peer URI '{uri}'")
            }
            Self::EmptyStorePaths => {
                write!(f, "cas-push-store requires at least one logical store path")
            }
            Self::TooManyStorePaths { count, max } => {
                write!(f, "store path count {count} exceeds maximum bound of {max}")
            }
            Self::InvalidStorePrefix { prefix, reason } => {
                write!(f, "invalid store prefix '{prefix}': {reason}")
            }
            Self::ConflictingStorePrefixOptions { prefix } => write!(
                f,
                "--nix-compat conflicts with explicit --store-prefix '{prefix}'"
            ),
            Self::InvalidStorePath { path, reason } => {
                write!(f, "invalid logical store path '{path}': {reason}")
            }
            Self::PathTraversalDisallowed { path } => {
                write!(f, "path traversal ('..') is disallowed in path '{path}'")
            }
            Self::InvalidStoreName { name, reason } => {
                write!(f, "invalid store path name '{name}': {reason}")
            }
            Self::InvalidLocalPath { path, reason } => {
                write!(f, "invalid local path '{path}': {reason}")
            }
            Self::InvalidBlake3Hex { field, value } => write!(
                f,
                "invalid canonical 64-hex BLAKE3 digest for {field}: '{value}'"
            ),
            Self::InvalidTrustedPublicKey { key, reason } => {
                write!(f, "invalid trusted public key '{key}': {reason}")
            }
            Self::TooManyTrustedPublicKeys { count, max } => write!(
                f,
                "trusted public key count {count} exceeds maximum bound of {max}"
            ),
            Self::ConflictingTrustOptions => write!(
                f,
                "trust_unsigned cannot be combined with explicit trusted_public_keys"
            ),
            Self::OutputTooLarge { len, max } => write!(
                f,
                "Mantle JSON output length {len} bytes exceeds maximum {max} bytes"
            ),
            Self::InvalidUtf8Output { detail } => {
                write!(f, "Mantle stdout is not valid UTF-8: {detail}")
            }
            Self::InvalidJsonOutput { context, detail } => {
                write!(f, "invalid JSON from {context}: {detail}")
            }
            Self::UnexpectedStatus {
                context,
                expected,
                actual,
            } => write!(
                f,
                "{context} returned status '{actual}', expected '{expected}'"
            ),
            Self::OutputMismatch {
                context,
                field,
                expected,
                actual,
            } => write!(
                f,
                "{context} returned {field} '{actual}', expected '{expected}'"
            ),
            Self::EmptyOutputField { context, field } => {
                write!(f, "{context} returned empty or zero {field}")
            }
            Self::InvalidOutputField {
                context,
                field,
                reason,
            } => write!(f, "{context} returned invalid {field}: {reason}"),
            Self::ProcessFailed { context, detail } => {
                write!(f, "{context} process failed: {detail}")
            }
            Self::RuntimeFailure { context, detail } => {
                write!(f, "{context} runtime invocation failed: {detail}")
            }
        }
    }
}

impl std::error::Error for MantleCasTransferError {}

/// Validated direct-LAN Ed25519-pinned Iroh CAS peer (`iroh://<64-hex>@<rfc1918-ipv4>:<port>`).
///
/// Serializes as its canonical URI string and deserializes strictly through
/// [`DirectLanIrohPeer::parse`] so malformed, CGNAT, hostname, or port-0 peers
/// can never bypass validation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct DirectLanIrohPeer {
    endpoint_id: String,
    ip: Ipv4Addr,
    port: u16,
}

impl TryFrom<String> for DirectLanIrohPeer {
    type Error = MantleCasTransferError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl From<DirectLanIrohPeer> for String {
    fn from(peer: DirectLanIrohPeer) -> Self {
        peer.to_uri()
    }
}

impl DirectLanIrohPeer {
    /// Parse and strictly validate a direct-LAN Iroh peer URI.
    ///
    /// Accepts `iroh://<64-lowercase-hex-ed25519>@<rfc1918-ipv4>[:<port>]` (defaulting
    /// port to [`DEFAULT_MANTLE_CAS_IROH_PORT`] = `7781` when omitted). Rejects CGNAT
    /// (`100.64.0.0/10`), DNS hostnames, `0.0.0.0`, loopback, link-local, public IPs,
    /// IPv6, weak/malformed Ed25519 keys, and port `0`.
    pub fn parse(raw: &str) -> Result<Self, MantleCasTransferError> {
        let uri = raw.trim();
        if uri.is_empty() || uri.len() > MAX_PEER_URI_BYTES {
            return Err(MantleCasTransferError::InvalidPeerUri {
                uri: uri.to_owned(),
                reason: format!("URI must be 1..={MAX_PEER_URI_BYTES} bytes"),
            });
        }
        if uri.starts_with('-')
            || uri
                .bytes()
                .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
        {
            return Err(MantleCasTransferError::InvalidPeerUri {
                uri: uri.to_owned(),
                reason: "URI must not start with '-' or contain whitespace/control characters"
                    .to_owned(),
            });
        }
        let Some(authority) = uri.strip_prefix("iroh://") else {
            return Err(MantleCasTransferError::InvalidPeerUri {
                uri: uri.to_owned(),
                reason: "URI must start with 'iroh://'".to_owned(),
            });
        };
        if authority.contains('/') || authority.contains('?') || authority.contains('#') {
            return Err(MantleCasTransferError::InvalidPeerUri {
                uri: uri.to_owned(),
                reason: "URI must not contain path, query, or fragment components".to_owned(),
            });
        }
        let Some((eid_part, host_port)) = authority.split_once('@') else {
            return Err(MantleCasTransferError::InvalidPeerUri {
                uri: uri.to_owned(),
                reason: "direct-LAN peer URI must include '@<rfc1918-ipv4>[:<port>]'".to_owned(),
            });
        };
        if host_port.is_empty() || host_port.contains('@') {
            return Err(MantleCasTransferError::InvalidPeerUri {
                uri: uri.to_owned(),
                reason: "URI must contain exactly one '@' separating endpoint ID and host"
                    .to_owned(),
            });
        }

        validate_ed25519_endpoint_id(uri, eid_part)?;

        if host_port.contains('[') || host_port.contains(']') {
            return Err(MantleCasTransferError::DisallowedPeerHostname {
                uri: uri.to_owned(),
            });
        }
        let (host_str, port) = match host_port.split_once(':') {
            Some((host, port_str)) => {
                if port_str.is_empty() || port_str.contains(':') {
                    return Err(MantleCasTransferError::InvalidPort {
                        uri: uri.to_owned(),
                        port: port_str.to_owned(),
                    });
                }
                let parsed_port =
                    port_str
                        .parse::<u16>()
                        .map_err(|_| MantleCasTransferError::InvalidPort {
                            uri: uri.to_owned(),
                            port: port_str.to_owned(),
                        })?;
                if parsed_port == 0 {
                    return Err(MantleCasTransferError::InvalidPort {
                        uri: uri.to_owned(),
                        port: port_str.to_owned(),
                    });
                }
                (host, parsed_port)
            }
            None => (host_port, DEFAULT_MANTLE_CAS_IROH_PORT),
        };

        let Ok(ip) = host_str.parse::<Ipv4Addr>() else {
            return Err(MantleCasTransferError::DisallowedPeerHostname {
                uri: uri.to_owned(),
            });
        };
        validate_direct_lan_ipv4(uri, ip)?;

        Ok(Self {
            endpoint_id: eid_part.to_owned(),
            ip,
            port,
        })
    }

    /// Canonical lowercase 64-hex Ed25519 EndpointId.
    #[must_use]
    pub fn endpoint_id(&self) -> &str {
        &self.endpoint_id
    }

    /// Validated RFC1918 direct-LAN IPv4 address.
    #[must_use]
    pub const fn ip(&self) -> Ipv4Addr {
        self.ip
    }

    /// Validated UDP port (`1..=65535`).
    #[must_use]
    pub const fn port(&self) -> u16 {
        self.port
    }

    /// Pinned Mantle CAS Iroh ALPN (`/onix/mantle-cas/1`).
    #[must_use]
    pub const fn alpn(&self) -> &'static str {
        MANTLE_CAS_IROH_ALPN
    }

    /// Render the canonical `iroh://<64-hex>@<ip>:<port>` URI string.
    #[must_use]
    pub fn to_uri(&self) -> String {
        format!("iroh://{}@{}:{}", self.endpoint_id, self.ip, self.port)
    }

    /// Verify that a peer URI reported in Mantle JSON output matches this peer.
    pub fn matches_reported_peer(&self, reported: &str) -> Result<(), MantleCasTransferError> {
        let parsed = Self::parse(reported)?;
        if &parsed != self {
            return Err(MantleCasTransferError::OutputMismatch {
                context: "mantle rust-cache cas-push-store",
                field: "peer",
                expected: self.to_uri(),
                actual: reported.to_owned(),
            });
        }
        Ok(())
    }
}

/// Shared store/state/prefix options passed to `mantle` invocations.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MantleCasStoreOptions {
    pub store_dir: Option<PathBuf>,
    pub state_dir: Option<PathBuf>,
    pub store_prefix: Option<String>,
    pub nix_compat: bool,
}

impl MantleCasStoreOptions {
    /// Resolve and validate the effective logical store prefix.
    pub fn effective_store_prefix(&self) -> Result<&str, MantleCasTransferError> {
        match (self.nix_compat, self.store_prefix.as_deref()) {
            (true, Some(prefix)) => {
                validate_store_prefix(prefix)?;
                if prefix != NIX_COMPAT_STORE_PREFIX {
                    return Err(MantleCasTransferError::ConflictingStorePrefixOptions {
                        prefix: prefix.to_owned(),
                    });
                }
                Ok(NIX_COMPAT_STORE_PREFIX)
            }
            (true, None) => Ok(NIX_COMPAT_STORE_PREFIX),
            (false, Some(prefix)) => {
                validate_store_prefix(prefix)?;
                Ok(prefix)
            }
            (false, None) => Ok(DEFAULT_MANTLE_STORE_PREFIX),
        }
    }

    fn append_global_args(&self, args: &mut Vec<OsString>) -> Result<(), MantleCasTransferError> {
        let _effective_prefix = self.effective_store_prefix()?;
        if let Some(store_dir) = &self.store_dir {
            validate_absolute_local_path(store_dir)?;
            args.push(OsString::from("--store"));
            args.push(store_dir.as_os_str().to_os_string());
        }
        if let Some(state_dir) = &self.state_dir {
            validate_absolute_local_path(state_dir)?;
            args.push(OsString::from("--state-dir"));
            args.push(state_dir.as_os_str().to_os_string());
        }
        if self.nix_compat {
            args.push(OsString::from("--nix-compat"));
        } else if let Some(prefix) = &self.store_prefix {
            args.push(OsString::from("--store-prefix"));
            args.push(OsString::from(prefix));
        }
        Ok(())
    }
}

/// Request parameters for `mantle rust-cache cas-push-store`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MantleCasPushStoreRequest {
    pub peer: DirectLanIrohPeer,
    pub store_paths: Vec<String>,
    pub store: MantleCasStoreOptions,
    pub trust_unsigned: bool,
}

/// Fail-closed parsed JSON summary emitted by `mantle rust-cache cas-push-store`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MantleCasPushStoreSummary {
    pub status: String,
    pub object: String,
    pub bytes: u64,
    pub exported_paths: u32,
    pub peer: String,
    pub roots: Vec<String>,
}

/// Request parameters for `mantle rust-cache cas-pull-store`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MantleCasPullStoreRequest {
    pub peer: DirectLanIrohPeer,
    pub object_blake3: String,
    pub store: MantleCasStoreOptions,
    pub trusted_public_keys: Vec<String>,
    pub trust_unsigned: bool,
    pub no_materialize: bool,
}

/// Fail-closed parsed JSON summary emitted by `mantle rust-cache cas-pull-store`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MantleCasPullStoreSummary {
    pub status: String,
    pub object: String,
    pub bytes: u64,
    pub imported: u32,
    pub skipped_present: u32,
    pub paths: Vec<String>,
}

/// Request parameters for `mantle store add-path --name <NAME> [--export] <PATH> --json`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MantleStoreAddPathRequest {
    pub name: String,
    pub source_path: PathBuf,
    pub export: bool,
    pub store: MantleCasStoreOptions,
}

/// Fail-closed parsed JSON summary emitted by `mantle store add-path --json`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MantleStoreAddPathSummary {
    pub store_path: String,
    pub nar_hash: String,
    pub nar_size: u64,
    pub blake3: String,
    pub ca: String,
}

/// Build validated `mantle` argv for `mantle rust-cache cas-push-store` over direct-LAN Iroh.
pub fn mantle_cas_push_store_argv(
    request: &MantleCasPushStoreRequest,
) -> Result<Vec<OsString>, MantleCasTransferError> {
    if request.store_paths.is_empty() {
        return Err(MantleCasTransferError::EmptyStorePaths);
    }
    if request.store_paths.len() > MAX_CAS_STORE_PATHS {
        return Err(MantleCasTransferError::TooManyStorePaths {
            count: request.store_paths.len(),
            max: MAX_CAS_STORE_PATHS,
        });
    }
    let store_prefix = request.store.effective_store_prefix()?;
    for store_path in &request.store_paths {
        validate_store_path(store_path, store_prefix)?;
    }

    let mut args = vec![OsString::from("--json")];
    request.store.append_global_args(&mut args)?;
    args.push(OsString::from("rust-cache"));
    args.push(OsString::from("cas-push-store"));
    args.push(OsString::from("--to"));
    args.push(OsString::from(request.peer.to_uri()));
    if request.trust_unsigned {
        args.push(OsString::from("--trust-unsigned"));
    }
    for store_path in &request.store_paths {
        args.push(OsString::from(store_path));
    }
    Ok(args)
}

/// Build validated `mantle` argv for `mantle rust-cache cas-pull-store` over direct-LAN Iroh.
pub fn mantle_cas_pull_store_argv(
    request: &MantleCasPullStoreRequest,
) -> Result<Vec<OsString>, MantleCasTransferError> {
    validate_blake3_hex("object_blake3", &request.object_blake3)?;
    if request.trust_unsigned && !request.trusted_public_keys.is_empty() {
        return Err(MantleCasTransferError::ConflictingTrustOptions);
    }
    if request.trusted_public_keys.len() > MAX_TRUSTED_PUBLIC_KEYS {
        return Err(MantleCasTransferError::TooManyTrustedPublicKeys {
            count: request.trusted_public_keys.len(),
            max: MAX_TRUSTED_PUBLIC_KEYS,
        });
    }
    for key in &request.trusted_public_keys {
        validate_trusted_public_key(key)?;
    }

    let mut args = vec![OsString::from("--json")];
    request.store.append_global_args(&mut args)?;
    args.push(OsString::from("rust-cache"));
    args.push(OsString::from("cas-pull-store"));
    args.push(OsString::from("--from"));
    args.push(OsString::from(request.peer.to_uri()));
    args.push(OsString::from("--object"));
    args.push(OsString::from(&request.object_blake3));
    for key in &request.trusted_public_keys {
        args.push(OsString::from("--trusted-public-keys"));
        args.push(OsString::from(key));
    }
    if request.trust_unsigned {
        args.push(OsString::from("--trust-unsigned"));
    }
    if request.no_materialize {
        args.push(OsString::from("--no-materialize"));
    }
    Ok(args)
}

/// Build validated `mantle` argv for `mantle store add-path --name <name> <path> --json`.
///
/// Never invokes `nix store add-path`. Rejects invalid store names, path traversal (`..`),
/// leading `-` flag injection, and invalid store/state options.
pub fn mantle_store_add_path_argv(
    request: &MantleStoreAddPathRequest,
) -> Result<Vec<OsString>, MantleCasTransferError> {
    validate_store_name(&request.name)?;
    validate_local_path(&request.source_path)?;

    let mut args = Vec::new();
    request.store.append_global_args(&mut args)?;
    args.push(OsString::from("store"));
    args.push(OsString::from("add-path"));
    args.push(OsString::from("--name"));
    args.push(OsString::from(&request.name));
    if request.export {
        args.push(OsString::from("--export"));
    }
    args.push(request.source_path.as_os_str().to_os_string());
    args.push(OsString::from("--json"));
    Ok(args)
}

/// Parse and fail-closed verify structured JSON output from `mantle rust-cache cas-push-store`.
pub fn parse_mantle_cas_push_store_output(
    stdout: &[u8],
    expected_peer: &DirectLanIrohPeer,
    expected_store_prefix: &str,
) -> Result<MantleCasPushStoreSummary, MantleCasTransferError> {
    const CTX: &str = "mantle rust-cache cas-push-store";
    validate_store_prefix(expected_store_prefix)?;
    let summary: MantleCasPushStoreSummary = parse_bounded_json(CTX, stdout)?;

    if summary.status != "pushed" {
        return Err(MantleCasTransferError::UnexpectedStatus {
            context: CTX,
            expected: "pushed",
            actual: summary.status,
        });
    }
    validate_blake3_hex("object", &summary.object)?;
    if summary.bytes == 0 {
        return Err(MantleCasTransferError::EmptyOutputField {
            context: CTX,
            field: "bytes",
        });
    }
    if summary.exported_paths == 0 {
        return Err(MantleCasTransferError::EmptyOutputField {
            context: CTX,
            field: "exported_paths",
        });
    }
    expected_peer.matches_reported_peer(&summary.peer)?;
    if summary.roots.is_empty() {
        return Err(MantleCasTransferError::EmptyOutputField {
            context: CTX,
            field: "roots",
        });
    }
    if summary.roots.len() > MAX_CAS_STORE_PATHS {
        return Err(MantleCasTransferError::TooManyStorePaths {
            count: summary.roots.len(),
            max: MAX_CAS_STORE_PATHS,
        });
    }
    for root in &summary.roots {
        validate_store_path(root, expected_store_prefix)?;
    }
    Ok(summary)
}

/// Parse and fail-closed verify structured JSON output from `mantle rust-cache cas-pull-store`.
pub fn parse_mantle_cas_pull_store_output(
    stdout: &[u8],
    expected_object: &str,
    expected_store_prefix: &str,
) -> Result<MantleCasPullStoreSummary, MantleCasTransferError> {
    const CTX: &str = "mantle rust-cache cas-pull-store";
    validate_blake3_hex("expected_object", expected_object)?;
    validate_store_prefix(expected_store_prefix)?;
    let summary: MantleCasPullStoreSummary = parse_bounded_json(CTX, stdout)?;

    if summary.status != "pulled" {
        return Err(MantleCasTransferError::UnexpectedStatus {
            context: CTX,
            expected: "pulled",
            actual: summary.status,
        });
    }
    validate_blake3_hex("object", &summary.object)?;
    if summary.object != expected_object {
        return Err(MantleCasTransferError::OutputMismatch {
            context: CTX,
            field: "object",
            expected: expected_object.to_owned(),
            actual: summary.object,
        });
    }
    if summary.bytes == 0 {
        return Err(MantleCasTransferError::EmptyOutputField {
            context: CTX,
            field: "bytes",
        });
    }
    let total_paths = summary
        .imported
        .checked_add(summary.skipped_present)
        .ok_or_else(|| MantleCasTransferError::InvalidOutputField {
            context: CTX,
            field: "imported+skipped_present",
            reason: "imported + skipped_present overflowed u32".to_owned(),
        })?;
    if total_paths == 0 {
        return Err(MantleCasTransferError::EmptyOutputField {
            context: CTX,
            field: "imported+skipped_present",
        });
    }
    if summary.paths.is_empty() {
        return Err(MantleCasTransferError::EmptyOutputField {
            context: CTX,
            field: "paths",
        });
    }
    if summary.paths.len() > MAX_CAS_STORE_PATHS {
        return Err(MantleCasTransferError::TooManyStorePaths {
            count: summary.paths.len(),
            max: MAX_CAS_STORE_PATHS,
        });
    }
    for store_path in &summary.paths {
        validate_store_path(store_path, expected_store_prefix)?;
    }
    Ok(summary)
}

/// Parse and fail-closed verify structured JSON output from `mantle store add-path --json`.
pub fn parse_mantle_store_add_path_output(
    stdout: &[u8],
    expected_name: &str,
    expected_store_prefix: &str,
) -> Result<MantleStoreAddPathSummary, MantleCasTransferError> {
    const CTX: &str = "mantle store add-path";
    validate_store_name(expected_name)?;
    validate_store_prefix(expected_store_prefix)?;
    let summary: MantleStoreAddPathSummary = parse_bounded_json(CTX, stdout)?;

    let actual_name = validate_store_path(&summary.store_path, expected_store_prefix)?;
    if actual_name != expected_name {
        return Err(MantleCasTransferError::OutputMismatch {
            context: CTX,
            field: "store_path.name",
            expected: expected_name.to_owned(),
            actual: actual_name.to_owned(),
        });
    }
    validate_sri_sha256(CTX, &summary.nar_hash)?;
    if summary.nar_size == 0 {
        return Err(MantleCasTransferError::EmptyOutputField {
            context: CTX,
            field: "nar_size",
        });
    }
    validate_blake3_hex("blake3", &summary.blake3)?;
    validate_fixed_recursive_ca(CTX, &summary.ca)?;
    Ok(summary)
}

/// Execute `mantle rust-cache cas-push-store` through a bounded [`MantleRuntime`]
/// and verify the returned structured JSON summary fail-closed.
pub fn mantle_cas_push_store<R: MantleRuntime>(
    runtime: &mut R,
    mantle_bin: &Path,
    current_dir: &Path,
    limits: ExecutionLimits,
    request: &MantleCasPushStoreRequest,
) -> Result<MantleCasPushStoreSummary, MantleCasTransferError> {
    const CTX: &str = "mantle rust-cache cas-push-store";
    validate_absolute_local_path(mantle_bin)?;
    validate_absolute_local_path(current_dir)?;
    let args = mantle_cas_push_store_argv(request)?;
    let store_prefix = request.store.effective_store_prefix()?;
    let stdout = run_mantle_checked(runtime, CTX, mantle_bin, current_dir, limits, args)?;
    parse_mantle_cas_push_store_output(&stdout, &request.peer, store_prefix)
}

/// Execute `mantle rust-cache cas-pull-store` through a bounded [`MantleRuntime`]
/// and verify the returned structured JSON summary fail-closed.
pub fn mantle_cas_pull_store<R: MantleRuntime>(
    runtime: &mut R,
    mantle_bin: &Path,
    current_dir: &Path,
    limits: ExecutionLimits,
    request: &MantleCasPullStoreRequest,
) -> Result<MantleCasPullStoreSummary, MantleCasTransferError> {
    const CTX: &str = "mantle rust-cache cas-pull-store";
    validate_absolute_local_path(mantle_bin)?;
    validate_absolute_local_path(current_dir)?;
    let args = mantle_cas_pull_store_argv(request)?;
    let store_prefix = request.store.effective_store_prefix()?;
    let stdout = run_mantle_checked(runtime, CTX, mantle_bin, current_dir, limits, args)?;
    parse_mantle_cas_pull_store_output(&stdout, &request.object_blake3, store_prefix)
}

/// Execute `mantle store add-path` through a bounded [`MantleRuntime`]
/// and verify the returned structured JSON summary fail-closed.
pub fn mantle_store_add_path<R: MantleRuntime>(
    runtime: &mut R,
    mantle_bin: &Path,
    current_dir: &Path,
    limits: ExecutionLimits,
    request: &MantleStoreAddPathRequest,
) -> Result<MantleStoreAddPathSummary, MantleCasTransferError> {
    const CTX: &str = "mantle store add-path";
    validate_absolute_local_path(mantle_bin)?;
    validate_absolute_local_path(current_dir)?;
    let args = mantle_store_add_path_argv(request)?;
    let store_prefix = request.store.effective_store_prefix()?;
    let stdout = run_mantle_checked(runtime, CTX, mantle_bin, current_dir, limits, args)?;
    parse_mantle_store_add_path_output(&stdout, &request.name, store_prefix)
}

fn run_mantle_checked<R: MantleRuntime>(
    runtime: &mut R,
    context: &'static str,
    mantle_bin: &Path,
    current_dir: &Path,
    limits: ExecutionLimits,
    args: Vec<OsString>,
) -> Result<Vec<u8>, MantleCasTransferError> {
    let invocation = ProcessInvocation {
        program: mantle_bin.to_path_buf(),
        args,
        current_dir: current_dir.to_path_buf(),
        environment: Vec::new(),
        limits,
    };
    let output =
        runtime
            .run(&invocation)
            .map_err(|error| MantleCasTransferError::RuntimeFailure {
                context,
                detail: format!("{error:?}"),
            })?;
    match output {
        MantleProcessOutput::Exited {
            process_status: Some(0),
            stdout,
            ..
        } => Ok(stdout),
        MantleProcessOutput::Exited {
            process_status,
            stderr,
            ..
        } => {
            let stderr_preview = String::from_utf8_lossy(&stderr);
            let trimmed = stderr_preview.trim();
            let detail = if trimmed.is_empty() {
                format!("exit status {process_status:?}")
            } else {
                format!("exit status {process_status:?}: {trimmed}")
            };
            Err(MantleCasTransferError::ProcessFailed { context, detail })
        }
        MantleProcessOutput::TimedOut => Err(MantleCasTransferError::ProcessFailed {
            context,
            detail: "process timed out".to_owned(),
        }),
        MantleProcessOutput::Cancelled => Err(MantleCasTransferError::ProcessFailed {
            context,
            detail: "process cancelled".to_owned(),
        }),
        MantleProcessOutput::OutputLimitExceeded => Err(MantleCasTransferError::ProcessFailed {
            context,
            detail: "process output exceeded bounded limit".to_owned(),
        }),
        MantleProcessOutput::Unknown => Err(MantleCasTransferError::ProcessFailed {
            context,
            detail: "process ended with unknown outcome".to_owned(),
        }),
    }
}

fn parse_bounded_json<T: for<'de> Deserialize<'de>>(
    context: &'static str,
    stdout: &[u8],
) -> Result<T, MantleCasTransferError> {
    if stdout.len() > MAX_CAS_JSON_OUTPUT_BYTES {
        return Err(MantleCasTransferError::OutputTooLarge {
            len: stdout.len(),
            max: MAX_CAS_JSON_OUTPUT_BYTES,
        });
    }
    let text =
        std::str::from_utf8(stdout).map_err(|err| MantleCasTransferError::InvalidUtf8Output {
            detail: err.to_string(),
        })?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(MantleCasTransferError::InvalidJsonOutput {
            context,
            detail: "stdout is empty".to_owned(),
        });
    }
    serde_json::from_str(trimmed).map_err(|err| MantleCasTransferError::InvalidJsonOutput {
        context,
        detail: err.to_string(),
    })
}

fn validate_ed25519_endpoint_id(uri: &str, hex: &str) -> Result<(), MantleCasTransferError> {
    if hex.len() != ED25519_PUBLIC_KEY_HEX_LEN {
        return Err(MantleCasTransferError::InvalidEndpointKey {
            uri: uri.to_owned(),
            reason: format!(
                "endpoint ID must be {ED25519_PUBLIC_KEY_HEX_LEN} lowercase hex chars, got {}",
                hex.len()
            ),
        });
    }
    let mut raw = [0u8; ED25519_PUBLIC_KEY_BYTES];
    for (slot, pair) in raw.iter_mut().zip(hex.as_bytes().chunks_exact(2)) {
        let Some(&hi_byte) = pair.first() else {
            return Err(MantleCasTransferError::InvalidEndpointKey {
                uri: uri.to_owned(),
                reason: "truncated hex byte".to_owned(),
            });
        };
        let Some(&lo_byte) = pair.get(1) else {
            return Err(MantleCasTransferError::InvalidEndpointKey {
                uri: uri.to_owned(),
                reason: "truncated hex byte".to_owned(),
            });
        };
        let hi = decode_lower_hex_nibble(hi_byte).ok_or_else(|| {
            MantleCasTransferError::InvalidEndpointKey {
                uri: uri.to_owned(),
                reason: "endpoint ID must contain only lowercase hexadecimal digits [0-9a-f]"
                    .to_owned(),
            }
        })?;
        let lo = decode_lower_hex_nibble(lo_byte).ok_or_else(|| {
            MantleCasTransferError::InvalidEndpointKey {
                uri: uri.to_owned(),
                reason: "endpoint ID must contain only lowercase hexadecimal digits [0-9a-f]"
                    .to_owned(),
            }
        })?;
        *slot = (hi << 4) | lo;
    }
    let verifying_key = VerifyingKey::from_bytes(&raw).map_err(|err| {
        MantleCasTransferError::InvalidEndpointKey {
            uri: uri.to_owned(),
            reason: format!("not a valid Ed25519 public key point: {err}"),
        }
    })?;
    if verifying_key.is_weak() {
        return Err(MantleCasTransferError::InvalidEndpointKey {
            uri: uri.to_owned(),
            reason: "small-order/weak Ed25519 public key rejected".to_owned(),
        });
    }
    Ok(())
}

const fn decode_lower_hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte.saturating_sub(b'0')),
        b'a'..=b'f' => Some(byte.saturating_sub(b'a').saturating_add(10)),
        _ => None,
    }
}

fn validate_direct_lan_ipv4(uri: &str, ip: Ipv4Addr) -> Result<(), MantleCasTransferError> {
    if ip.is_unspecified() {
        return Err(MantleCasTransferError::UnspecifiedIpDisallowed {
            uri: uri.to_owned(),
            ip: ip.to_string(),
        });
    }
    let octets = ip.octets();
    if octets[0] == 100 && (64..=127).contains(&octets[1]) {
        return Err(MantleCasTransferError::TailscaleCgnatDisallowed {
            uri: uri.to_owned(),
            ip: ip.to_string(),
        });
    }
    let is_rfc1918 = octets[0] == 10
        || (octets[0] == 172 && (16..=31).contains(&octets[1]))
        || (octets[0] == 192 && octets[1] == 168);
    if !is_rfc1918 {
        return Err(MantleCasTransferError::NonPrivateLanIpDisallowed {
            uri: uri.to_owned(),
            ip: ip.to_string(),
        });
    }
    Ok(())
}

/// Validate a logical store prefix (e.g. `/nix/store` or `/mantle/store`).
pub fn validate_store_prefix(prefix: &str) -> Result<(), MantleCasTransferError> {
    if prefix.is_empty() || prefix.len() > MAX_STORE_PATH_BYTES {
        return Err(MantleCasTransferError::InvalidStorePrefix {
            prefix: prefix.to_owned(),
            reason: "store prefix must be non-empty and bounded".to_owned(),
        });
    }
    if !prefix.starts_with('/') || prefix == "/" || prefix.ends_with('/') {
        return Err(MantleCasTransferError::InvalidStorePrefix {
            prefix: prefix.to_owned(),
            reason: "store prefix must be a canonical absolute path without trailing '/'"
                .to_owned(),
        });
    }
    if prefix
        .bytes()
        .any(|byte| byte == 0 || byte.is_ascii_control() || byte.is_ascii_whitespace())
    {
        return Err(MantleCasTransferError::InvalidStorePrefix {
            prefix: prefix.to_owned(),
            reason: "store prefix contains whitespace or control characters".to_owned(),
        });
    }
    for segment in prefix.split('/').skip(1) {
        if segment == ".." {
            return Err(MantleCasTransferError::PathTraversalDisallowed {
                path: prefix.to_owned(),
            });
        }
        if segment.is_empty() || segment == "." {
            return Err(MantleCasTransferError::InvalidStorePrefix {
                prefix: prefix.to_owned(),
                reason: "store prefix must not contain empty or '.' segments".to_owned(),
            });
        }
    }
    Ok(())
}

/// Validate a Nix/Mantle store path `<store_prefix>/<32-char-nixbase32>-<name>` and return `<name>`.
pub fn validate_store_path<'a>(
    path: &'a str,
    store_prefix: &str,
) -> Result<&'a str, MantleCasTransferError> {
    validate_store_prefix(store_prefix)?;
    if path.is_empty() || path.len() > MAX_STORE_PATH_BYTES {
        return Err(MantleCasTransferError::InvalidStorePath {
            path: path.to_owned(),
            reason: format!("store path must be 1..={MAX_STORE_PATH_BYTES} bytes"),
        });
    }
    if path.starts_with('-')
        || path
            .bytes()
            .any(|byte| byte == 0 || byte.is_ascii_control() || byte.is_ascii_whitespace())
    {
        return Err(MantleCasTransferError::InvalidStorePath {
            path: path.to_owned(),
            reason: "store path must not start with '-' or contain whitespace/control characters"
                .to_owned(),
        });
    }
    if path.split('/').any(|segment| segment == "..") {
        return Err(MantleCasTransferError::PathTraversalDisallowed {
            path: path.to_owned(),
        });
    }
    let Some(after_prefix) = path.strip_prefix(store_prefix) else {
        return Err(MantleCasTransferError::InvalidStorePath {
            path: path.to_owned(),
            reason: format!("store path must live under '{store_prefix}/'"),
        });
    };
    let Some(entry) = after_prefix.strip_prefix('/') else {
        return Err(MantleCasTransferError::InvalidStorePath {
            path: path.to_owned(),
            reason: format!("store path must live directly under '{store_prefix}/'"),
        });
    };
    if entry.contains('/') || entry.contains('\\') {
        return Err(MantleCasTransferError::InvalidStorePath {
            path: path.to_owned(),
            reason: "store path must name a top-level store entry without subpaths".to_owned(),
        });
    }
    let Some((hash_part, name_part)) = entry.split_once('-') else {
        return Err(MantleCasTransferError::InvalidStorePath {
            path: path.to_owned(),
            reason: "store entry must have '<32-char-nixbase32>-<name>' format".to_owned(),
        });
    };
    if hash_part.len() != NIX_BASE32_HASH_LEN || !hash_part.bytes().all(is_nix_base32_byte) {
        return Err(MantleCasTransferError::InvalidStorePath {
            path: path.to_owned(),
            reason: "store entry hash must be 32 Nix base32 characters".to_owned(),
        });
    }
    validate_store_name(name_part)?;
    Ok(name_part)
}

/// Validate a Nix/Mantle store path name (matching Nix `checkName`, rejecting traversal/slashes).
pub fn validate_store_name(name: &str) -> Result<(), MantleCasTransferError> {
    if name.is_empty() || name.len() > MAX_STORE_NAME_BYTES {
        return Err(MantleCasTransferError::InvalidStoreName {
            name: name.to_owned(),
            reason: format!("name must be 1..={MAX_STORE_NAME_BYTES} bytes"),
        });
    }
    if name == "." || name == ".." || name.starts_with('.') || name.starts_with('-') {
        return Err(MantleCasTransferError::InvalidStoreName {
            name: name.to_owned(),
            reason: "name must not be '.'/'..' or start with '.' or '-'".to_owned(),
        });
    }
    if !name.bytes().all(is_valid_store_name_byte) {
        return Err(MantleCasTransferError::InvalidStoreName {
            name: name.to_owned(),
            reason: "name contains characters outside [0-9A-Za-z+-._?=]".to_owned(),
        });
    }
    Ok(())
}

/// Validate a local filesystem path passed to `mantle store add-path` (rejecting traversal/flags).
pub fn validate_local_path(path: &Path) -> Result<(), MantleCasTransferError> {
    let Some(text) = path.to_str() else {
        return Err(MantleCasTransferError::InvalidLocalPath {
            path: path.display().to_string(),
            reason: "path must be valid UTF-8".to_owned(),
        });
    };
    if text.is_empty() || text.len() > MAX_LOCAL_PATH_BYTES {
        return Err(MantleCasTransferError::InvalidLocalPath {
            path: text.to_owned(),
            reason: format!("path must be 1..={MAX_LOCAL_PATH_BYTES} bytes"),
        });
    }
    if text.starts_with('-') {
        return Err(MantleCasTransferError::InvalidLocalPath {
            path: text.to_owned(),
            reason: "path must not start with '-' (CLI flag injection disallowed)".to_owned(),
        });
    }
    if text
        .bytes()
        .any(|byte| byte == 0 || byte.is_ascii_control())
    {
        return Err(MantleCasTransferError::InvalidLocalPath {
            path: text.to_owned(),
            reason: "path must not contain NUL or control characters".to_owned(),
        });
    }
    if path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
        || text.split(['/', '\\']).any(|segment| segment == "..")
    {
        return Err(MantleCasTransferError::PathTraversalDisallowed {
            path: text.to_owned(),
        });
    }
    Ok(())
}

fn validate_absolute_local_path(path: &Path) -> Result<(), MantleCasTransferError> {
    validate_local_path(path)?;
    if !path.is_absolute() {
        return Err(MantleCasTransferError::InvalidLocalPath {
            path: path.display().to_string(),
            reason: "path must be absolute".to_owned(),
        });
    }
    Ok(())
}

/// Validate a canonical 64-character lowercase hexadecimal BLAKE3 digest.
pub fn validate_blake3_hex(field: &'static str, value: &str) -> Result<(), MantleCasTransferError> {
    if value.len() != BLAKE3_HEX_LEN
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(MantleCasTransferError::InvalidBlake3Hex {
            field,
            value: value.to_owned(),
        });
    }
    Ok(())
}

fn validate_trusted_public_key(key: &str) -> Result<(), MantleCasTransferError> {
    if key.is_empty() || key.len() > MAX_TRUSTED_KEY_BYTES {
        return Err(MantleCasTransferError::InvalidTrustedPublicKey {
            key: key.to_owned(),
            reason: format!("key must be 1..={MAX_TRUSTED_KEY_BYTES} bytes"),
        });
    }
    if key.starts_with('-')
        || key
            .bytes()
            .any(|byte| byte == 0 || byte.is_ascii_control() || byte.is_ascii_whitespace())
    {
        return Err(MantleCasTransferError::InvalidTrustedPublicKey {
            key: key.to_owned(),
            reason: "key must not start with '-' or contain whitespace/control characters"
                .to_owned(),
        });
    }
    let Some((name, encoded)) = key.split_once(':') else {
        return Err(MantleCasTransferError::InvalidTrustedPublicKey {
            key: key.to_owned(),
            reason: "trusted public key must have '<name>:<base64>' format".to_owned(),
        });
    };
    if name.is_empty()
        || encoded.is_empty()
        || !encoded.bytes().all(is_base64_byte)
        || encoded.contains(':')
    {
        return Err(MantleCasTransferError::InvalidTrustedPublicKey {
            key: key.to_owned(),
            reason: "trusted public key must have non-empty name and valid base64 payload"
                .to_owned(),
        });
    }
    Ok(())
}

fn validate_sri_sha256(
    context: &'static str,
    nar_hash: &str,
) -> Result<(), MantleCasTransferError> {
    let Some(b64) = nar_hash.strip_prefix("sha256-") else {
        return Err(MantleCasTransferError::InvalidOutputField {
            context,
            field: "nar_hash",
            reason: "must be an SRI 'sha256-<base64>' digest".to_owned(),
        });
    };
    if b64.len() != SRI_SHA256_BASE64_LEN || !b64.ends_with('=') || !b64.bytes().all(is_base64_byte)
    {
        return Err(MantleCasTransferError::InvalidOutputField {
            context,
            field: "nar_hash",
            reason: "invalid base64 SRI sha256 digest length or alphabet".to_owned(),
        });
    }
    Ok(())
}

fn validate_fixed_recursive_ca(
    context: &'static str,
    ca: &str,
) -> Result<(), MantleCasTransferError> {
    if let Some(nix_b32) = ca.strip_prefix("fixed:r:sha256:") {
        if nix_b32.len() == NIX_SHA256_BASE32_LEN && nix_b32.bytes().all(is_nix_base32_byte) {
            return Ok(());
        }
        if nix_b32.len() == SHA256_HEX_LEN
            && nix_b32
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Ok(());
        }
        return Err(MantleCasTransferError::InvalidOutputField {
            context,
            field: "ca",
            reason: "invalid fixed:r:sha256 digest payload".to_owned(),
        });
    }
    if let Some(sri_b64) = ca.strip_prefix("fixed:r:sha256-") {
        if sri_b64.len() == SRI_SHA256_BASE64_LEN
            && sri_b64.ends_with('=')
            && sri_b64.bytes().all(is_base64_byte)
        {
            return Ok(());
        }
        return Err(MantleCasTransferError::InvalidOutputField {
            context,
            field: "ca",
            reason: "invalid fixed:r:sha256- SRI base64 payload".to_owned(),
        });
    }
    Err(MantleCasTransferError::InvalidOutputField {
        context,
        field: "ca",
        reason: "must begin with 'fixed:r:sha256:' or 'fixed:r:sha256-'".to_owned(),
    })
}

const fn is_nix_base32_byte(byte: u8) -> bool {
    matches!(
        byte,
        b'0'..=b'9'
            | b'a'..=b'd'
            | b'f'..=b'n'
            | b'p'..=b's'
            | b'v'..=b'z'
    )
}

const fn is_valid_store_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.' | b'_' | b'?' | b'=')
}

const fn is_base64_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'=')
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;

    use ed25519_dalek::SigningKey;
    use kiln_provider_api::{PortFailure, PortResult};
    use kiln_types::ContentId;

    use super::*;

    fn sample_valid_ed25519_hex(seed_byte: u8) -> String {
        let key = SigningKey::from_bytes(&[seed_byte; 32]);
        let verifying = key.verifying_key();
        let mut out = String::with_capacity(64);
        for byte in verifying.to_bytes() {
            out.push_str(&format!("{byte:02x}"));
        }
        out
    }

    fn sample_store_path(prefix: &str, name: &str) -> String {
        format!("{prefix}/0123456789abcdfghijklmnpqrsvwxyz-{name}")
    }

    fn sample_blake3_hex(ch: char) -> String {
        std::iter::repeat_n(ch, 64).collect()
    }

    fn sample_sri_sha256() -> String {
        "sha256-47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=".to_owned()
    }

    fn sample_ca() -> String {
        "fixed:r:sha256:0mdqa9w1p6cmli6976v4wi0sw9r4p5prkj7lzfd1877wk11c9c73".to_owned()
    }

    fn sample_limits() -> ExecutionLimits {
        ExecutionLimits {
            timeout_ms: 15_000,
            stdin_max_bytes: 1,
            stdout_max_bytes: MAX_CAS_JSON_OUTPUT_BYTES,
            stderr_max_bytes: 64 * 1024,
            poll_interval_ms: 10,
            teardown_timeout_ms: 1_000,
        }
    }

    struct StubMantleRuntime {
        seen: Vec<ProcessInvocation>,
        next_result: PortResult<MantleProcessOutput>,
    }

    impl StubMantleRuntime {
        fn returning_stdout(stdout: impl Into<Vec<u8>>) -> Self {
            Self {
                seen: Vec::new(),
                next_result: Ok(MantleProcessOutput::Exited {
                    process_status: Some(0),
                    stdout: stdout.into(),
                    stderr: Vec::new(),
                }),
            }
        }

        fn returning_output(output: MantleProcessOutput) -> Self {
            Self {
                seen: Vec::new(),
                next_result: Ok(output),
            }
        }
    }

    impl MantleRuntime for StubMantleRuntime {
        fn file_identity(&self, _path: &Path, _max_bytes: u64) -> PortResult<ContentId> {
            Err(PortFailure::infrastructure("stub", "unused"))
        }

        fn run(&mut self, invocation: &ProcessInvocation) -> PortResult<MantleProcessOutput> {
            self.seen.push(invocation.clone());
            self.next_result.clone()
        }

        fn run_with_cancellation(
            &mut self,
            invocation: &ProcessInvocation,
            _cancellation: &AtomicBool,
        ) -> PortResult<MantleProcessOutput> {
            self.run(invocation)
        }

        fn read_log(
            &self,
            _path: &Path,
            _offset: usize,
            _max_bytes: usize,
            _total_bound: usize,
        ) -> PortResult<(Vec<u8>, bool)> {
            Err(PortFailure::infrastructure("stub", "unused"))
        }
    }

    #[test]
    fn direct_lan_iroh_peer_accepts_rfc1918_and_pins_alpn() -> Result<(), MantleCasTransferError> {
        let eid = sample_valid_ed25519_hex(0x42);
        for (raw_host, expected_ip, expected_port) in [
            ("192.168.1.252:7781", Ipv4Addr::new(192, 168, 1, 252), 7781),
            ("10.0.4.19", Ipv4Addr::new(10, 0, 4, 19), 7781),
            ("172.16.20.5:9443", Ipv4Addr::new(172, 16, 20, 5), 9443),
            ("172.31.255.1:7781", Ipv4Addr::new(172, 31, 255, 1), 7781),
        ] {
            let uri = format!("iroh://{eid}@{raw_host}");
            let peer = DirectLanIrohPeer::parse(&uri)?;
            assert_eq!(peer.endpoint_id(), eid);
            assert_eq!(peer.ip(), expected_ip);
            assert_eq!(peer.port(), expected_port);
            assert_eq!(peer.alpn(), MANTLE_CAS_IROH_ALPN);
            assert_eq!(peer.alpn(), "/onix/mantle-cas/1");
            assert_eq!(
                peer.to_uri(),
                format!("iroh://{eid}@{expected_ip}:{expected_port}")
            );
        }
        Ok(())
    }

    #[test]
    fn direct_lan_iroh_peer_rejects_cgnat_hostnames_public_and_weak_keys() {
        let eid = sample_valid_ed25519_hex(0x11);

        // Tailscale CGNAT 100.64.0.0/10
        for cgnat_ip in ["100.64.0.1", "100.100.103.95", "100.127.255.254"] {
            let uri = format!("iroh://{eid}@{cgnat_ip}:7781");
            assert!(matches!(
                DirectLanIrohPeer::parse(&uri),
                Err(MantleCasTransferError::TailscaleCgnatDisallowed { .. })
            ));
        }

        // DNS hostnames & IPv6 literals
        for bad_host in [
            "aspen1.ts.net:7781",
            "localhost:7781",
            "builder.internal:7781",
            "[::1]:7781",
            "[fd00::1]:7781",
        ] {
            let uri = format!("iroh://{eid}@{bad_host}");
            assert!(matches!(
                DirectLanIrohPeer::parse(&uri),
                Err(MantleCasTransferError::DisallowedPeerHostname { .. })
            ));
        }

        // Unspecified 0.0.0.0
        assert!(matches!(
            DirectLanIrohPeer::parse(&format!("iroh://{eid}@0.0.0.0:7781")),
            Err(MantleCasTransferError::UnspecifiedIpDisallowed { .. })
        ));

        // Non-RFC1918 IPv4 (loopback, link-local, public, multicast, boundary 172.15/172.32)
        for bad_ip in [
            "127.0.0.1",
            "169.254.1.10",
            "8.8.8.8",
            "1.1.1.1",
            "224.0.0.1",
            "172.15.255.255",
            "172.32.0.1",
            "100.63.255.255",
            "100.128.0.1",
        ] {
            let uri = format!("iroh://{eid}@{bad_ip}:7781");
            assert!(matches!(
                DirectLanIrohPeer::parse(&uri),
                Err(MantleCasTransferError::NonPrivateLanIpDisallowed { .. })
            ));
        }

        // Port 0 and non-numeric port
        assert!(matches!(
            DirectLanIrohPeer::parse(&format!("iroh://{eid}@192.168.1.252:0")),
            Err(MantleCasTransferError::InvalidPort { .. })
        ));
        assert!(matches!(
            DirectLanIrohPeer::parse(&format!("iroh://{eid}@192.168.1.252:abc")),
            Err(MantleCasTransferError::InvalidPort { .. })
        ));

        // Bare iroh://<eid> without direct LAN IP, wrong scheme, path/query suffix
        assert!(matches!(
            DirectLanIrohPeer::parse(&format!("iroh://{eid}")),
            Err(MantleCasTransferError::InvalidPeerUri { .. })
        ));
        assert!(matches!(
            DirectLanIrohPeer::parse("http://192.168.1.252:7780"),
            Err(MantleCasTransferError::InvalidPeerUri { .. })
        ));
        assert!(matches!(
            DirectLanIrohPeer::parse(&format!("iroh://{eid}@192.168.1.252:7781/extra")),
            Err(MantleCasTransferError::InvalidPeerUri { .. })
        ));

        // Weak / small-order Ed25519 identity point (0x01 followed by 31 zero bytes)
        let weak_identity = format!("01{}", "00".repeat(31));
        assert!(matches!(
            DirectLanIrohPeer::parse(&format!("iroh://{weak_identity}@192.168.1.252:7781")),
            Err(MantleCasTransferError::InvalidEndpointKey { .. })
        ));

        // Uppercase hex rejected
        let upper = eid.to_ascii_uppercase();
        assert!(matches!(
            DirectLanIrohPeer::parse(&format!("iroh://{upper}@192.168.1.252:7781")),
            Err(MantleCasTransferError::InvalidEndpointKey { .. })
        ));
    }

    #[test]
    fn path_traversal_and_invalid_store_names_are_rejected() {
        // Store path traversal & invalid Nix base32 ('e', 'o', 't', 'u' forbidden)
        assert!(matches!(
            validate_store_path("/nix/store/../etc/passwd", "/nix/store"),
            Err(MantleCasTransferError::PathTraversalDisallowed { .. })
        ));
        assert!(matches!(
            validate_store_path(
                "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-foo/../../bar",
                "/nix/store"
            ),
            Err(MantleCasTransferError::PathTraversalDisallowed { .. })
        ));
        assert!(matches!(
            validate_store_path(
                "/nix/store/eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee-bad-base32",
                "/nix/store"
            ),
            Err(MantleCasTransferError::InvalidStorePath { .. })
        ));
        assert!(matches!(
            validate_store_path(
                "/mantle/store/0123456789abcdfghijklmnpqrsvwxyz-wrong-prefix",
                "/nix/store"
            ),
            Err(MantleCasTransferError::InvalidStorePath { .. })
        ));
        assert!(matches!(
            validate_store_path(
                "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-pkg/subfile",
                "/nix/store"
            ),
            Err(MantleCasTransferError::InvalidStorePath { .. })
        ));

        // Local path traversal and leading '-' flag injection
        assert!(matches!(
            validate_local_path(Path::new("../secret")),
            Err(MantleCasTransferError::PathTraversalDisallowed { .. })
        ));
        assert!(matches!(
            validate_local_path(Path::new("/tmp/safe/../../etc/shadow")),
            Err(MantleCasTransferError::PathTraversalDisallowed { .. })
        ));
        assert!(matches!(
            validate_local_path(Path::new("--export")),
            Err(MantleCasTransferError::InvalidLocalPath { .. })
        ));

        // Store names
        for bad_name in [
            "",
            ".",
            "..",
            ".hidden",
            "-leading-dash",
            "foo/bar",
            "foo bar",
            "bad$name",
        ] {
            assert!(matches!(
                validate_store_name(bad_name),
                Err(MantleCasTransferError::InvalidStoreName { .. })
            ));
        }
        assert!(validate_store_name("my-source_1.2.3+rev=a?b").is_ok());
    }

    #[test]
    fn builds_exact_argv_for_push_pull_and_add_path() -> Result<(), MantleCasTransferError> {
        let eid = sample_valid_ed25519_hex(0x22);
        let peer = DirectLanIrohPeer::parse(&format!("iroh://{eid}@192.168.1.252:7781"))?;
        let store_path = sample_store_path("/nix/store", "aspen-gen");

        let push_args = mantle_cas_push_store_argv(&MantleCasPushStoreRequest {
            peer: peer.clone(),
            store_paths: vec![store_path.clone()],
            store: MantleCasStoreOptions {
                store_dir: Some(PathBuf::from("/nix/store")),
                state_dir: Some(PathBuf::from("/var/lib/mantle")),
                store_prefix: None,
                nix_compat: true,
            },
            trust_unsigned: false,
        })?;
        assert_eq!(
            push_args,
            vec![
                OsString::from("--json"),
                OsString::from("--store"),
                OsString::from("/nix/store"),
                OsString::from("--state-dir"),
                OsString::from("/var/lib/mantle"),
                OsString::from("--nix-compat"),
                OsString::from("rust-cache"),
                OsString::from("cas-push-store"),
                OsString::from("--to"),
                OsString::from(format!("iroh://{eid}@192.168.1.252:7781")),
                OsString::from(store_path),
            ]
        );

        let object = sample_blake3_hex('a');
        let pull_args = mantle_cas_pull_store_argv(&MantleCasPullStoreRequest {
            peer,
            object_blake3: object.clone(),
            store: MantleCasStoreOptions {
                store_dir: None,
                state_dir: Some(PathBuf::from("/var/lib/mantle")),
                store_prefix: None,
                nix_compat: true,
            },
            trusted_public_keys: vec!["onix-1:QUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUE=".into()],
            trust_unsigned: false,
            no_materialize: true,
        })?;
        assert_eq!(
            pull_args,
            vec![
                OsString::from("--json"),
                OsString::from("--state-dir"),
                OsString::from("/var/lib/mantle"),
                OsString::from("--nix-compat"),
                OsString::from("rust-cache"),
                OsString::from("cas-pull-store"),
                OsString::from("--from"),
                OsString::from(format!("iroh://{eid}@192.168.1.252:7781")),
                OsString::from("--object"),
                OsString::from(object),
                OsString::from("--trusted-public-keys"),
                OsString::from("onix-1:QUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUE="),
                OsString::from("--no-materialize"),
            ]
        );

        let add_args = mantle_store_add_path_argv(&MantleStoreAddPathRequest {
            name: "radicle-source".to_owned(),
            source_path: PathBuf::from("/srv/checkout"),
            export: true,
            store: MantleCasStoreOptions {
                store_dir: Some(PathBuf::from("/nix/store")),
                state_dir: None,
                store_prefix: None,
                nix_compat: true,
            },
        })?;
        assert_eq!(
            add_args,
            vec![
                OsString::from("--store"),
                OsString::from("/nix/store"),
                OsString::from("--nix-compat"),
                OsString::from("store"),
                OsString::from("add-path"),
                OsString::from("--name"),
                OsString::from("radicle-source"),
                OsString::from("--export"),
                OsString::from("/srv/checkout"),
                OsString::from("--json"),
            ]
        );
        Ok(())
    }

    #[test]
    fn parses_structured_outputs_and_rejects_tampered_payloads()
    -> Result<(), MantleCasTransferError> {
        let eid = sample_valid_ed25519_hex(0x33);
        let peer = DirectLanIrohPeer::parse(&format!("iroh://{eid}@10.10.0.5:7781"))?;
        let root = sample_store_path("/nix/store", "system-gen");
        let object = sample_blake3_hex('b');

        // Valid push output
        let push_json = serde_json::json!({
            "status": "pushed",
            "object": object,
            "bytes": 4096,
            "exported_paths": 1,
            "peer": peer.to_uri(),
            "roots": [root],
        })
        .to_string();
        let parsed_push = parse_mantle_cas_push_store_output(
            push_json.as_bytes(),
            &peer,
            NIX_COMPAT_STORE_PREFIX,
        )?;
        assert_eq!(parsed_push.status, "pushed");
        assert_eq!(parsed_push.object, object);
        assert_eq!(parsed_push.exported_paths, 1);

        // Push with unknown field rejected
        let push_unknown = serde_json::json!({
            "status": "pushed",
            "object": object,
            "bytes": 4096,
            "exported_paths": 1,
            "peer": peer.to_uri(),
            "roots": [root],
            "unexpected": true,
        })
        .to_string();
        assert!(matches!(
            parse_mantle_cas_push_store_output(
                push_unknown.as_bytes(),
                &peer,
                NIX_COMPAT_STORE_PREFIX
            ),
            Err(MantleCasTransferError::InvalidJsonOutput { .. })
        ));

        // Push with CGNAT reported peer rejected
        let push_cgnat = serde_json::json!({
            "status": "pushed",
            "object": object,
            "bytes": 4096,
            "exported_paths": 1,
            "peer": format!("iroh://{eid}@100.100.103.95:7781"),
            "roots": [root],
        })
        .to_string();
        assert!(matches!(
            parse_mantle_cas_push_store_output(
                push_cgnat.as_bytes(),
                &peer,
                NIX_COMPAT_STORE_PREFIX
            ),
            Err(MantleCasTransferError::TailscaleCgnatDisallowed { .. })
        ));

        // Valid pull output
        let pull_json = serde_json::json!({
            "status": "pulled",
            "object": object,
            "bytes": 4096,
            "imported": 1,
            "skipped_present": 0,
            "paths": [root],
        })
        .to_string();
        let parsed_pull = parse_mantle_cas_pull_store_output(
            pull_json.as_bytes(),
            &object,
            NIX_COMPAT_STORE_PREFIX,
        )?;
        assert_eq!(parsed_pull.imported, 1);

        // Pull with mismatched object hash rejected
        let wrong_object = sample_blake3_hex('c');
        assert!(matches!(
            parse_mantle_cas_pull_store_output(
                pull_json.as_bytes(),
                &wrong_object,
                NIX_COMPAT_STORE_PREFIX
            ),
            Err(MantleCasTransferError::OutputMismatch { .. })
        ));

        // Valid add-path output
        let add_path = sample_store_path("/nix/store", "radicle-source");
        let add_json = serde_json::json!({
            "store_path": add_path,
            "nar_hash": sample_sri_sha256(),
            "nar_size": 128,
            "blake3": sample_blake3_hex('d'),
            "ca": sample_ca(),
        })
        .to_string();
        let parsed_add = parse_mantle_store_add_path_output(
            add_json.as_bytes(),
            "radicle-source",
            NIX_COMPAT_STORE_PREFIX,
        )?;
        assert_eq!(parsed_add.store_path, add_path);
        assert_eq!(parsed_add.nar_size, 128);

        // add-path with mismatched expected name rejected
        assert!(matches!(
            parse_mantle_store_add_path_output(
                add_json.as_bytes(),
                "different-name",
                NIX_COMPAT_STORE_PREFIX
            ),
            Err(MantleCasTransferError::OutputMismatch { .. })
        ));

        // add-path with invalid CA prefix rejected
        let bad_ca_json = serde_json::json!({
            "store_path": add_path,
            "nar_hash": sample_sri_sha256(),
            "nar_size": 128,
            "blake3": sample_blake3_hex('d'),
            "ca": "text:sha256:0mdqa9w1p6cmli6976v4wi0sw9r4p5prkj7lzfd1877wk11c9c73",
        })
        .to_string();
        assert!(matches!(
            parse_mantle_store_add_path_output(
                bad_ca_json.as_bytes(),
                "radicle-source",
                NIX_COMPAT_STORE_PREFIX
            ),
            Err(MantleCasTransferError::InvalidOutputField { field: "ca", .. })
        ));
        Ok(())
    }

    #[test]
    fn executes_push_pull_and_add_path_through_bounded_runtime()
    -> Result<(), MantleCasTransferError> {
        let eid = sample_valid_ed25519_hex(0x55);
        let peer = DirectLanIrohPeer::parse(&format!("iroh://{eid}@192.168.1.50:7781"))?;
        let root = sample_store_path("/mantle/store", "closure-root");
        let object = sample_blake3_hex('e');
        let mantle_bin = Path::new("/run/current-system/sw/bin/mantle");
        let cwd = Path::new("/tmp");

        let push_stdout = serde_json::json!({
            "status": "pushed",
            "object": object,
            "bytes": 2048,
            "exported_paths": 2,
            "peer": peer.to_uri(),
            "roots": [root],
        })
        .to_string();
        let mut push_rt = StubMantleRuntime::returning_stdout(push_stdout);
        let push_summary = mantle_cas_push_store(
            &mut push_rt,
            mantle_bin,
            cwd,
            sample_limits(),
            &MantleCasPushStoreRequest {
                peer: peer.clone(),
                store_paths: vec![root.clone()],
                store: MantleCasStoreOptions::default(),
                trust_unsigned: false,
            },
        )?;
        assert_eq!(push_summary.exported_paths, 2);
        assert_eq!(push_rt.seen.len(), 1);

        let pull_stdout = serde_json::json!({
            "status": "pulled",
            "object": object,
            "bytes": 2048,
            "imported": 0,
            "skipped_present": 2,
            "paths": [root],
        })
        .to_string();
        let mut pull_rt = StubMantleRuntime::returning_stdout(pull_stdout);
        let pull_summary = mantle_cas_pull_store(
            &mut pull_rt,
            mantle_bin,
            cwd,
            sample_limits(),
            &MantleCasPullStoreRequest {
                peer,
                object_blake3: object,
                store: MantleCasStoreOptions::default(),
                trusted_public_keys: Vec::new(),
                trust_unsigned: false,
                no_materialize: false,
            },
        )?;
        assert_eq!(pull_summary.skipped_present, 2);

        let add_path = sample_store_path("/mantle/store", "bundle-src");
        let add_stdout = serde_json::json!({
            "store_path": add_path,
            "nar_hash": sample_sri_sha256(),
            "nar_size": 512,
            "blake3": sample_blake3_hex('f'),
            "ca": sample_ca(),
        })
        .to_string();
        let mut add_rt = StubMantleRuntime::returning_stdout(add_stdout);
        let add_summary = mantle_store_add_path(
            &mut add_rt,
            mantle_bin,
            cwd,
            sample_limits(),
            &MantleStoreAddPathRequest {
                name: "bundle-src".to_owned(),
                source_path: PathBuf::from("/tmp/src-tree"),
                export: false,
                store: MantleCasStoreOptions::default(),
            },
        )?;
        assert_eq!(add_summary.store_path, add_path);

        // Non-zero exit and timeout fail closed
        let mut fail_rt = StubMantleRuntime::returning_output(MantleProcessOutput::Exited {
            process_status: Some(1),
            stdout: Vec::new(),
            stderr: b"connection refused".to_vec(),
        });
        assert!(matches!(
            mantle_store_add_path(
                &mut fail_rt,
                mantle_bin,
                cwd,
                sample_limits(),
                &MantleStoreAddPathRequest {
                    name: "bundle-src".to_owned(),
                    source_path: PathBuf::from("/tmp/src-tree"),
                    export: false,
                    store: MantleCasStoreOptions::default(),
                },
            ),
            Err(MantleCasTransferError::ProcessFailed { .. })
        ));

        let mut timeout_rt = StubMantleRuntime::returning_output(MantleProcessOutput::TimedOut);
        assert!(matches!(
            mantle_store_add_path(
                &mut timeout_rt,
                mantle_bin,
                cwd,
                sample_limits(),
                &MantleStoreAddPathRequest {
                    name: "bundle-src".to_owned(),
                    source_path: PathBuf::from("/tmp/src-tree"),
                    export: false,
                    store: MantleCasStoreOptions::default(),
                },
            ),
            Err(MantleCasTransferError::ProcessFailed { .. })
        ));
        Ok(())
    }

    #[test]
    fn direct_lan_peer_serde_enforces_validation_and_blocks_bypass()
    -> Result<(), MantleCasTransferError> {
        let eid = sample_valid_ed25519_hex(0x77);
        let valid_uri = format!("iroh://{eid}@192.168.1.52:7781");
        let peer = DirectLanIrohPeer::parse(&valid_uri)?;
        let encoded = serde_json::to_string(&peer).map_err(|err| {
            MantleCasTransferError::InvalidJsonOutput {
                context: "test",
                detail: err.to_string(),
            }
        })?;
        assert_eq!(encoded, format!("\"{valid_uri}\""));
        let decoded: DirectLanIrohPeer = serde_json::from_str(&encoded).map_err(|err| {
            MantleCasTransferError::InvalidJsonOutput {
                context: "test",
                detail: err.to_string(),
            }
        })?;
        assert_eq!(decoded, peer);

        // Negative serde deserialization tests: CGNAT, port 0, DNS hostname, and raw struct bypass.
        for bad_json in [
            format!("\"iroh://{eid}@100.64.0.1:7781\""),
            format!("\"iroh://{eid}@192.168.1.52:0\""),
            format!("\"iroh://{eid}@aspen1.ts.net:7781\""),
            "\"iroh://zz@192.168.1.52:7781\"".to_owned(),
            "{\"endpoint_id\":\"zz\",\"ip\":\"100.64.0.1\",\"port\":0}".to_owned(),
        ] {
            let result = serde_json::from_str::<DirectLanIrohPeer>(&bad_json);
            assert!(
                result.is_err(),
                "serde deserialization must reject {bad_json}"
            );
        }
        Ok(())
    }

    #[test]
    fn parses_exact_track1_mantle_store_add_path_cli_json_fixture()
    -> Result<(), MantleCasTransferError> {
        // Exact 5-field CLI JSON contract emitted by Track 1 (`tests/store_ingest_cli.rs`)
        // for `greeting.txt` containing `hello world\n`.
        let track1_json = serde_json::json!({
            "store_path": "/nix/store/ajvyxdq3j8gyqvbn9iqffijwi7w9hjfb-greeting.txt",
            "nar_hash": "sha256-NMo6xjCU0dV1H3QRAWkqePle7fEHRLCIEp/DJN/Q9gM=",
            "nar_size": 128,
            "blake3": "d74981efa70a0c880b8d8c1985d075dbcbf679b99a5f9914e5aaf96b831a9e24",
            "ca": "fixed:r:sha256:0mdqa9w1p6cmli6976v4wi0sw9r4p5prkj7lzfd1877wk11c9c73",
        })
        .to_string();

        let parsed = parse_mantle_store_add_path_output(
            track1_json.as_bytes(),
            "greeting.txt",
            NIX_COMPAT_STORE_PREFIX,
        )?;
        assert_eq!(
            parsed.store_path,
            "/nix/store/ajvyxdq3j8gyqvbn9iqffijwi7w9hjfb-greeting.txt"
        );
        assert_eq!(
            parsed.nar_hash,
            "sha256-NMo6xjCU0dV1H3QRAWkqePle7fEHRLCIEp/DJN/Q9gM="
        );
        assert_eq!(parsed.nar_size, 128);
        assert_eq!(
            parsed.blake3,
            "d74981efa70a0c880b8d8c1985d075dbcbf679b99a5f9914e5aaf96b831a9e24"
        );
        Ok(())
    }

    #[test]
    fn cas_pull_store_rejects_contradictory_trust_unsigned_and_trusted_keys()
    -> Result<(), MantleCasTransferError> {
        let eid = sample_valid_ed25519_hex(0x88);
        let peer = DirectLanIrohPeer::parse(&format!("iroh://{eid}@192.168.1.252:7781"))?;
        let res = mantle_cas_pull_store_argv(&MantleCasPullStoreRequest {
            peer,
            object_blake3: sample_blake3_hex('a'),
            store: MantleCasStoreOptions::default(),
            trusted_public_keys: vec!["onix-1:QUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUE=".into()],
            trust_unsigned: true,
            no_materialize: false,
        });
        assert_eq!(res, Err(MantleCasTransferError::ConflictingTrustOptions));
        Ok(())
    }
}
