//! Deterministic mapping from one admitted Kiln bridge plan to Aspen's
//! direct-stream profile, protocol, bounds, peer bindings and request.
//!
//! Both hosts derive every value from the same plan and plan identity, so the
//! operation-binding digest Aspen exchanges before payload matches only when
//! both ends admitted the same plan. Nothing here is copied from a handoff.
use kiln_microvm::bridge::MigrationBridgePlan;
use molten::fabric_transport;

use crate::{BridgeError, Side};

mod inputs;

pub const MIGRATION_ALPN: &str = "kiln/ch-migration/direct/1";
pub const MIGRATION_SERVICE: &str = "kiln-ch-migration-precopy";
/// Largest admitted DATA frame; Aspen caps direct frames at 1 MiB.
pub const FRAME_BYTES: u64 = fabric_transport::MAX_DIRECT_FRAME_BYTES;
/// Longest silence on either direction before the operation fails. It also
/// bounds how long the source waits for Cloud Hypervisor to connect.
pub const IDLE_TIMEOUT_MS: u64 = 30_000;
/// Separate bounded budget for connection and endpoint closure.
pub const CLEANUP_TIMEOUT_MS: u64 = 10_000;

const PROFILE_ID: &str = fabric_transport::DIRECT_LAN_STREAM_PROFILE;
const PROTOCOL_ID: &str = "kiln-ch-migration";
const PROTOCOL_VERSION: &str = "v1";
const EXTENSION_ID: &str = "kiln-microvm-migration-bridge";
const FRAMING_ID: &str = "kiln-ch-migration-framing";
const REFERENCE_RECORD: &str = "kiln-ch-migration-ref-v1";
const SOURCE_PEER_KEY: &str = "kiln-ch-migration-source";
const BUFFER_FRAME_MULTIPLIER: u64 = 6;
const BUFFER_OVERHEAD_BYTES: u64 = 1_024;
const LENGTH_PREFIX_BYTES: u64 = 8;
const MAX_QUEUED_EVENTS: u64 = 64;
const OPERATION_DEADLINE_TICKS: u64 = 64;
const CLEANUP_GRACE_TICKS: u64 = 64;
const SINGLE: u64 = 1;
/// One-byte datagram bound: the profile carries no datagrams.
const DATAGRAM_BYTES: u64 = 1;
/// Endpoint validity window and the tick the handoff is observed at. The
/// listener's receive gate counts milliseconds from bind on top of this tick.
const VALIDITY_NOT_BEFORE_TICK: u64 = 1;
const VALIDITY_EXPIRES_AT_TICK: u64 = 100;
const OBSERVED_TICK: u64 = 10;
const RECEIVE_BURST: u64 = 4;
const RECEIVE_REFILL_TICKS: u64 = 1_000;
const RECEIVE_MAX_SOURCES: usize = 4;
/// One frame slot for the DATA payload bound plus the closing FIN.
const FIN_FRAMES: u64 = 1;

#[derive(Clone, Debug)]
pub struct DirectMigrationProfile {
    profile: fabric_transport::Profile,
    protocol: fabric_transport::ProtocolDescriptor,
    bounds: fabric_transport::DirectStreamBounds,
    request: fabric_transport::DirectStreamRequest,
    source: Endpoint,
    target: Endpoint,
    peer_context_ref: String,
    listener_identity_ref: String,
    locator_cohort_ref: String,
    validity_ref: String,
    session_ref: String,
}

#[derive(Clone, Debug)]
struct Endpoint {
    key: [u8; 32],
    id: String,
    capability_ref: String,
}

impl DirectMigrationProfile {
    /// Map an already admitted plan. A deadline beyond Aspen's direct-stream
    /// limit is refused rather than silently shortened.
    pub fn new(plan: &MigrationBridgePlan, identity: &str) -> Result<Self, BridgeError> {
        if plan.deadline_ms > fabric_transport::MAX_DIRECT_DEADLINE_MS {
            return Err(BridgeError::Denied(format!(
                "plan deadline {} ms exceeds the direct-stream limit {} ms",
                plan.deadline_ms,
                fabric_transport::MAX_DIRECT_DEADLINE_MS
            )));
        }
        let max_frames = plan
            .max_stream_bytes
            .checked_add(FIN_FRAMES)
            .ok_or_else(|| BridgeError::Denied("stream bound overflows frame bound".to_owned()))?;
        let bounds = fabric_transport::DirectStreamBounds {
            max_connections: SINGLE,
            max_frame_bytes: FRAME_BYTES,
            max_total_bytes: plan.max_stream_bytes,
            max_frames,
            max_buffered_bytes: BUFFER_FRAME_MULTIPLIER * FRAME_BYTES + BUFFER_OVERHEAD_BYTES,
            idle_timeout_ms: IDLE_TIMEOUT_MS.min(plan.deadline_ms),
            total_timeout_ms: plan.deadline_ms,
            cleanup_timeout_ms: CLEANUP_TIMEOUT_MS,
        };
        let profile = transport_profile(identity)?;
        let protocol = protocol(plan, identity, &profile)?;
        fabric_transport::validate_direct_stream_bounds(&profile.profile, &protocol, &bounds)
            .map_err(|issue| BridgeError::Denied(issue.code().to_owned()))?;
        let request = fabric_transport::DirectStreamRequest {
            request_ref: reference("request", identity)?,
            operation_ref: reference("operation", plan.operation.as_str())?,
            resource_ref: reference("resource", identity)?,
            generation: u64::from(plan.protocol_generation),
        };
        Ok(Self {
            profile,
            protocol,
            bounds,
            request,
            source: endpoint(plan.source_endpoint.id, "source-capability", identity)?,
            target: endpoint(plan.target_endpoint.id, "target-capability", identity)?,
            peer_context_ref: reference("peer-context", identity)?,
            listener_identity_ref: reference("listener", identity)?,
            locator_cohort_ref: reference("locators", identity)?,
            validity_ref: reference("validity", identity)?,
            session_ref: reference("session", identity)?,
        })
    }

    #[must_use]
    pub fn request(&self) -> &fabric_transport::DirectStreamRequest {
        &self.request
    }

    #[must_use]
    pub fn bounds(&self) -> &fabric_transport::DirectStreamBounds {
        &self.bounds
    }

    /// The exact remote peer a host on `side` must authenticate.
    #[must_use]
    pub fn peer(&self, side: Side) -> fabric_transport::DirectPeerBinding {
        let (remote, role) = match side {
            Side::Source => (
                &self.target,
                fabric_transport::EndpointParticipantRole::Listener,
            ),
            Side::Target => (
                &self.source,
                fabric_transport::EndpointParticipantRole::Client,
            ),
        };
        fabric_transport::DirectPeerBinding {
            endpoint_id: remote.id.clone(),
            peer_context_ref: self.peer_context_ref.clone(),
            service_id: MIGRATION_SERVICE.to_owned(),
            alpn: MIGRATION_ALPN.to_owned(),
            generation: self.protocol.generation,
            remote_role: role,
        }
    }

    /// Endpoint capability for `side`, refused unless the host key is the
    /// plan's endpoint key for that side.
    fn capability(
        &self,
        side: Side,
        secret: &[u8; 32],
    ) -> Result<fabric_transport::EndpointCapability, BridgeError> {
        let local = match side {
            Side::Source => &self.source,
            Side::Target => &self.target,
        };
        if iroh::SecretKey::from_bytes(secret).public().as_bytes() != &local.key {
            return Err(BridgeError::Denied(format!(
                "host key is not the plan's {} endpoint",
                side.as_str()
            )));
        }
        fabric_transport::EndpointCapability::from_secret_bytes(
            *secret,
            local.capability_ref.clone(),
        )
        .map_err(|error| BridgeError::Denied(format!("endpoint capability: {error:?}")))
    }
}

fn endpoint(key: [u8; 32], label: &str, identity: &str) -> Result<Endpoint, BridgeError> {
    let id = iroh::EndpointId::from_bytes(&key)
        .map_err(|_| BridgeError::Denied(format!("{label} is not an Iroh endpoint key")))?;
    Ok(Endpoint {
        key,
        id: id.to_string(),
        capability_ref: reference(label, identity)?,
    })
}

fn transport_profile(identity: &str) -> Result<fabric_transport::Profile, BridgeError> {
    fabric_transport::profile(&fabric_transport::TransportProfile {
        schema: fabric_transport::TRANSPORT_PROFILE_SCHEMA.to_owned(),
        profile_id: PROFILE_ID.to_owned(),
        profile_ref: reference("profile", identity)?,
        adapter_kind: fabric_transport::TransportAdapterKind::IrohLive,
        capabilities: vec![fabric_transport::TransportCapability::BidirectionalStreams],
        limits: fabric_transport::TransportLimits {
            max_listeners: SINGLE,
            max_sessions: SINGLE,
            max_streams_per_session: SINGLE,
            max_frame_bytes: FRAME_BYTES,
            max_datagram_bytes: DATAGRAM_BYTES,
            max_queued_events: MAX_QUEUED_EVENTS,
            max_queued_bytes: FRAME_BYTES,
            max_inflight_bytes: FRAME_BYTES,
            operation_deadline_ticks: OPERATION_DEADLINE_TICKS,
        },
        non_claims: fabric_transport::REQUIRED_TRANSPORT_NON_CLAIMS.to_vec(),
    })
    .map_err(|error| BridgeError::Denied(format!("direct transport profile: {error:?}")))
}

fn protocol(
    plan: &MigrationBridgePlan,
    identity: &str,
    profile: &fabric_transport::Profile,
) -> Result<fabric_transport::ProtocolDescriptor, BridgeError> {
    Ok(fabric_transport::ProtocolDescriptor {
        schema: fabric_transport::TRANSPORT_PROTOCOL_SCHEMA.to_owned(),
        protocol_id: PROTOCOL_ID.to_owned(),
        version: PROTOCOL_VERSION.to_owned(),
        alpn: MIGRATION_ALPN.to_owned(),
        extension_id: EXTENSION_ID.to_owned(),
        service_id: MIGRATION_SERVICE.to_owned(),
        generation: u64::from(plan.protocol_generation),
        listener_limit: SINGLE,
        requested_capabilities: vec![fabric_transport::TransportCapability::BidirectionalStreams],
        framing: fabric_transport::FramingProfile {
            profile_id: FRAMING_ID.to_owned(),
            profile_ref: reference("framing", identity)?,
            max_frame_bytes: FRAME_BYTES,
            length_prefix_bytes: LENGTH_PREFIX_BYTES,
            payload_hash_required: true,
        },
        cleanup_policy: fabric_transport::ListenerCleanupPolicy::BoundedDrain {
            grace_ticks: CLEANUP_GRACE_TICKS,
        },
        registration_authority_ref: reference("registration", identity)?,
        profile_ref: profile.profile.profile_ref.clone(),
    })
}

/// Canonical BLAKE3 reference for one plan-scoped label.
pub(crate) fn reference(label: &str, value: &str) -> Result<String, BridgeError> {
    molten::preserves_rail::canonical_hash(&molten::preserves_rail::record(
        REFERENCE_RECORD,
        vec![
            molten::preserves_rail::string(label),
            molten::preserves_rail::string(value),
        ],
    ))
    .map_err(|error| BridgeError::Denied(format!("canonical reference: {error:?}")))
}
