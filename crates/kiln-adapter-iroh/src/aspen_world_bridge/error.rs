use std::fmt;

use serde::{Deserialize, Serialize};

use super::VAULT_ALPN;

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
