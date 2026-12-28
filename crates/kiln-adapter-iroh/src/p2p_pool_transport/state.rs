use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::{Arc, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use iroh::EndpointId;
use kiln_fleet_core::p2p_builder_pool::{EquivocationQuarantine, LendingCapSpec, PoolCreditLedger};

use crate::nat_dialer::{DeviceEnrollmentRegistry, DeviceLinkCode, LinkCodeError};

use super::protocol::{
    LendingCapSnapshot, P2pPoolError, P2pPoolErrorCode, PeerStatusSnapshot, PoolStatusSnapshot,
};
use super::{ENROLL_RATE_WINDOW_SECS, MAX_ENROLL_FAILED_ATTEMPTS, MAX_ENROLL_RATE_ENTRIES};

/// Injectable Unix-seconds clock so link-code TTL tests are 100% deterministic.
#[derive(Clone)]
pub struct PoolClock(Arc<dyn Fn() -> u64 + Send + Sync>);

impl fmt::Debug for PoolClock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PoolClock(<fn>)")
    }
}

impl Default for PoolClock {
    fn default() -> Self {
        Self::system()
    }
}

impl PoolClock {
    #[allow(
        unknown_lints,
        ambient_clock,
        reason = "default production clock reads wall-clock Unix seconds; tests inject deterministic clocks via PoolClock::from_fn"
    )]
    pub fn system() -> Self {
        Self(Arc::new(|| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |duration| duration.as_secs())
        }))
    }

    pub fn from_fn(f: impl Fn() -> u64 + Send + Sync + 'static) -> Self {
        Self(Arc::new(f))
    }

    pub fn now_secs(&self) -> u64 {
        (self.0)()
    }
}

/// Registered peer metadata retained in [`P2pPoolState`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RegisteredPeerRecord {
    pub builder_id: String,
    pub owner_id: String,
    pub endpoint_id: EndpointId,
}

#[derive(Clone, Debug, Default)]
struct PeerAuthGateInner {
    authorized_endpoints: BTreeSet<EndpointId>,
    allow_enrollment_connections: bool,
}

#[derive(Clone, Debug, Default)]
pub(super) struct PeerAuthGate {
    inner: Arc<RwLock<PeerAuthGateInner>>,
}

impl PeerAuthGate {
    pub(super) fn admits_connection(&self, peer: EndpointId) -> bool {
        let Ok(guard) = self.inner.read() else {
            return false;
        };
        guard.authorized_endpoints.contains(&peer) || guard.allow_enrollment_connections
    }

    fn update(&self, authorized_endpoints: BTreeSet<EndpointId>, allow_enrollment: bool) {
        if let Ok(mut guard) = self.inner.write() {
            guard.authorized_endpoints = authorized_endpoints;
            guard.allow_enrollment_connections = allow_enrollment;
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct EnrollRateWindow {
    window_start_secs: u64,
    failed_attempts: u32,
}

/// Shared governance state for a live P2P builder-pool node.
#[derive(Clone, Debug)]
pub struct P2pPoolState {
    builder_id: String,
    owner_id: String,
    lending_cap: LendingCapSpec,
    enrollment: DeviceEnrollmentRegistry,
    quarantine: EquivocationQuarantine,
    credit_ledger: PoolCreditLedger,
    known_members: BTreeSet<String>,
    peers: BTreeMap<String, RegisteredPeerRecord>,
    authorized_endpoints: BTreeSet<EndpointId>,
    enrolled_device_endpoints: BTreeMap<String, (String, EndpointId)>,
    pub(super) enroll_rate_limits: BTreeMap<EndpointId, EnrollRateWindow>,
    issued_link_code_count: usize,
    auth_gate: PeerAuthGate,
}

impl P2pPoolState {
    pub fn new(
        builder_id: impl Into<String>,
        owner_id: impl Into<String>,
        lending_cap: LendingCapSpec,
    ) -> Result<Self, P2pPoolError> {
        lending_cap.validate()?;
        let builder_id = builder_id.into();
        let owner_id = owner_id.into();
        if builder_id.is_empty() || owner_id.is_empty() {
            return Err(P2pPoolError::InvalidRequest(
                "builder_id and owner_id must be non-empty".to_owned(),
            ));
        }
        let mut known_members = BTreeSet::new();
        known_members.insert(owner_id.clone());
        Ok(Self {
            builder_id,
            owner_id,
            lending_cap,
            enrollment: DeviceEnrollmentRegistry::new(),
            quarantine: EquivocationQuarantine::new(),
            credit_ledger: PoolCreditLedger::new(),
            known_members,
            peers: BTreeMap::new(),
            authorized_endpoints: BTreeSet::new(),
            enrolled_device_endpoints: BTreeMap::new(),
            enroll_rate_limits: BTreeMap::new(),
            issued_link_code_count: 0,
            auth_gate: PeerAuthGate::default(),
        })
    }

    pub(super) fn effective_authorized_endpoints(&self) -> BTreeSet<EndpointId> {
        let mut allowed = self.authorized_endpoints.clone();
        for peer in self.peers.values() {
            if !self.quarantine.is_quarantined(&peer.builder_id) {
                allowed.insert(peer.endpoint_id);
            }
        }
        for peer in self.peers.values() {
            if self.quarantine.is_quarantined(&peer.builder_id) {
                allowed.remove(&peer.endpoint_id);
            }
        }
        allowed
    }

    pub(super) fn sync_auth_gate(&self) {
        self.auth_gate.update(
            self.effective_authorized_endpoints(),
            self.issued_link_code_count > 0,
        );
    }

    pub(super) fn auth_gate(&self) -> PeerAuthGate {
        self.auth_gate.clone()
    }

    /// Explicitly authorize a peer Iroh [`EndpointId`] for authenticated pool RPCs.
    pub fn authorize_endpoint(&mut self, endpoint_id: EndpointId) {
        self.authorized_endpoints.insert(endpoint_id);
        self.sync_auth_gate();
    }

    /// Return whether `remote_id` is an authenticated, non-quarantined pool peer.
    #[must_use]
    pub fn is_peer_authorized(&self, remote_id: EndpointId) -> bool {
        if self.peers.values().any(|peer| {
            peer.endpoint_id == remote_id && self.quarantine.is_quarantined(&peer.builder_id)
        }) {
            return false;
        }
        self.authorized_endpoints.contains(&remote_id)
            || self
                .peers
                .values()
                .any(|peer| peer.endpoint_id == remote_id)
    }

    /// Return whether `remote_id` may open a QUIC connection (either authorized peer or
    /// enrollment is active for pending link codes).
    #[must_use]
    pub fn is_connection_permitted(&self, remote_id: EndpointId) -> bool {
        self.is_peer_authorized(remote_id) || self.issued_link_code_count > 0
    }

    /// Return the Iroh [`EndpointId`] bound to an enrolled `device_id`, if any.
    #[must_use]
    pub fn enrolled_endpoint_for_device(&self, device_id: &str) -> Option<EndpointId> {
        self.enrolled_device_endpoints
            .get(device_id)
            .map(|(_, ep)| *ep)
    }

    pub fn builder_id(&self) -> &str {
        &self.builder_id
    }

    pub fn owner_id(&self) -> &str {
        &self.owner_id
    }

    pub fn lending_cap(&self) -> LendingCapSpec {
        self.lending_cap
    }

    pub fn enrollment(&self) -> &DeviceEnrollmentRegistry {
        &self.enrollment
    }

    pub fn enrollment_mut(&mut self) -> &mut DeviceEnrollmentRegistry {
        &mut self.enrollment
    }

    pub fn enroll_bootstrap_device(
        &mut self,
        member_id: &str,
        device_key: &str,
    ) -> Result<(), LinkCodeError> {
        self.enrollment
            .enroll_bootstrap_device(member_id, device_key)?;
        self.known_members.insert(member_id.to_owned());
        Ok(())
    }

    pub fn issue_link_code(
        &mut self,
        member_id: &str,
        issuer_device_key: &str,
        nonce: &[u8; 32],
        issued_at_secs: u64,
    ) -> Result<DeviceLinkCode, LinkCodeError> {
        let code =
            self.enrollment
                .issue_link_code(member_id, issuer_device_key, nonce, issued_at_secs)?;
        self.known_members.insert(member_id.to_owned());
        self.issued_link_code_count = self.issued_link_code_count.saturating_add(1);
        self.sync_auth_gate();
        Ok(code)
    }

    pub fn redeem_link_code(
        &mut self,
        token: &str,
        new_device_key: &str,
        now_secs: u64,
    ) -> Result<String, LinkCodeError> {
        let member_id = self
            .enrollment
            .redeem_link_code(token, new_device_key, now_secs)?;
        self.known_members.insert(member_id.clone());
        self.issued_link_code_count = self.issued_link_code_count.saturating_sub(1);
        self.sync_auth_gate();
        Ok(member_id)
    }

    pub(super) fn check_enroll_rate_limit(&mut self, remote_id: EndpointId, now_secs: u64) -> bool {
        if let Some(entry) = self.enroll_rate_limits.get(&remote_id) {
            if now_secs.saturating_sub(entry.window_start_secs) < ENROLL_RATE_WINDOW_SECS {
                return entry.failed_attempts < MAX_ENROLL_FAILED_ATTEMPTS;
            }
            self.enroll_rate_limits.remove(&remote_id);
        }
        if self.enroll_rate_limits.len() >= MAX_ENROLL_RATE_ENTRIES {
            self.enroll_rate_limits.retain(|_, win| {
                now_secs.saturating_sub(win.window_start_secs) < ENROLL_RATE_WINDOW_SECS
            });
            if self.enroll_rate_limits.len() >= MAX_ENROLL_RATE_ENTRIES {
                return false;
            }
        }
        true
    }

    fn record_enroll_failure(&mut self, remote_id: EndpointId, now_secs: u64) {
        if self.enroll_rate_limits.len() >= MAX_ENROLL_RATE_ENTRIES
            && !self.enroll_rate_limits.contains_key(&remote_id)
        {
            self.enroll_rate_limits.retain(|_, win| {
                now_secs.saturating_sub(win.window_start_secs) < ENROLL_RATE_WINDOW_SECS
            });
            if self.enroll_rate_limits.len() >= MAX_ENROLL_RATE_ENTRIES {
                // Fail-closed saturation: never evict an active rate-limited peer entry.
                return;
            }
        }
        let entry = self
            .enroll_rate_limits
            .entry(remote_id)
            .or_insert(EnrollRateWindow {
                window_start_secs: now_secs,
                failed_attempts: 0,
            });
        if now_secs.saturating_sub(entry.window_start_secs) >= ENROLL_RATE_WINDOW_SECS {
            entry.window_start_secs = now_secs;
            entry.failed_attempts = 1;
        } else {
            entry.failed_attempts = entry.failed_attempts.saturating_add(1);
        }
    }

    pub(super) fn redeem_link_code_for_peer(
        &mut self,
        token: &str,
        device_id: &str,
        remote_id: EndpointId,
        now_secs: u64,
    ) -> Result<String, (P2pPoolErrorCode, String)> {
        if !self.check_enroll_rate_limit(remote_id, now_secs) {
            return Err((
                P2pPoolErrorCode::RateLimited,
                "enrollment rate limit exceeded for peer".to_owned(),
            ));
        }
        if device_id.is_empty()
            || device_id.bytes().any(|b| b.is_ascii_control())
            || token.is_empty()
        {
            self.record_enroll_failure(remote_id, now_secs);
            return Err((
                P2pPoolErrorCode::InvalidRequest,
                "device_id and code must be non-empty without control characters".to_owned(),
            ));
        }
        // If `device_id` encodes a 64-hex Ed25519 EndpointId (raw or `ed25519:`-prefixed),
        // it must strictly match the authenticated QUIC `connection.remote_id()`.
        let maybe_hex = device_id.strip_prefix("ed25519:").unwrap_or(device_id);
        if maybe_hex.len() == 64
            && maybe_hex.bytes().all(|b| b.is_ascii_hexdigit())
            && maybe_hex != remote_id.to_string()
        {
            self.record_enroll_failure(remote_id, now_secs);
            return Err((
                P2pPoolErrorCode::LinkCodeRejected,
                format!(
                    "device_id endpoint key does not match authenticated QUIC peer {remote_id}"
                ),
            ));
        }
        if let Some((_, bound_endpoint)) = self.enrolled_device_endpoints.get(device_id)
            && *bound_endpoint != remote_id
        {
            self.record_enroll_failure(remote_id, now_secs);
            return Err((
                P2pPoolErrorCode::LinkCodeRejected,
                format!("device_id '{device_id}' is already bound to a different peer endpoint"),
            ));
        }
        match self.redeem_link_code(token, device_id, now_secs) {
            Ok(member_id) => {
                self.enrolled_device_endpoints
                    .insert(device_id.to_owned(), (member_id.clone(), remote_id));
                self.authorized_endpoints.insert(remote_id);
                self.enroll_rate_limits.remove(&remote_id);
                self.sync_auth_gate();
                Ok(member_id)
            }
            Err(err) => {
                self.record_enroll_failure(remote_id, now_secs);
                Err((P2pPoolErrorCode::LinkCodeRejected, format!("{err:?}")))
            }
        }
    }

    pub fn revoke_device(&mut self, member_id: &str, device_key: &str) {
        self.enrollment.revoke_device(member_id, device_key);
        let matches_member = self
            .enrolled_device_endpoints
            .get(device_key)
            .is_some_and(|(owner, _)| owner == member_id);
        if matches_member
            && let Some((_, endpoint_id)) = self.enrolled_device_endpoints.remove(device_key)
        {
            let still_bound = self
                .enrolled_device_endpoints
                .values()
                .any(|(_, ep)| *ep == endpoint_id);
            if !still_bound {
                self.authorized_endpoints.remove(&endpoint_id);
            }
        }
        self.sync_auth_gate();
    }

    pub fn revoke_member(&mut self, member_id: &str) {
        self.enrollment.revoke_member(member_id);
        let revoked_devices: Vec<(String, EndpointId)> = self
            .enrolled_device_endpoints
            .iter()
            .filter(|(_, (owner, _))| owner == member_id)
            .map(|(dev, (_, ep))| (dev.clone(), *ep))
            .collect();
        for (dev, _) in &revoked_devices {
            self.enrolled_device_endpoints.remove(dev);
        }
        for (_, ep) in revoked_devices {
            let still_bound = self
                .enrolled_device_endpoints
                .values()
                .any(|(_, remaining_ep)| *remaining_ep == ep);
            if !still_bound {
                self.authorized_endpoints.remove(&ep);
            }
        }
        self.sync_auth_gate();
    }

    pub fn register_peer(&mut self, record: RegisteredPeerRecord) {
        self.known_members.insert(record.owner_id.clone());
        self.peers.insert(record.builder_id.clone(), record);
        self.sync_auth_gate();
    }

    pub fn quarantine(&self) -> &EquivocationQuarantine {
        &self.quarantine
    }

    pub fn quarantine_mut(&mut self) -> &mut EquivocationQuarantine {
        &mut self.quarantine
    }

    pub fn sync_quarantine(&mut self, quarantine: EquivocationQuarantine) {
        self.quarantine = quarantine;
        self.sync_auth_gate();
    }

    pub fn credit_ledger(&self) -> &PoolCreditLedger {
        &self.credit_ledger
    }

    pub fn sync_credit_ledger(
        &mut self,
        ledger: PoolCreditLedger,
        members: impl IntoIterator<Item = String>,
    ) {
        for member in members {
            self.known_members.insert(member);
        }
        self.credit_ledger = ledger;
    }

    pub fn record_completed_build(
        &mut self,
        requester: &str,
        worker_owner: &str,
        cpu_secs: u64,
        speed_milli: u64,
    ) {
        self.known_members.insert(requester.to_owned());
        self.known_members.insert(worker_owner.to_owned());
        self.credit_ledger
            .record_completed_build(requester, worker_owner, cpu_secs, speed_milli);
    }

    pub fn status_snapshot(&self) -> PoolStatusSnapshot {
        let active_peers = self
            .peers
            .values()
            .map(|peer| PeerStatusSnapshot {
                builder_id: peer.builder_id.clone(),
                owner_id: peer.owner_id.clone(),
                endpoint_id: peer.endpoint_id.to_string(),
                quarantined: self.quarantine.is_quarantined(&peer.builder_id),
            })
            .collect();
        let quarantined_builders = self
            .quarantine
            .quarantined_builders()
            .iter()
            .cloned()
            .collect();
        let mut credit_ledger = BTreeMap::new();
        for member in &self.known_members {
            credit_ledger.insert(member.clone(), self.credit_ledger.balance(member));
        }
        PoolStatusSnapshot {
            builder_id: self.builder_id.clone(),
            owner_id: self.owner_id.clone(),
            active_peers,
            quarantined_builders,
            lending_cap: LendingCapSnapshot::from(self.lending_cap),
            credit_ledger,
        }
    }
}
