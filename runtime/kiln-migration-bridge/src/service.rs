//! Aspen `ProtectedSocketService` for one admitted Cloud Hypervisor migration.
use std::net::SocketAddr;

use kiln_microvm::bridge::{BridgeExpectation, MigrationBridgePlan, admit_bridge};
use molten::fabric::{FabricPortError, FabricPortResult};
use molten::fabric_transport;
use molten::fabric_transport::direct;
use tokio::sync::watch;

use crate::outcome::receipt;
use crate::profile::{DirectMigrationProfile, reference};
use crate::protected::LocalSocket;
use crate::{BridgeError, BridgeOutcome, Side, Verdict};

/// Exact local VMM process resolved from its admitted process/cgroup.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LocalProcess {
    pub uid: u32,
    pub pid: u32,
}

/// A real provider guard holds current operation/attempt/placement and
/// resource authority until dropped. `consume` must durably admit exactly one
/// byte stream and refuse consumed, replayed or uncertain operations even
/// after endpoint or controller restart; an error means nothing was consumed.
pub trait MigrationReservation {
    fn expected(&self) -> BridgeExpectation;
    fn check_current(&mut self) -> Result<(), BridgeError>;
    fn consume(&mut self, plan: &MigrationBridgePlan) -> Result<(), BridgeError>;
    fn local_process(&self) -> LocalProcess;
    /// Durably record the terminal outcome of a consumed operation.
    fn observe(&mut self, outcome: &BridgeOutcome) -> Result<(), BridgeError>;
}

#[derive(Debug)]
pub struct MigrationService<R> {
    plan: MigrationBridgePlan,
    identity: String,
    side: Side,
    profile: DirectMigrationProfile,
    reservation: R,
    local: LocalSocket,
    authority_ref: Option<String>,
    is_consumed: bool,
}

impl<R: MigrationReservation + Send> MigrationService<R> {
    /// Admit the plan against the reservation's independently resolved facts,
    /// check current authority and the private socket directory, and (source
    /// only) bind the fresh protected listener. Nothing is consumed yet.
    pub fn prepare(
        plan: MigrationBridgePlan,
        side: Side,
        mut reservation: R,
    ) -> Result<Self, BridgeError> {
        let identity = admit_bridge(&plan, &reservation.expected())
            .map_err(|error| BridgeError::Denied(format!("bridge admission: {error:?}")))?
            .as_str()
            .to_owned();
        let profile = DirectMigrationProfile::new(&plan, &identity)?;
        reservation.check_current()?;
        let local = LocalSocket::prepare(&plan, side)?;
        Ok(Self {
            plan,
            identity,
            side,
            profile,
            reservation,
            local,
            authority_ref: None,
            is_consumed: false,
        })
    }

    #[must_use]
    pub fn identity(&self) -> &str {
        &self.identity
    }

    #[must_use]
    pub fn profile(&self) -> &DirectMigrationProfile {
        &self.profile
    }

    #[must_use]
    pub fn reservation(&self) -> &R {
        &self.reservation
    }

    /// Listen on the explicit direct address, publish the handoff, then serve
    /// exactly one admitted operation and close the listener.
    pub async fn serve_target(
        &mut self,
        secret: &[u8; 32],
        bind: SocketAddr,
        publish: impl FnOnce(&fabric_transport::Endpoint) -> Result<(), BridgeError>,
        cancel: watch::Receiver<bool>,
    ) -> Result<BridgeOutcome, BridgeError> {
        self.require(Side::Target)?;
        let config = self.profile.acceptor_config(secret, bind)?;
        let mut acceptor = direct::Acceptor::bind(config)
            .await
            .map_err(|error| BridgeError::Denied(format!("direct listener: {error:?}")))?;
        if let Err(error) = publish(acceptor.handoff()) {
            let _closed = acceptor
                .drain_and_close(fabric_transport::ListenerDrainReason::OperatorRequest)
                .await;
            return Err(error);
        }
        let request = self.profile.request().clone();
        let result = acceptor.accept_proxy(request, self, cancel).await;
        let is_listener_closed = acceptor
            .drain_and_close(fabric_transport::ListenerDrainReason::OperatorRequest)
            .await
            .is_ok();
        self.finish(result, is_listener_closed)
    }

    /// Dial the target's published handoff from an explicit local address.
    pub async fn send_source(
        &mut self,
        secret: &[u8; 32],
        bind: SocketAddr,
        handoff: fabric_transport::Endpoint,
        cancel: watch::Receiver<bool>,
    ) -> Result<BridgeOutcome, BridgeError> {
        self.require(Side::Source)?;
        let outbound = self.profile.outbound(secret, bind, handoff)?;
        let result = direct::proxy(outbound, self, cancel).await;
        self.finish(result, true)
    }

    fn require(&self, side: Side) -> Result<(), BridgeError> {
        if self.side != side || self.is_consumed {
            return Err(BridgeError::Denied(format!(
                "service prepared for {} cannot run {} or a second operation",
                self.side.as_str(),
                side.as_str()
            )));
        }
        Ok(())
    }

    fn finish(
        &mut self,
        result: FabricPortResult<direct::Evidence>,
        is_listener_closed: bool,
    ) -> Result<BridgeOutcome, BridgeError> {
        let receipt = match result {
            // An unencodable receipt after consumption stays uncertain below.
            Ok(evidence) => receipt(&evidence).ok(),
            Err(error) if !self.is_consumed => {
                return Err(BridgeError::Denied(format!("direct stream: {error:?}")));
            }
            Err(_) => None,
        };
        let verdict = if !self.is_consumed {
            Verdict::Refused
        } else if receipt.as_ref().is_some_and(|receipt| {
            receipt.terminal == fabric_transport::DirectStreamTerminal::Clean.as_str()
                && receipt.delivery == fabric_transport::DeliveryOutcome::Delivered.as_str()
                && receipt.cleanup_observed
        }) && is_listener_closed
        {
            Verdict::Delivered
        } else {
            Verdict::ReconcileRequired
        };
        let mut outcome = BridgeOutcome {
            plan_identity: self.identity.clone(),
            side: self.side,
            verdict,
            receipt,
            listener_closed: is_listener_closed,
            placement_committed: false,
        };
        if self.is_consumed && self.reservation.observe(&outcome).is_err() {
            outcome.verdict = Verdict::ReconcileRequired;
        }
        Ok(outcome)
    }

    fn current(&mut self, request: &fabric_transport::DirectStreamRequest) -> FabricPortResult<()> {
        if request != self.profile.request() {
            return Err(FabricPortError::capability(
                "migration request is not the admitted plan",
            ));
        }
        self.reservation
            .check_current()
            .map_err(|error| FabricPortError::capability(error.to_string()))
    }
}

// r[impl kiln.hosted.bridge.direct]
impl<R: MigrationReservation + Send> fabric_transport::ProtectedSocketService
    for MigrationService<R>
{
    fn authorize(
        &mut self,
        inbound: fabric_transport::GatedInbound,
        request: &fabric_transport::DirectStreamRequest,
    ) -> FabricPortResult<String> {
        self.current(request)?;
        let observation = inbound.observation();
        let expected = self.profile.peer(self.side);
        if observation.peer_identity != expected.endpoint_id
            || observation.peer_context_ref != expected.peer_context_ref
            || observation.service_id != expected.service_id
            || observation.alpn != expected.alpn
            || observation.generation != expected.generation
            || observation.role != expected.remote_role
        {
            return Err(FabricPortError::capability(
                "migration peer is not the plan's endpoint",
            ));
        }
        if self.is_consumed {
            return Err(FabricPortError::capability(
                "migration operation was already consumed",
            ));
        }
        // Consume before the first protected-socket use. From here on every
        // failure is uncertain and retained by the reservation's ledger.
        self.reservation
            .consume(&self.plan)
            .map_err(|error| FabricPortError::capability(error.to_string()))?;
        self.is_consumed = true;
        let authority = reference(
            "authority",
            &format!("{}:{}", self.identity, self.side.as_str()),
        )
        .map_err(|error| FabricPortError::capability(error.to_string()))?;
        self.authority_ref = Some(authority.clone());
        Ok(authority)
    }

    fn check_current(&mut self, admitted: &direct::AdmittedOperation) -> FabricPortResult<()> {
        if self.authority_ref.as_deref() != Some(admitted.authority_ref()) {
            return Err(FabricPortError::capability(
                "migration authority evidence changed",
            ));
        }
        self.current(admitted.request())
    }

    async fn open(
        &mut self,
        admitted: &direct::AdmittedOperation,
    ) -> FabricPortResult<tokio::net::UnixStream> {
        fabric_transport::ProtectedSocketService::check_current(self, admitted)?;
        let process = self.reservation.local_process();
        let socket = self
            .local
            .open(process)
            .await
            .map_err(FabricPortError::capability)?;
        fabric_transport::ProtectedSocketService::check_current(self, admitted)?;
        Ok(socket)
    }
}
