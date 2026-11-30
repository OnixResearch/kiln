//! Redacted `iroh-tickets` onboarding support for `kiln-hosted`.
//!
//! Raw endpoint ticket strings contain peer addressing material and must never
//! appear in `Debug`, `Display`, or error diagnostics.

use std::fmt;

use iroh::{Endpoint, EndpointAddr, EndpointId, TransportAddr};
use iroh_tickets::{Ticket, endpoint::EndpointTicket};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use zeroize::Zeroizing;

/// Maximum accepted byte length for an encoded endpoint ticket string.
pub const MAX_TICKET_BYTES: usize = 16_384;
/// Maximum number of transport addresses permitted inside an admitted ticket.
pub const MAX_TICKET_ADDRS: usize = 16;
const MAX_RELAY_URL_BYTES: usize = 2_048;

/// Validate that all addresses inside an [`EndpointAddr`] satisfy hosted
/// transport admission rules (bounded address count and explicit HTTPS relays).
///
/// # Errors
/// Returns an error if the address count exceeds [`MAX_TICKET_ADDRS`] or if any
/// relay address violates hosted HTTPS relay constraints.
pub fn admit_endpoint_addr(addr: &EndpointAddr) -> Result<(), String> {
    if addr.addrs.len() > MAX_TICKET_ADDRS {
        return Err("endpoint ticket rejected: address bound exceeded".into());
    }
    for transport in &addr.addrs {
        if let TransportAddr::Relay(url) = transport {
            let raw = url.as_str();
            if !raw.starts_with("https://")
                || raw.contains(['@', '?', '#'])
                || raw.len() > MAX_RELAY_URL_BYTES
            {
                return Err("endpoint ticket rejected: explicit HTTPS relay required".into());
            }
        }
    }
    Ok(())
}

/// Wrapper around [`EndpointTicket`] with redacted `Debug`, `Display`, and error
/// formatting so raw ticket strings are never leaked into logs or diagnostics.
#[derive(Clone, PartialEq, Eq)]
pub struct HostedEndpointTicket {
    inner: EndpointTicket,
}

impl fmt::Debug for HostedEndpointTicket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostedEndpointTicket")
            .field(
                "endpoint_id",
                &self.inner.endpoint_addr().id.fmt_short().to_string(),
            )
            .field("addr_count", &self.inner.endpoint_addr().addrs.len())
            .field("ticket", &"[REDACTED]")
            .finish()
    }
}

impl fmt::Display for HostedEndpointTicket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "HostedEndpointTicket({}, [REDACTED])",
            self.inner.endpoint_addr().id.fmt_short()
        )
    }
}

impl HostedEndpointTicket {
    /// Build a redacted onboarding ticket from a bound local [`Endpoint`].
    ///
    /// # Errors
    /// Returns an error if the endpoint's advertised addresses violate
    /// [`admit_endpoint_addr`].
    pub fn from_endpoint(endpoint: &Endpoint) -> Result<Self, String> {
        Self::from_addr(endpoint.addr())
    }

    /// Build a redacted onboarding ticket from an [`EndpointAddr`].
    ///
    /// # Errors
    /// Returns an error if `addr` violates [`admit_endpoint_addr`].
    pub fn from_addr(addr: EndpointAddr) -> Result<Self, String> {
        admit_endpoint_addr(&addr)?;
        Ok(Self {
            inner: EndpointTicket::new(addr),
        })
    }

    /// Parse a canonical `iroh-tickets` string without echoing the raw token in
    /// any returned diagnostic.
    ///
    /// # Errors
    /// Returns a redacted error if the token is empty, oversized, malformed, or
    /// contains un-admitted relay URLs.
    pub fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.len() > MAX_TICKET_BYTES {
            return Err("endpoint ticket rejected: invalid length".into());
        }
        let inner = EndpointTicket::decode_string(trimmed)
            .map_err(|_| "endpoint ticket rejected: malformed token".to_owned())?;
        admit_endpoint_addr(inner.endpoint_addr())?;
        Ok(Self { inner })
    }

    /// Explicitly export the canonical ticket string inside a zeroizing buffer.
    #[must_use]
    pub fn to_ticket_string(&self) -> Zeroizing<String> {
        Zeroizing::new(self.inner.encode_string())
    }

    /// Borrow the underlying [`EndpointAddr`].
    #[must_use]
    pub fn endpoint_addr(&self) -> &EndpointAddr {
        self.inner.endpoint_addr()
    }

    /// Consume the ticket and return the admitted [`EndpointAddr`].
    #[must_use]
    pub fn into_endpoint_addr(self) -> EndpointAddr {
        self.inner.into()
    }

    /// Return the target [`EndpointId`].
    #[must_use]
    pub fn endpoint_id(&self) -> EndpointId {
        self.inner.endpoint_addr().id
    }
}

impl Serialize for HostedEndpointTicket {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if serializer.is_human_readable() {
            let encoded = self.to_ticket_string();
            serializer.serialize_str(&encoded)
        } else {
            self.inner.serialize(serializer)
        }
    }
}

impl<'de> Deserialize<'de> for HostedEndpointTicket {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if deserializer.is_human_readable() {
            let raw = Zeroizing::new(String::deserialize(deserializer)?);
            Self::parse(&raw).map_err(serde::de::Error::custom)
        } else {
            let inner = EndpointTicket::deserialize(deserializer)?;
            admit_endpoint_addr(inner.endpoint_addr()).map_err(serde::de::Error::custom)?;
            Ok(Self { inner })
        }
    }
}
