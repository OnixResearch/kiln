//! Aspen listener and outbound inputs for one admitted migration plan.
use std::collections::BTreeMap;
use std::net::SocketAddr;

use molten::fabric_transport;
use molten::fabric_transport::direct;

use super::{
    DirectMigrationProfile, OBSERVED_TICK, RECEIVE_BURST, RECEIVE_MAX_SOURCES,
    RECEIVE_REFILL_TICKS, SOURCE_PEER_KEY, VALIDITY_EXPIRES_AT_TICK, VALIDITY_NOT_BEFORE_TICK,
};
use crate::{BridgeError, Side};

impl DirectMigrationProfile {
    pub(crate) fn acceptor_config(
        &self,
        secret: &[u8; 32],
        bind: SocketAddr,
    ) -> Result<direct::Config, BridgeError> {
        Ok(direct::Config {
            listener: fabric_transport::ListenerInput {
                profile: self.profile.clone(),
                protocol: self.protocol.clone(),
                capability: self.capability(Side::Target, secret)?,
                bind_addr: bind,
                listener_identity_ref: self.listener_identity_ref.clone(),
                expected_peer_context_ref: self.peer_context_ref.clone(),
                locator_cohort_ref: self.locator_cohort_ref.clone(),
                disclosure: fabric_transport::EndpointDisclosurePolicy {
                    explicit_handoff_classes: vec![fabric_transport::EndpointLocatorClass::Ip],
                    default_readback_redacted: true,
                },
                validity: fabric_transport::EndpointValidityCohort {
                    cohort_ref: self.validity_ref.clone(),
                    not_before_tick: VALIDITY_NOT_BEFORE_TICK,
                    expires_at_tick: VALIDITY_EXPIRES_AT_TICK,
                },
                admission: fabric_transport::EndpointAdmissionState::fully_active(),
                observed_tick: OBSERVED_TICK,
                admitted_peers: BTreeMap::from([(
                    SOURCE_PEER_KEY.to_owned(),
                    fabric_transport::AdmittedPeer {
                        public_endpoint_identity: format!("iroh:{}", self.source.id),
                        peer_context_ref: self.peer_context_ref.clone(),
                    },
                )]),
            },
            peer: self.peer(Side::Target),
            bounds: self.bounds.clone(),
            receive_budget: fabric_transport::ReceiveBudget {
                burst: RECEIVE_BURST,
                refill_ticks: RECEIVE_REFILL_TICKS,
                max_sources: RECEIVE_MAX_SOURCES,
            },
            clock: std::time::Instant::now,
        })
    }

    /// The expected listener binding is derived from the plan, never copied
    /// from the received handoff, so a substituted handoff fails import.
    pub(crate) fn outbound(
        &self,
        secret: &[u8; 32],
        bind: SocketAddr,
        handoff: fabric_transport::Endpoint,
    ) -> Result<direct::Outbound, BridgeError> {
        Ok(direct::Outbound {
            input: fabric_transport::ClientInput {
                profile: self.profile.clone(),
                protocol: self.protocol.clone(),
                capability: self.capability(Side::Source, secret)?,
                bind_addr: bind,
                endpoint: handoff,
                expected: fabric_transport::ExpectedEndpointBinding {
                    profile_id: self.profile.profile.profile_id.clone(),
                    profile_ref: self.profile.profile.profile_ref.clone(),
                    protocol_id: self.protocol.protocol_id.clone(),
                    protocol_version: self.protocol.version.clone(),
                    alpn: self.protocol.alpn.clone(),
                    extension_id: self.protocol.extension_id.clone(),
                    service_id: self.protocol.service_id.clone(),
                    generation: self.protocol.generation,
                    public_endpoint_identity: format!("iroh:{}", self.target.id),
                    listener_identity_ref: self.listener_identity_ref.clone(),
                    peer_context_ref: self.peer_context_ref.clone(),
                    observed_tick: OBSERVED_TICK,
                },
                admission: fabric_transport::EndpointAdmissionState::fully_active(),
                session_ref: self.session_ref.clone(),
                request_ref: self.request.request_ref.clone(),
            },
            peer: self.peer(Side::Source),
            bounds: self.bounds.clone(),
            request: self.request.clone(),
            clock: std::time::Instant::now,
        })
    }
}
