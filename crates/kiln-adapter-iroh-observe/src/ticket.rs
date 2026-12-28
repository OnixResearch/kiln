use std::fmt;
use std::str::FromStr;

use iroh::{Endpoint, EndpointAddr, EndpointId};
use iroh_tickets::Ticket;
use iroh_tickets::endpoint::EndpointTicket;

use crate::{IrohObservationProfile, ObserveError, ObserveResult};

pub const MAX_TICKET_BYTES: usize = 4_096;

// r[impl kiln.n0.iroh15.tickets_mdns]
#[derive(Clone, PartialEq, Eq)]
pub struct RedactedEndpointTicket(EndpointTicket);

impl RedactedEndpointTicket {
    #[must_use]
    pub fn from_addr(addr: EndpointAddr) -> Self {
        Self(EndpointTicket::new(addr))
    }

    #[must_use]
    pub fn from_endpoint(endpoint: &Endpoint) -> Self {
        Self::from_addr(endpoint.addr())
    }

    pub fn parse_admitted(raw: &str, profile: &IrohObservationProfile) -> ObserveResult<Self> {
        Self::parse_admitted_with(
            raw,
            || {
                ObserveError::new(
                    "invalid_iroh_ticket",
                    "Iroh observation endpoint ticket is empty, exceeds bound, or could not be parsed",
                )
            },
            |peer| profile.admit_peer(peer),
        )
    }

    pub fn parse_admitted_with<E>(
        raw: &str,
        on_invalid: impl FnOnce() -> E,
        admit: impl FnOnce(EndpointId) -> Result<(), E>,
    ) -> Result<Self, E> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.len() > MAX_TICKET_BYTES {
            return Err(on_invalid());
        }
        let ticket = EndpointTicket::from_str(trimmed).map_err(|_| on_invalid())?;
        admit(ticket.endpoint_addr().id)?;
        Ok(Self(ticket))
    }

    #[must_use]
    pub fn endpoint_id(&self) -> EndpointId {
        self.0.endpoint_addr().id
    }

    #[must_use]
    pub fn endpoint_addr(&self) -> &EndpointAddr {
        self.0.endpoint_addr()
    }

    #[must_use]
    pub fn into_addr(self) -> EndpointAddr {
        self.0.into()
    }

    #[must_use]
    pub fn encode_string(&self) -> String {
        self.0.encode_string()
    }
}

impl fmt::Debug for RedactedEndpointTicket {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RedactedEndpointTicket")
            .field(
                "endpoint_id",
                &self.0.endpoint_addr().id.fmt_short().to_string(),
            )
            .field("addr_count", &self.0.endpoint_addr().addrs.len())
            .field("ticket", &"[REDACTED]")
            .finish()
    }
}

impl fmt::Display for RedactedEndpointTicket {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "endpoint-ticket({}):[REDACTED]",
            self.0.endpoint_addr().id.fmt_short()
        )
    }
}

#[must_use]
pub fn encode_endpoint_ticket(addr: &EndpointAddr) -> String {
    RedactedEndpointTicket::from_addr(addr.clone()).encode_string()
}

pub fn decode_endpoint_ticket(
    raw: &str,
    profile: &IrohObservationProfile,
) -> ObserveResult<EndpointAddr> {
    Ok(RedactedEndpointTicket::parse_admitted(raw, profile)?.into_addr())
}
