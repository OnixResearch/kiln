//! Canonical `onix.iroh-fleet.v1` fleet manifest contract, peer endpoint
//! selector, and fail-closed Ed25519 public key parsing.

use alloc::borrow::ToOwned;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

use ed25519_dalek::VerifyingKey;
use serde::{Deserialize, Serialize};

use crate::disk_headroom::DEFAULT_MIN_FREE_BYTES;
use crate::hex::decode_hex_32_lower;

/// Canonical default host path for the Iroh fleet configuration manifest.
pub const DEFAULT_IROH_FLEET_MANIFEST_PATH: &str = "/etc/kiln/iroh-fleet.json";
/// Expected schema version inside `/etc/kiln/iroh-fleet.json`.
pub const IROH_FLEET_MANIFEST_SCHEMA: &str = "onix.iroh-fleet.v1";
/// Maximum admitted byte size of a serialized `onix.iroh-fleet.v1` JSON manifest (256 KiB).
pub const MAX_FLEET_MANIFEST_BYTES: u64 = 256 * 1024;
/// Maximum number of peers admitted in one fleet manifest.
pub const MAX_FLEET_PEERS: u64 = 256;
/// Maximum number of ALPN registry entries admitted in one fleet manifest.
pub const MAX_FLEET_ALPNS: u64 = 64;
/// Maximum byte length of a hostname identifier.
pub const MAX_HOST_NAME_BYTES: u64 = 128;
/// Maximum number of named service endpoints per peer record.
pub const MAX_PEER_ENDPOINTS: u64 = 32;
/// Maximum number of trusted authority keys admitted in one fleet manifest.
pub const MAX_TRUSTED_AUTHORITY_KEYS: u64 = 256;

const MAX_FLEET_MANIFEST_BYTES_USIZE: usize = 256 * 1024;
const MAX_FLEET_PEERS_USIZE: usize = 256;
const MAX_FLEET_ALPNS_USIZE: usize = 64;
const MAX_HOST_NAME_BYTES_USIZE: usize = 128;
const MAX_PEER_ENDPOINTS_USIZE: usize = 32;
const MAX_TRUSTED_AUTHORITY_KEYS_USIZE: usize = 256;

/// Selector for resolving a specific peer identity or named service endpoint
/// from a [`FleetPeerRecord`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FleetEndpointSelector {
    /// Primary Kiln Ed25519 `EndpointId` (`endpoint_id` / `kiln_endpoint_id`).
    Kiln,
    /// Dedicated Mantle CAS / store-blobs Ed25519 `EndpointId` (`mantle_endpoint_id`).
    Mantle,
    /// Named `endpoints["kiln_rpc"]` URI.
    KilnRpc,
    /// Named `endpoints["kiln_raft"]` address.
    KilnRaft,
    /// Named `endpoints["mantle_cas"]` URI.
    MantleCas,
    /// Named `endpoints["vault"]` URI.
    Vault,
    /// Named `endpoints["fleet_state"]` URI.
    FleetState,
    /// Named `endpoints["store_blobs"]` URI.
    StoreBlobs,
    /// Named `endpoints["eval_cache"]` URI.
    EvalCache,
    /// Named `endpoints["verify"]` URI.
    Verify,
}

impl FleetEndpointSelector {
    /// Returns the `endpoints` map key for URI-backed selectors, or `None` for
    /// raw Ed25519 identity selectors (`Kiln`, `Mantle`).
    #[must_use]
    pub const fn endpoint_map_key(self) -> Option<&'static str> {
        match self {
            Self::Kiln | Self::Mantle => None,
            Self::KilnRpc => Some("kiln_rpc"),
            Self::KilnRaft => Some("kiln_raft"),
            Self::MantleCas => Some("mantle_cas"),
            Self::Vault => Some("vault"),
            Self::FleetState => Some("fleet_state"),
            Self::StoreBlobs => Some("store_blobs"),
            Self::EvalCache => Some("eval_cache"),
            Self::Verify => Some("verify"),
        }
    }

    /// Canonical snake_case label for diagnostics and logs.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Kiln => "kiln",
            Self::Mantle => "mantle",
            Self::KilnRpc => "kiln_rpc",
            Self::KilnRaft => "kiln_raft",
            Self::MantleCas => "mantle_cas",
            Self::Vault => "vault",
            Self::FleetState => "fleet_state",
            Self::StoreBlobs => "store_blobs",
            Self::EvalCache => "eval_cache",
            Self::Verify => "verify",
        }
    }
}

impl fmt::Display for FleetEndpointSelector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Fail-closed error type for `onix.iroh-fleet.v1` parsing, validation, and
/// endpoint selection.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FleetManifestError {
    InputTooLarge {
        len: Option<u64>,
        max: u64,
    },
    InvalidJson {
        detail: String,
    },
    InvalidSchema {
        expected: String,
        actual: String,
    },
    InvalidHostName {
        field: String,
    },
    InvalidEndpointId {
        field: String,
    },
    MismatchedEndpointId {
        host: String,
    },
    MissingEndpointId {
        host: String,
    },
    DuplicatePeerHost {
        host: String,
    },
    DuplicatePeerEndpointId {
        endpoint_id: String,
    },
    TooManyPeers {
        count: Option<u64>,
        max: u64,
    },
    TooManyAlpns {
        count: Option<u64>,
        max: u64,
    },
    TooManyAuthorityKeys {
        count: Option<u64>,
        max: u64,
    },
    TooManyPeerEndpoints {
        host: String,
        count: Option<u64>,
        max: u64,
    },
    InvalidAlpnEntry {
        index: u64,
        reason: String,
    },
    InvalidEndpointEntry {
        host: String,
        key: String,
    },
    SelfEndpointUnresolved {
        host: String,
    },
    SelfEndpointMismatch {
        host: String,
    },
    NoTrustedAuthorityKeys,
    PeerNotFound {
        host: String,
    },
    EndpointNotFound {
        host: String,
        selector: FleetEndpointSelector,
    },
}

impl fmt::Display for FleetManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InputTooLarge {
                len: Some(len),
                max,
            } => {
                write!(f, "fleet manifest length {len} exceeds maximum {max} bytes")
            }
            Self::InputTooLarge { len: None, max } => {
                write!(f, "fleet manifest length exceeds maximum {max} bytes")
            }
            Self::InvalidJson { detail } => {
                write!(f, "invalid JSON in fleet manifest: {detail}")
            }
            Self::InvalidSchema { expected, actual } => {
                write!(f, "schema '{actual}' does not match expected '{expected}'")
            }
            Self::InvalidHostName { field } => write!(
                f,
                "field '{field}' is empty, oversized, or contains disallowed characters"
            ),
            Self::InvalidEndpointId { field } => write!(
                f,
                "field '{field}' must be a canonical lowercase 64-hex Ed25519 EndpointId"
            ),
            Self::MismatchedEndpointId { host } => write!(
                f,
                "peer '{host}' has mismatched endpoint_id and kiln_endpoint_id"
            ),
            Self::MissingEndpointId { host } => {
                write!(
                    f,
                    "peer '{host}' must specify endpoint_id or kiln_endpoint_id"
                )
            }
            Self::DuplicatePeerHost { host } => write!(f, "duplicate peer host '{host}'"),
            Self::DuplicatePeerEndpointId { endpoint_id } => {
                write!(f, "duplicate peer endpoint_id '{endpoint_id}'")
            }
            Self::TooManyPeers {
                count: Some(count),
                max,
            } => {
                write!(f, "peer count {count} exceeds maximum {max}")
            }
            Self::TooManyPeers { count: None, max } => {
                write!(f, "peer count exceeds maximum {max}")
            }
            Self::TooManyAlpns {
                count: Some(count),
                max,
            } => {
                write!(f, "alpn count {count} exceeds maximum {max}")
            }
            Self::TooManyAlpns { count: None, max } => {
                write!(f, "alpn count exceeds maximum {max}")
            }
            Self::TooManyAuthorityKeys {
                count: Some(count),
                max,
            } => {
                write!(
                    f,
                    "trusted_authority_keys count {count} exceeds maximum {max}"
                )
            }
            Self::TooManyAuthorityKeys { count: None, max } => {
                write!(f, "trusted_authority_keys count exceeds maximum {max}")
            }
            Self::TooManyPeerEndpoints {
                host,
                count: Some(count),
                max,
            } => write!(
                f,
                "peer '{host}' endpoints count {count} exceeds maximum {max}"
            ),
            Self::TooManyPeerEndpoints {
                host,
                count: None,
                max,
            } => write!(f, "peer '{host}' endpoints count exceeds maximum {max}"),
            Self::InvalidAlpnEntry { index, reason } => {
                write!(f, "invalid alpn entry at index {index}: {reason}")
            }
            Self::InvalidEndpointEntry { host, key } => {
                write!(
                    f,
                    "peer '{host}' has invalid or control-character endpoint entry '{key}'"
                )
            }
            Self::SelfEndpointUnresolved { host } => write!(
                f,
                "cannot resolve self endpoint_id: neither self_endpoint_id nor a peer entry matching host '{host}' is present"
            ),
            Self::SelfEndpointMismatch { host } => write!(
                f,
                "self_endpoint_id does not match peer entry for host '{host}'"
            ),
            Self::NoTrustedAuthorityKeys => {
                write!(f, "no trusted authority keys configured")
            }
            Self::PeerNotFound { host } => write!(f, "peer host '{host}' not found in manifest"),
            Self::EndpointNotFound { host, selector } => {
                write!(f, "peer '{host}' does not expose endpoint '{selector}'")
            }
        }
    }
}

impl core::error::Error for FleetManifestError {}

/// Validate and parse a canonical lowercase 64-hex Ed25519 public key / Iroh `EndpointId`.
///
/// Enforces canonical lowercase hex and validates that the 32 bytes decode to a
/// valid compressed Edwards25519 curve point.
///
/// # Errors
/// Returns [`FleetManifestError::InvalidEndpointId`] if malformed or invalid.
pub fn parse_ed25519_public_key_hex(
    hex_str: &str,
    field: &str,
) -> Result<VerifyingKey, FleetManifestError> {
    let Some(bytes) = decode_hex_32_lower(hex_str) else {
        return Err(FleetManifestError::InvalidEndpointId {
            field: field.to_owned(),
        });
    };
    VerifyingKey::from_bytes(&bytes).map_err(|_| FleetManifestError::InvalidEndpointId {
        field: field.to_owned(),
    })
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

/// One fleet peer record inside `/etc/kiln/iroh-fleet.json` (`onix.iroh-fleet.v1`).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FleetPeerRecord {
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
    /// Forward-compatible optional HTTP CAS port (e.g., `5000` on `aspen1`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_cas_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault_alpn: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoints: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub rollout_wave: u32,
}

impl FleetPeerRecord {
    /// Resolve this peer's primary Kiln Ed25519 `EndpointId` fail-closed.
    ///
    /// If both `endpoint_id` and `kiln_endpoint_id` are set, they must match.
    ///
    /// # Errors
    /// Returns [`FleetManifestError`] if missing, mismatched, or not a valid Ed25519 key.
    pub fn effective_endpoint_id(&self) -> Result<&str, FleetManifestError> {
        let resolved = match (&self.endpoint_id, &self.kiln_endpoint_id) {
            (Some(a), Some(b)) => {
                if a != b {
                    return Err(FleetManifestError::MismatchedEndpointId {
                        host: self.host.clone(),
                    });
                }
                a.as_str()
            }
            (Some(a), None) => a.as_str(),
            (None, Some(b)) => b.as_str(),
            (None, None) => {
                return Err(FleetManifestError::MissingEndpointId {
                    host: self.host.clone(),
                });
            }
        };
        let _verified = parse_ed25519_public_key_hex(resolved, "peer.endpoint_id")?;
        Ok(resolved)
    }

    /// Resolve a specific identity or named service endpoint fail-closed.
    ///
    /// # Errors
    /// Returns [`FleetManifestError`] if the requested endpoint is absent or invalid.
    pub fn select_endpoint(
        &self,
        selector: FleetEndpointSelector,
    ) -> Result<&str, FleetManifestError> {
        match selector {
            FleetEndpointSelector::Kiln => self.effective_endpoint_id(),
            FleetEndpointSelector::Mantle => {
                let Some(mantle_id) = self.mantle_endpoint_id.as_deref() else {
                    return Err(FleetManifestError::EndpointNotFound {
                        host: self.host.clone(),
                        selector,
                    });
                };
                let _verified = parse_ed25519_public_key_hex(mantle_id, "peer.mantle_endpoint_id")?;
                Ok(mantle_id)
            }
            other => {
                let Some(map_key) = other.endpoint_map_key() else {
                    return Err(FleetManifestError::EndpointNotFound {
                        host: self.host.clone(),
                        selector,
                    });
                };
                let Some(value) = self.endpoints.as_ref().and_then(|map| map.get(map_key)) else {
                    return Err(FleetManifestError::EndpointNotFound {
                        host: self.host.clone(),
                        selector,
                    });
                };
                if value.is_empty() || value.bytes().any(|b| b.is_ascii_control()) {
                    return Err(FleetManifestError::InvalidEndpointEntry {
                        host: self.host.clone(),
                        key: map_key.to_owned(),
                    });
                }
                Ok(value.as_str())
            }
        }
    }
}

/// Host-local fleet membership and registry configuration (`/etc/kiln/iroh-fleet.json`).
///
/// Natively accepts the real `onix.iroh-fleet.v1` JSON emitted by
/// `onixos/services/iroh-fleet.ncl` (tolerating forward-compatible unknown fields)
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
    pub peers: Vec<FleetPeerRecord>,
}

const fn default_min_free_bytes() -> u64 {
    DEFAULT_MIN_FREE_BYTES
}

impl IrohFleetConfig {
    /// Look up a peer record by canonical hostname.
    #[must_use]
    pub fn peer_by_host(&self, host: &str) -> Option<&FleetPeerRecord> {
        self.peers.iter().find(|peer| peer.host == host)
    }

    /// Resolve a named endpoint for `host` fail-closed.
    ///
    /// # Errors
    /// Returns [`FleetManifestError`] if the peer or selected endpoint is missing or invalid.
    pub fn select_peer_endpoint(
        &self,
        host: &str,
        selector: FleetEndpointSelector,
    ) -> Result<&str, FleetManifestError> {
        let Some(peer) = self.peer_by_host(host) else {
            return Err(FleetManifestError::PeerNotFound {
                host: host.to_owned(),
            });
        };
        peer.select_endpoint(selector)
    }

    /// Resolve this host's canonical 64-hex Ed25519 `EndpointId`.
    ///
    /// Uses explicit `self_endpoint_id` when present (checking consistency with any
    /// peer matching `self.host`), otherwise resolves from the peer in `peers` whose
    /// `host == self.host`.
    ///
    /// # Errors
    /// Returns [`FleetManifestError`] if unresolved, mismatched, or invalid.
    pub fn resolve_self_endpoint_id(&self) -> Result<String, FleetManifestError> {
        let peer_match = self
            .peer_by_host(&self.host)
            .map(FleetPeerRecord::effective_endpoint_id)
            .transpose()?;

        match (&self.self_endpoint_id, peer_match) {
            (Some(explicit), Some(from_peer)) => {
                let _verified = parse_ed25519_public_key_hex(explicit, "self_endpoint_id")?;
                if explicit != from_peer {
                    return Err(FleetManifestError::SelfEndpointMismatch {
                        host: self.host.clone(),
                    });
                }
                Ok(explicit.clone())
            }
            (Some(explicit), None) => {
                let _verified = parse_ed25519_public_key_hex(explicit, "self_endpoint_id")?;
                Ok(explicit.clone())
            }
            (None, Some(from_peer)) => Ok(from_peer.to_owned()),
            (None, None) => Err(FleetManifestError::SelfEndpointUnresolved {
                host: self.host.clone(),
            }),
        }
    }

    /// Return the deduplicated trusted authority key set combining config keys and
    /// any caller-supplied keys.
    ///
    /// # Errors
    /// Returns [`FleetManifestError`] if any key is invalid, the total exceeds the
    /// bound, or the combined authority set is empty.
    pub fn resolved_authority_set(
        &self,
        extra_authority_keys: &[String],
    ) -> Result<BTreeSet<String>, FleetManifestError> {
        let total = self
            .trusted_authority_keys
            .len()
            .saturating_add(extra_authority_keys.len());
        if total > MAX_TRUSTED_AUTHORITY_KEYS_USIZE {
            return Err(FleetManifestError::TooManyAuthorityKeys {
                count: checked_usize_to_u64(total),
                max: MAX_TRUSTED_AUTHORITY_KEYS,
            });
        }
        let mut keys = BTreeSet::new();
        for key in self
            .trusted_authority_keys
            .iter()
            .chain(extra_authority_keys.iter())
        {
            let _verified = parse_ed25519_public_key_hex(key, "trusted_authority_keys")?;
            if keys.len() < MAX_TRUSTED_AUTHORITY_KEYS_USIZE {
                let _inserted = keys.insert(key.clone());
            }
        }
        if keys.is_empty() {
            return Err(FleetManifestError::NoTrustedAuthorityKeys);
        }
        Ok(keys)
    }

    /// Fail-closed validation of schema, host identity, ALPN bounds, authority keys,
    /// peer uniqueness, endpoint entries, and self endpoint resolution.
    ///
    /// # Errors
    /// Returns [`FleetManifestError`] on any invalid or oversized field.
    pub fn validate(&self) -> Result<(), FleetManifestError> {
        if self.schema != IROH_FLEET_MANIFEST_SCHEMA {
            return Err(FleetManifestError::InvalidSchema {
                expected: IROH_FLEET_MANIFEST_SCHEMA.to_owned(),
                actual: self.schema.clone(),
            });
        }
        validate_host_identifier(&self.host, "host")?;
        if self.alpns.len() > MAX_FLEET_ALPNS_USIZE {
            return Err(FleetManifestError::TooManyAlpns {
                count: checked_usize_to_u64(self.alpns.len()),
                max: MAX_FLEET_ALPNS,
            });
        }
        for (idx, entry) in self.alpns.iter().enumerate() {
            validate_alpn_entry(idx, entry)?;
        }
        if self.trusted_authority_keys.len() > MAX_TRUSTED_AUTHORITY_KEYS_USIZE {
            return Err(FleetManifestError::TooManyAuthorityKeys {
                count: checked_usize_to_u64(self.trusted_authority_keys.len()),
                max: MAX_TRUSTED_AUTHORITY_KEYS,
            });
        }
        for key in &self.trusted_authority_keys {
            let _verified = parse_ed25519_public_key_hex(key, "trusted_authority_keys")?;
        }
        if self.peers.len() > MAX_FLEET_PEERS_USIZE {
            return Err(FleetManifestError::TooManyPeers {
                count: checked_usize_to_u64(self.peers.len()),
                max: MAX_FLEET_PEERS,
            });
        }

        let mut seen_endpoints: BTreeSet<&str> = BTreeSet::new();
        let mut seen_hosts: BTreeSet<&str> = BTreeSet::new();
        for peer in &self.peers {
            validate_host_identifier(&peer.host, "peer.host")?;
            if seen_hosts.len() >= MAX_FLEET_PEERS_USIZE || !seen_hosts.insert(peer.host.as_str()) {
                return Err(FleetManifestError::DuplicatePeerHost {
                    host: peer.host.clone(),
                });
            }
            let endpoint_id = peer.effective_endpoint_id()?;
            if seen_endpoints.len() >= MAX_FLEET_PEERS_USIZE || !seen_endpoints.insert(endpoint_id)
            {
                return Err(FleetManifestError::DuplicatePeerEndpointId {
                    endpoint_id: endpoint_id.to_owned(),
                });
            }
            if let Some(mantle_id) = &peer.mantle_endpoint_id {
                let _verified = parse_ed25519_public_key_hex(mantle_id, "peer.mantle_endpoint_id")?;
            }
            if let Some(endpoints) = &peer.endpoints {
                validate_peer_endpoints(&peer.host, endpoints)?;
            }
        }

        let _self_id = self.resolve_self_endpoint_id()?;
        Ok(())
    }
}

fn validate_peer_endpoints(
    host: &str,
    endpoints: &BTreeMap<String, String>,
) -> Result<(), FleetManifestError> {
    if endpoints.len() > MAX_PEER_ENDPOINTS_USIZE {
        return Err(FleetManifestError::TooManyPeerEndpoints {
            host: host.to_owned(),
            count: checked_usize_to_u64(endpoints.len()),
            max: MAX_PEER_ENDPOINTS,
        });
    }
    for (k, v) in endpoints {
        if k.is_empty()
            || v.is_empty()
            || k.bytes().any(|b| b.is_ascii_control())
            || v.bytes().any(|b| b.is_ascii_control())
        {
            return Err(FleetManifestError::InvalidEndpointEntry {
                host: host.to_owned(),
                key: k.clone(),
            });
        }
    }
    Ok(())
}

/// Parse and validate an `onix.iroh-fleet.v1` JSON manifest string fail-closed.
///
/// # Errors
/// Returns [`FleetManifestError`] if oversized, malformed JSON, or invalid config.
pub fn parse_fleet_manifest_json(raw: &str) -> Result<IrohFleetConfig, FleetManifestError> {
    if raw.len() > MAX_FLEET_MANIFEST_BYTES_USIZE {
        return Err(FleetManifestError::InputTooLarge {
            len: checked_usize_to_u64(raw.len()),
            max: MAX_FLEET_MANIFEST_BYTES,
        });
    }
    let config: IrohFleetConfig =
        serde_json::from_str(raw).map_err(|err| FleetManifestError::InvalidJson {
            detail: err.to_string(),
        })?;
    config.validate()?;
    Ok(config)
}

fn validate_host_identifier(host: &str, field: &str) -> Result<(), FleetManifestError> {
    if host.is_empty()
        || host.len() > MAX_HOST_NAME_BYTES_USIZE
        || !host
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' | b'-' | b'.' | b'_'))
    {
        return Err(FleetManifestError::InvalidHostName {
            field: field.to_owned(),
        });
    }
    Ok(())
}

fn validate_alpn_entry(idx: usize, entry: &IrohAlpnEntry) -> Result<(), FleetManifestError> {
    let Ok(index) = u64::try_from(idx) else {
        return Err(FleetManifestError::TooManyAlpns {
            count: None,
            max: MAX_FLEET_ALPNS,
        });
    };
    if entry.alpn.is_empty() || entry.alpn.bytes().any(|b| b.is_ascii_control()) {
        return Err(FleetManifestError::InvalidAlpnEntry {
            index,
            reason: "alpn must be non-empty without control characters".to_owned(),
        });
    }
    if entry.service.is_empty() || entry.service.bytes().any(|b| b.is_ascii_control()) {
        return Err(FleetManifestError::InvalidAlpnEntry {
            index,
            reason: "service must be non-empty without control characters".to_owned(),
        });
    }
    if entry.udp_port == 0 {
        return Err(FleetManifestError::InvalidAlpnEntry {
            index,
            reason: "udp_port must be > 0".to_owned(),
        });
    }
    Ok(())
}

fn checked_usize_to_u64(value: usize) -> Option<u64> {
    u64::try_from(value).ok()
}

#[cfg(test)]
mod tests {
    use alloc::format;

    use ed25519_dalek::SigningKey;

    use super::*;
    use crate::hex::encode_hex_lower;

    fn key_hex(seed: u8) -> String {
        let sk = SigningKey::from_bytes(&[seed; 32]);
        encode_hex_lower(sk.verifying_key().as_bytes())
    }

    fn real_manifest_json(
        aspen1_kiln: &str,
        aspen1_mantle: &str,
        desktop_kiln: &str,
        desktop_mantle: &str,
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
                    "alpn": "/onix/fleet-state/1",
                    "udp_port": 9425,
                    "service": "kiln-fleet",
                    "description": "Signed fleet state sync"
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
                    "endpoint_id": desktop_kiln,
                    "kiln_endpoint_id": desktop_kiln,
                    "mantle_endpoint_id": desktop_mantle,
                    "role": "coordinator",
                    "raft_voter": true,
                    "verify_kvm": true,
                    "store_blobs_port": 9426,
                    "vault_alpn": "/onix/vault/1",
                    "endpoints": {
                        "kiln_rpc": format!("iroh://{desktop_kiln}@192.168.1.252:9421"),
                        "fleet_state": format!("iroh://{desktop_kiln}@192.168.1.252:9425"),
                        "verify": format!("iroh://{desktop_kiln}@192.168.1.252:9428")
                    }
                },
                {
                    "host": "aspen1",
                    "lan_ipv4": "192.168.1.239",
                    "endpoint_id": aspen1_kiln,
                    "kiln_endpoint_id": aspen1_kiln,
                    "mantle_endpoint_id": aspen1_mantle,
                    "role": "worker",
                    "raft_voter": true,
                    "verify_kvm": false,
                    "store_blobs_port": 9426,
                    "http_cas_port": 5000,
                    "vault_alpn": "/onix/vault/1",
                    "future_peer_hint": "ignored-safely",
                    "endpoints": {
                        "kiln_rpc": format!("iroh://{aspen1_kiln}@192.168.1.239:9421"),
                        "mantle_cas": format!("iroh://{aspen1_mantle}@192.168.1.239:7781"),
                        "store_blobs": format!("iroh://{aspen1_mantle}@192.168.1.239:9426")
                    }
                }
            ]
        })
        .to_string()
    }

    #[test]
    fn parses_real_manifest_preserves_http_cas_port_and_selects_endpoints()
    -> Result<(), FleetManifestError> {
        let a1_k = key_hex(1);
        let a1_m = key_hex(2);
        let d_k = key_hex(3);
        let d_m = key_hex(4);

        let raw = real_manifest_json(&a1_k, &a1_m, &d_k, &d_m);
        let cfg = parse_fleet_manifest_json(&raw)?;
        assert_eq!(cfg.host, "aspen1");
        assert_eq!(cfg.resolve_self_endpoint_id()?, a1_k);
        assert_eq!(cfg.min_free_bytes, DEFAULT_MIN_FREE_BYTES);

        let aspen1 = cfg.peer_by_host("aspen1");
        assert_eq!(aspen1.and_then(|p| p.http_cas_port), Some(5000));
        assert_eq!(
            cfg.select_peer_endpoint("aspen1", FleetEndpointSelector::Kiln)?,
            a1_k
        );
        assert_eq!(
            cfg.select_peer_endpoint("aspen1", FleetEndpointSelector::Mantle)?,
            a1_m
        );
        assert_eq!(
            cfg.select_peer_endpoint("aspen1", FleetEndpointSelector::StoreBlobs)?,
            format!("iroh://{a1_m}@192.168.1.239:9426")
        );
        assert_eq!(
            cfg.select_peer_endpoint("britton-desktop", FleetEndpointSelector::Verify)?,
            format!("iroh://{d_k}@192.168.1.252:9428")
        );
        assert_eq!(
            cfg.select_peer_endpoint("aspen1", FleetEndpointSelector::Verify),
            Err(FleetManifestError::EndpointNotFound {
                host: "aspen1".to_owned(),
                selector: FleetEndpointSelector::Verify,
            })
        );
        Ok(())
    }

    #[test]
    fn rejects_wrong_schema_bad_key_mismatched_ids_and_duplicates() {
        let k1 = key_hex(11);
        let k2 = key_hex(12);

        let bad_schema = serde_json::json!({
            "schema": "wrong.v0",
            "host": "aspen1",
            "self_endpoint_id": k1,
            "peers": []
        })
        .to_string();
        assert!(matches!(
            parse_fleet_manifest_json(&bad_schema),
            Err(FleetManifestError::InvalidSchema { .. })
        ));

        let mismatched = serde_json::json!({
            "schema": "onix.iroh-fleet.v1",
            "host": "aspen1",
            "peers": [{
                "host": "aspen1",
                "endpoint_id": k1,
                "kiln_endpoint_id": k2
            }]
        })
        .to_string();
        assert_eq!(
            parse_fleet_manifest_json(&mismatched),
            Err(FleetManifestError::MismatchedEndpointId {
                host: "aspen1".to_owned(),
            })
        );

        let dup_ep = serde_json::json!({
            "schema": "onix.iroh-fleet.v1",
            "host": "aspen1",
            "peers": [
                { "host": "aspen1", "endpoint_id": k1 },
                { "host": "aspen2", "endpoint_id": k1 }
            ]
        })
        .to_string();
        assert_eq!(
            parse_fleet_manifest_json(&dup_ep),
            Err(FleetManifestError::DuplicatePeerEndpointId {
                endpoint_id: k1.clone(),
            })
        );

        assert!(matches!(
            parse_ed25519_public_key_hex(&k1.to_uppercase(), "k"),
            Err(FleetManifestError::InvalidEndpointId { .. })
        ));
        assert!(matches!(
            parse_ed25519_public_key_hex("not-hex", "k"),
            Err(FleetManifestError::InvalidEndpointId { .. })
        ));
    }
}
