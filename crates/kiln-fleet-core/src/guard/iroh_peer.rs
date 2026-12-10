//! Pure `#![no_std]` Iroh `EndpointId` peer authentication and transport policy contract.
//!
//! Defines the transport policy (`DualStack` vs `IrohOnly`), strict lowercase
//! 64-hex [`IrohEndpointId`] parsing/formatting with constant-time equality,
//! Kiln's Iroh ALPN identifiers, and the fail-closed [`evaluate_peer_auth`]
//! decision function.

use alloc::string::String;
use core::fmt;

/// Byte length of an Ed25519 / Iroh `EndpointId`.
pub const IROH_ENDPOINT_ID_BYTES: usize = 32;
/// Exact lowercase hexadecimal character length of an [`IrohEndpointId`].
pub const IROH_ENDPOINT_ID_HEX_LEN: usize = 64;
/// Canonical inbound HTTP header carrying a verified Iroh `EndpointId`.
pub const HEADER_IROH_ENDPOINT_ID: &str = "x-iroh-endpoint-id";
/// ALPN protocol identifier for Kiln Raft replication over Iroh QUIC.
pub const ALPN_KILN_RAFT_V1: &[u8] = b"/onix/kiln-raft/1";
/// ALPN protocol identifier for Kiln fleet RPC over Iroh QUIC.
pub const ALPN_KILN_RPC_V1: &[u8] = b"/onix/kiln-rpc/1";
/// ALPN protocol identifier for direct-LAN Kiln Secret Authority fetch over Iroh QUIC.
pub const ALPN_ONIX_SECRETS_V1: &[u8] = b"/onix/secrets/1";

const HEX_LOWER: &[u8; 16] = b"0123456789abcdef";

/// Transport authentication policy for inbound fleet peers.
#[derive(
    Clone, Copy, Debug, Default, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum TransportPolicy {
    /// Accept both verified Iroh `EndpointId` peers and Tailscale peers (default).
    #[default]
    DualStack,
    /// Accept only verified Iroh `EndpointId` peers (and local loopback);
    /// reject Tailscale peers fail-closed.
    IrohOnly,
}

impl TransportPolicy {
    /// Stable lowercase snake_case label for metrics and logs.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DualStack => "dual_stack",
            Self::IrohOnly => "iroh_only",
        }
    }

    /// Whether Tailscale peer authentication is permitted under this policy.
    #[must_use]
    pub const fn allows_tailscale(self) -> bool {
        match self {
            Self::DualStack => true,
            Self::IrohOnly => false,
        }
    }
}

/// Kiln Iroh QUIC ALPN protocol identifiers.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FleetAlpn {
    /// `/onix/kiln-raft/1`
    KilnRaftV1,
    /// `/onix/kiln-rpc/1`
    KilnRpcV1,
    /// `/onix/secrets/1`
    OnixSecretsV1,
}

impl FleetAlpn {
    /// Raw wire ALPN bytes.
    #[must_use]
    pub const fn as_bytes(self) -> &'static [u8] {
        match self {
            Self::KilnRaftV1 => ALPN_KILN_RAFT_V1,
            Self::KilnRpcV1 => ALPN_KILN_RPC_V1,
            Self::OnixSecretsV1 => ALPN_ONIX_SECRETS_V1,
        }
    }

    /// UTF-8 wire ALPN string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::KilnRaftV1 => "/onix/kiln-raft/1",
            Self::KilnRpcV1 => "/onix/kiln-rpc/1",
            Self::OnixSecretsV1 => "/onix/secrets/1",
        }
    }

    /// Parse exact wire ALPN bytes.
    #[must_use]
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes == ALPN_KILN_RAFT_V1 {
            Some(Self::KilnRaftV1)
        } else if bytes == ALPN_KILN_RPC_V1 {
            Some(Self::KilnRpcV1)
        } else if bytes == ALPN_ONIX_SECRETS_V1 {
            Some(Self::OnixSecretsV1)
        } else {
            None
        }
    }

    /// Parse exact UTF-8 wire ALPN string.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        Self::from_bytes(raw.as_bytes())
    }
}

/// Reason a candidate Iroh `EndpointId` hex string was rejected.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IrohEndpointIdError {
    /// Input length was not exactly 64 ASCII bytes.
    InvalidLength { found: usize },
    /// Input contained a byte outside `0..=9` and `a..=f` (uppercase is rejected).
    InvalidLowercaseHex { offset: usize },
}

impl fmt::Display for IrohEndpointIdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidLength { found } => write!(
                f,
                "iroh endpoint id must be {IROH_ENDPOINT_ID_HEX_LEN} lowercase hex chars, found {found}"
            ),
            Self::InvalidLowercaseHex { offset } => write!(
                f,
                "iroh endpoint id contains non-lowercase-hex byte at offset {offset}"
            ),
        }
    }
}

/// 32-byte Iroh `EndpointId` (Ed25519 public key) with strict lowercase 64-hex
/// encoding and constant-time equality.
#[derive(Clone, Copy, Ord, PartialOrd)]
pub struct IrohEndpointId([u8; IROH_ENDPOINT_ID_BYTES]);

impl IrohEndpointId {
    /// Construct from raw 32-byte public key material.
    #[must_use]
    pub const fn from_bytes(bytes: [u8; IROH_ENDPOINT_ID_BYTES]) -> Self {
        Self(bytes)
    }

    /// Borrow the underlying 32-byte key material.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; IROH_ENDPOINT_ID_BYTES] {
        &self.0
    }

    /// Parse a strict 64-character lowercase hexadecimal `EndpointId`.
    ///
    /// Rejects wrong lengths, whitespace, uppercase hex digits (`A..=F`), and
    /// any non-hex bytes.
    ///
    /// # Errors
    /// Returns [`IrohEndpointIdError`] on length or character violation.
    pub fn parse_hex(raw: &str) -> Result<Self, IrohEndpointIdError> {
        let bytes = raw.as_bytes();
        if bytes.len() != IROH_ENDPOINT_ID_HEX_LEN {
            return Err(IrohEndpointIdError::InvalidLength { found: bytes.len() });
        }
        let mut out = [0_u8; IROH_ENDPOINT_ID_BYTES];
        for (idx, slot) in out.iter_mut().enumerate() {
            let hi_offset = idx.saturating_mul(2);
            let lo_offset = hi_offset.saturating_add(1);
            let hi_byte = bytes
                .get(hi_offset)
                .copied()
                .ok_or(IrohEndpointIdError::InvalidLength { found: bytes.len() })?;
            let lo_byte = bytes
                .get(lo_offset)
                .copied()
                .ok_or(IrohEndpointIdError::InvalidLength { found: bytes.len() })?;
            let hi = decode_lower_hex_nibble(hi_byte)
                .ok_or(IrohEndpointIdError::InvalidLowercaseHex { offset: hi_offset })?;
            let lo = decode_lower_hex_nibble(lo_byte)
                .ok_or(IrohEndpointIdError::InvalidLowercaseHex { offset: lo_offset })?;
            *slot = (hi << 4) | lo;
        }
        Ok(Self(out))
    }

    /// Format as a 64-character lowercase hexadecimal string.
    #[must_use]
    pub fn to_hex(&self) -> String {
        let mut out = String::with_capacity(IROH_ENDPOINT_ID_HEX_LEN);
        for &byte in &self.0 {
            let hi = usize::from(byte >> 4);
            let lo = usize::from(byte & 0x0f);
            if let Some(&ch) = HEX_LOWER.get(hi) {
                out.push(char::from(ch));
            }
            if let Some(&ch) = HEX_LOWER.get(lo) {
                out.push(char::from(ch));
            }
        }
        out
    }

    /// Constant-time equality over all 32 bytes.
    #[must_use]
    pub fn ct_eq(&self, other: &Self) -> bool {
        let mut diff = 0_u8;
        for (&a, &b) in self.0.iter().zip(other.0.iter()) {
            diff |= a ^ b;
        }
        diff == 0
    }
}

impl PartialEq for IrohEndpointId {
    fn eq(&self, other: &Self) -> bool {
        self.ct_eq(other)
    }
}

impl Eq for IrohEndpointId {}

impl core::hash::Hash for IrohEndpointId {
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        self.0.hash(state);
    }
}

impl fmt::Display for IrohEndpointId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

impl fmt::Debug for IrohEndpointId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "IrohEndpointId({})", self.to_hex())
    }
}

impl serde::Serialize for IrohEndpointId {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(&self.to_hex())
    }
}

impl<'de> serde::Deserialize<'de> for IrohEndpointId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::parse_hex(&raw).map_err(serde::de::Error::custom)
    }
}

const fn decode_lower_hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte.wrapping_sub(b'0')),
        b'a'..=b'f' => Some(byte.wrapping_sub(b'a').wrapping_add(10)),
        _ => None,
    }
}

/// Allowlist binding mapping a verified [`IrohEndpointId`] to a fleet machine label.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct IrohPeerBinding {
    pub endpoint_id: IrohEndpointId,
    pub machine: String,
}

/// Peer authentication evidence extracted from an inbound connection or request.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PeerAuthInput<'a> {
    /// Iroh peer identity string (strictly parsed and matched against allowlist).
    Iroh {
        raw_endpoint_id: &'a str,
        alpn: Option<FleetAlpn>,
    },
    /// Tailscale peer resolved to a configured machine label and optional user login.
    Tailscale {
        machine: &'a str,
        user_login: Option<&'a str>,
    },
    /// Local loopback peer bound to the coordinator machine.
    Loopback { coordinator_machine: &'a str },
    /// Unauthenticated / unrecognized transport peer.
    Unknown,
}

/// Transport channel that authenticated a peer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AuthenticatedTransport {
    Iroh,
    Tailscale,
    Loopback,
}

/// Fail-closed reason an inbound peer was rejected.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PeerAuthRejection {
    MalformedIrohEndpointId(IrohEndpointIdError),
    UnknownIrohPeer,
    TailscaleDisallowedByPolicy,
    UnknownPeer,
}

impl fmt::Display for PeerAuthRejection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MalformedIrohEndpointId(err) => write!(f, "malformed iroh endpoint id: {err}"),
            Self::UnknownIrohPeer => f.write_str("iroh endpoint id is not in the peer allowlist"),
            Self::TailscaleDisallowedByPolicy => f.write_str(
                "tailscale peer authentication is disabled under iroh_only transport policy",
            ),
            Self::UnknownPeer => f.write_str("peer is neither loopback nor an allowed fleet peer"),
        }
    }
}

/// Outcome of pure peer authentication evaluation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PeerAuthDecision {
    Allow {
        machine: String,
        user_login: Option<String>,
        transport: AuthenticatedTransport,
        iroh_endpoint_id: Option<IrohEndpointId>,
    },
    Deny(PeerAuthRejection),
}

/// Pure fail-closed peer authentication evaluator.
///
/// - `PeerAuthInput::Iroh`: strictly parses `raw_endpoint_id` as 64-char
///   lowercase hex and checks `allowlist` using constant-time equality across
///   the entire allowlist.
/// - `PeerAuthInput::Tailscale`: rejected when `policy == TransportPolicy::IrohOnly`;
///   accepted in `DualStack` when `machine` is non-empty.
/// - `PeerAuthInput::Loopback`: accepted when `coordinator_machine` is non-empty.
/// - `PeerAuthInput::Unknown`: always rejected.
#[must_use]
pub fn evaluate_peer_auth(
    policy: TransportPolicy,
    allowlist: &[IrohPeerBinding],
    input: &PeerAuthInput<'_>,
) -> PeerAuthDecision {
    match input {
        PeerAuthInput::Iroh {
            raw_endpoint_id, ..
        } => {
            let endpoint_id = match IrohEndpointId::parse_hex(raw_endpoint_id) {
                Ok(id) => id,
                Err(err) => {
                    return PeerAuthDecision::Deny(PeerAuthRejection::MalformedIrohEndpointId(err));
                }
            };
            let mut matched_machine: Option<&str> = None;
            for binding in allowlist {
                if binding.endpoint_id.ct_eq(&endpoint_id) && !binding.machine.is_empty() {
                    matched_machine = Some(binding.machine.as_str());
                }
            }
            match matched_machine {
                Some(machine) => PeerAuthDecision::Allow {
                    machine: String::from(machine),
                    user_login: None,
                    transport: AuthenticatedTransport::Iroh,
                    iroh_endpoint_id: Some(endpoint_id),
                },
                None => PeerAuthDecision::Deny(PeerAuthRejection::UnknownIrohPeer),
            }
        }
        PeerAuthInput::Tailscale {
            machine,
            user_login,
        } => {
            if !policy.allows_tailscale() {
                return PeerAuthDecision::Deny(PeerAuthRejection::TailscaleDisallowedByPolicy);
            }
            if machine.is_empty() {
                return PeerAuthDecision::Deny(PeerAuthRejection::UnknownPeer);
            }
            PeerAuthDecision::Allow {
                machine: String::from(*machine),
                user_login: user_login.map(String::from),
                transport: AuthenticatedTransport::Tailscale,
                iroh_endpoint_id: None,
            }
        }
        PeerAuthInput::Loopback {
            coordinator_machine,
        } => {
            if coordinator_machine.is_empty() {
                return PeerAuthDecision::Deny(PeerAuthRejection::UnknownPeer);
            }
            PeerAuthDecision::Allow {
                machine: String::from(*coordinator_machine),
                user_login: None,
                transport: AuthenticatedTransport::Loopback,
                iroh_endpoint_id: None,
            }
        }
        PeerAuthInput::Unknown => PeerAuthDecision::Deny(PeerAuthRejection::UnknownPeer),
    }
}

#[cfg(test)]
mod tests {
    use alloc::string::{String, ToString};
    use alloc::vec;

    use super::{
        ALPN_KILN_RAFT_V1, ALPN_KILN_RPC_V1, ALPN_ONIX_SECRETS_V1, AuthenticatedTransport,
        FleetAlpn, IrohEndpointId, IrohEndpointIdError, IrohPeerBinding, PeerAuthDecision,
        PeerAuthInput, PeerAuthRejection, TransportPolicy, evaluate_peer_auth,
    };

    const SAMPLE_HEX_A: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    const SAMPLE_HEX_B: &str = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";

    #[test]
    fn endpoint_id_parses_strict_lowercase_hex_and_roundtrips() -> Result<(), IrohEndpointIdError> {
        let id = IrohEndpointId::parse_hex(SAMPLE_HEX_A)?;
        assert_eq!(id.to_hex(), SAMPLE_HEX_A);
        assert_eq!(id.to_string(), SAMPLE_HEX_A);
        assert_eq!(id.as_bytes()[0], 0x01);
        assert_eq!(id.as_bytes()[31], 0xef);
        Ok(())
    }

    #[test]
    fn endpoint_id_rejects_uppercase_wrong_length_and_non_hex() {
        let upper = SAMPLE_HEX_A.to_ascii_uppercase();
        assert_eq!(
            IrohEndpointId::parse_hex(&upper),
            Err(IrohEndpointIdError::InvalidLowercaseHex { offset: 10 })
        );
        assert_eq!(
            IrohEndpointId::parse_hex("0123"),
            Err(IrohEndpointIdError::InvalidLength { found: 4 })
        );
        let mut with_space = String::from(SAMPLE_HEX_A);
        with_space.pop();
        with_space.push(' ');
        assert_eq!(
            IrohEndpointId::parse_hex(&with_space),
            Err(IrohEndpointIdError::InvalidLowercaseHex { offset: 63 })
        );
    }

    #[test]
    fn endpoint_id_constant_time_equality() -> Result<(), IrohEndpointIdError> {
        let a1 = IrohEndpointId::parse_hex(SAMPLE_HEX_A)?;
        let a2 = IrohEndpointId::from_bytes(*a1.as_bytes());
        let b = IrohEndpointId::parse_hex(SAMPLE_HEX_B)?;
        assert!(a1.ct_eq(&a2));
        assert_eq!(a1, a2);
        assert!(!a1.ct_eq(&b));
        assert_ne!(a1, b);
        Ok(())
    }

    #[test]
    fn fleet_alpn_roundtrips_and_rejects_unknown() {
        assert_eq!(FleetAlpn::KilnRaftV1.as_bytes(), ALPN_KILN_RAFT_V1);
        assert_eq!(FleetAlpn::KilnRpcV1.as_bytes(), ALPN_KILN_RPC_V1);
        assert_eq!(FleetAlpn::OnixSecretsV1.as_bytes(), ALPN_ONIX_SECRETS_V1);
        assert_eq!(
            FleetAlpn::from_bytes(b"/onix/kiln-raft/1"),
            Some(FleetAlpn::KilnRaftV1)
        );
        assert_eq!(
            FleetAlpn::parse("/onix/kiln-rpc/1"),
            Some(FleetAlpn::KilnRpcV1)
        );
        assert_eq!(
            FleetAlpn::parse("/onix/secrets/1"),
            Some(FleetAlpn::OnixSecretsV1)
        );
        assert_eq!(FleetAlpn::parse("/onix/kiln-rpc/2"), None);
    }

    #[test]
    fn evaluate_peer_auth_enforces_allowlist_and_iroh_only_policy()
    -> Result<(), IrohEndpointIdError> {
        let allowlist = vec![IrohPeerBinding {
            endpoint_id: IrohEndpointId::parse_hex(SAMPLE_HEX_A)?,
            machine: "aspen3".to_string(),
        }];

        // Verified Iroh peer in allowlist -> allowed in both DualStack and IrohOnly.
        for policy in [TransportPolicy::DualStack, TransportPolicy::IrohOnly] {
            let decision = evaluate_peer_auth(
                policy,
                &allowlist,
                &PeerAuthInput::Iroh {
                    raw_endpoint_id: SAMPLE_HEX_A,
                    alpn: Some(FleetAlpn::KilnRpcV1),
                },
            );
            assert_eq!(
                decision,
                PeerAuthDecision::Allow {
                    machine: "aspen3".to_string(),
                    user_login: None,
                    transport: AuthenticatedTransport::Iroh,
                    iroh_endpoint_id: Some(IrohEndpointId::parse_hex(SAMPLE_HEX_A)?),
                }
            );
        }

        // Unknown Iroh peer -> fail-closed.
        assert_eq!(
            evaluate_peer_auth(
                TransportPolicy::IrohOnly,
                &allowlist,
                &PeerAuthInput::Iroh {
                    raw_endpoint_id: SAMPLE_HEX_B,
                    alpn: Some(FleetAlpn::KilnRpcV1),
                },
            ),
            PeerAuthDecision::Deny(PeerAuthRejection::UnknownIrohPeer)
        );

        // Malformed Iroh peer -> fail-closed.
        assert_eq!(
            evaluate_peer_auth(
                TransportPolicy::DualStack,
                &allowlist,
                &PeerAuthInput::Iroh {
                    raw_endpoint_id: "not-hex",
                    alpn: None,
                },
            ),
            PeerAuthDecision::Deny(PeerAuthRejection::MalformedIrohEndpointId(
                IrohEndpointIdError::InvalidLength { found: 7 }
            ))
        );

        // Tailscale peer -> allowed in DualStack, rejected in IrohOnly.
        assert_eq!(
            evaluate_peer_auth(
                TransportPolicy::DualStack,
                &allowlist,
                &PeerAuthInput::Tailscale {
                    machine: "aspen3",
                    user_login: Some("britton@example.com"),
                },
            ),
            PeerAuthDecision::Allow {
                machine: "aspen3".to_string(),
                user_login: Some("britton@example.com".to_string()),
                transport: AuthenticatedTransport::Tailscale,
                iroh_endpoint_id: None,
            }
        );
        assert_eq!(
            evaluate_peer_auth(
                TransportPolicy::IrohOnly,
                &allowlist,
                &PeerAuthInput::Tailscale {
                    machine: "aspen3",
                    user_login: Some("britton@example.com"),
                },
            ),
            PeerAuthDecision::Deny(PeerAuthRejection::TailscaleDisallowedByPolicy)
        );

        // Loopback -> allowed in both modes; Unknown -> always denied.
        assert_eq!(
            evaluate_peer_auth(
                TransportPolicy::IrohOnly,
                &allowlist,
                &PeerAuthInput::Loopback {
                    coordinator_machine: "britton-desktop",
                },
            ),
            PeerAuthDecision::Allow {
                machine: "britton-desktop".to_string(),
                user_login: None,
                transport: AuthenticatedTransport::Loopback,
                iroh_endpoint_id: None,
            }
        );
        assert_eq!(
            evaluate_peer_auth(
                TransportPolicy::DualStack,
                &allowlist,
                &PeerAuthInput::Unknown
            ),
            PeerAuthDecision::Deny(PeerAuthRejection::UnknownPeer)
        );
        Ok(())
    }

    #[test]
    fn transport_policy_serde_roundtrip() -> Result<(), serde_json::Error> {
        assert_eq!(
            serde_json::to_string(&TransportPolicy::DualStack)?,
            "\"dual_stack\""
        );
        assert_eq!(
            serde_json::to_string(&TransportPolicy::IrohOnly)?,
            "\"iroh_only\""
        );
        assert_eq!(
            serde_json::from_str::<TransportPolicy>("\"iroh_only\"")?,
            TransportPolicy::IrohOnly
        );
        Ok(())
    }
}
