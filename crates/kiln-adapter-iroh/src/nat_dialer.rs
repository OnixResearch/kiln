//! Relay-first NAT-traversal Iroh dialer, active-liveness connection eviction,
//! and single-use 10-minute device enrollment link codes.
//!
//! Adapts `fzakaria/potluck`'s two core Iroh reliability findings:
//! 1. Handing out only `(EndpointId, RelayUrl)` (never raw public IP addresses) lets both peers
//!    meet on the relay first so the worker's NAT hole-punch probes leave first.
//! 2. Pooled `iroh::Connection`s must pass a bounded 2-second liveness check — and be explicitly
//!    closed before re-dialing — so stale peer paths never blackhole subsequent streams.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Duration;

use iroh::endpoint::{Connection, RecvStream, SendStream};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayUrl};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use tokio::time::timeout;

/// Hard liveness deadline for verifying a pooled `iroh::Connection` before reuse (2 seconds).
pub const LIVENESS_PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// Maximum number of concurrent peer connections retained in `ResilientPeerDialer`.
pub const MAX_RESILIENT_POOLED_PEERS: usize = 64;

/// Application close code emitted when evicting an unresponsive pooled peer connection.
pub const LIVENESS_CLOSE_CODE: u32 = 0;

/// Application close reason emitted when evicting an unresponsive pooled peer connection.
pub const LIVENESS_CLOSE_REASON: &[u8] = b"liveness-timeout";

/// Default TTL for single-use device enrollment link codes (10 minutes).
pub const DEVICE_LINK_CODE_TTL_SECS: u64 = 600;

/// Maximum number of devices bound to a single member principal.
pub const MAX_DEVICES_PER_MEMBER: usize = 64;

/// Domain separation prefix for BLAKE3 device link code derivation.
const LINK_CODE_DOMAIN: &[u8] = b"kiln.p2p-builder-pool.device-link-code.v1";

/// Prefix for canonical serialized single-use device link tokens.
pub const LINK_CODE_PREFIX: &str = "kiln-pool-link-v1:";

/// Build a relay-only `EndpointAddr` for `peer_id` via `relay_url`.
///
/// Intentionally omits direct IP socket addresses so both peers rendezvous on the relay first,
/// allowing the worker behind symmetric/restrictive NAT to emit the first UDP hole-punch probes.
pub fn relay_only_endpoint_addr(peer_id: EndpointId, relay_url: RelayUrl) -> EndpointAddr {
    EndpointAddr::new(peer_id).with_relay_url(relay_url)
}

/// Errors returned by `ResilientPeerDialer`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum DialerError {
    ConnectFailed,
    StreamOpenFailed,
    LivenessTimedOut,
}

impl std::fmt::Display for DialerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ConnectFailed => f.write_str("peer connection failed"),
            Self::StreamOpenFailed => f.write_str("peer bidirectional stream open failed"),
            Self::LivenessTimedOut => f.write_str("pooled peer liveness check timed out"),
        }
    }
}

impl std::error::Error for DialerError {}

/// Pooled Iroh peer dialer with active 2-second liveness checks and relay-first NAT rendezvous.
#[derive(Clone, Debug)]
pub struct ResilientPeerDialer {
    endpoint: Endpoint,
    alpn: Vec<u8>,
    connections: Arc<Mutex<HashMap<EndpointId, Connection>>>,
    liveness_timeout: Duration,
    max_pooled_peers: usize,
}

impl ResilientPeerDialer {
    pub fn new(endpoint: Endpoint, alpn: Vec<u8>) -> Self {
        Self {
            endpoint,
            alpn,
            connections: Arc::new(Mutex::new(HashMap::new())),
            liveness_timeout: LIVENESS_PROBE_TIMEOUT,
            max_pooled_peers: MAX_RESILIENT_POOLED_PEERS,
        }
    }

    pub fn with_liveness_timeout(mut self, liveness_timeout: Duration) -> Self {
        self.liveness_timeout = liveness_timeout;
        self
    }

    /// Open a bidirectional stream to `peer_id`, reusing a pooled connection only if it passes
    /// the bounded liveness check; otherwise explicitly closing any dead handle and dialing
    /// through `relay_only_endpoint_addr`.
    pub async fn open_bi_relay_first(
        &self,
        peer_id: EndpointId,
        relay_url: RelayUrl,
    ) -> Result<(SendStream, RecvStream), DialerError> {
        self.open_bi_addr(relay_only_endpoint_addr(peer_id, relay_url))
            .await
    }

    /// Open a bidirectional stream to `addr`, reusing a pooled connection for `addr.id` only if
    /// it passes the bounded liveness check; otherwise explicitly closing any stale handle and
    /// dialing `addr`.
    pub async fn open_bi_addr(
        &self,
        addr: EndpointAddr,
    ) -> Result<(SendStream, RecvStream), DialerError> {
        let peer_id = addr.id;
        if let Some(stream) = self.try_reuse_live(peer_id).await {
            return Ok(stream);
        }
        let conn = self.connect_addr(addr).await?;
        timeout(self.liveness_timeout, conn.open_bi())
            .await
            .map_err(|_| DialerError::LivenessTimedOut)?
            .map_err(|_| DialerError::StreamOpenFailed)
    }

    /// Explicitly close and remove any pooled connection for `peer_id` (e.g., on quarantine).
    pub async fn evict_peer(&self, peer_id: EndpointId) {
        let existing = {
            let mut guard = self.connections.lock().await;
            guard.remove(&peer_id)
        };
        if let Some(conn) = existing {
            conn.close(LIVENESS_CLOSE_CODE.into(), LIVENESS_CLOSE_REASON);
        }
    }

    async fn try_reuse_live(&self, peer_id: EndpointId) -> Option<(SendStream, RecvStream)> {
        let existing = {
            let guard = self.connections.lock().await;
            guard.get(&peer_id).cloned()
        }?;

        if existing.close_reason().is_some() {
            self.evict_and_close(peer_id, &existing).await;
            return None;
        }

        match timeout(self.liveness_timeout, existing.open_bi()).await {
            Ok(Ok(stream)) => Some(stream),
            Ok(Err(_)) | Err(_) => {
                // Explicitly close so Iroh tears down the stale path before we re-dial.
                self.evict_and_close(peer_id, &existing).await;
                None
            }
        }
    }

    async fn evict_and_close(&self, peer_id: EndpointId, conn: &Connection) {
        conn.close(LIVENESS_CLOSE_CODE.into(), LIVENESS_CLOSE_REASON);
        let mut guard = self.connections.lock().await;
        if let Some(current) = guard.get(&peer_id)
            && current.stable_id() == conn.stable_id()
        {
            guard.remove(&peer_id);
        }
    }

    async fn connect_addr(&self, addr: EndpointAddr) -> Result<Connection, DialerError> {
        let peer_id = addr.id;
        let conn = self
            .endpoint
            .connect(addr, &self.alpn)
            .await
            .map_err(|_| DialerError::ConnectFailed)?;
        let mut guard = self.connections.lock().await;
        if guard.len() >= self.max_pooled_peers
            && !guard.contains_key(&peer_id)
            && let Some(evict_id) = guard.keys().next().copied()
            && let Some(old_conn) = guard.remove(&evict_id)
        {
            old_conn.close(LIVENESS_CLOSE_CODE.into(), LIVENESS_CLOSE_REASON);
        }
        guard.insert(peer_id, conn.clone());
        Ok(conn)
    }

    pub async fn pooled_peer_count(&self) -> usize {
        self.connections.lock().await.len()
    }
}

/// One single-use, time-bounded device enrollment link code (no private key copying).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DeviceLinkCode {
    pub token: String,
    pub member_id: String,
    pub issuer_device_key: String,
    pub issued_at_secs: u64,
    pub expires_at_secs: u64,
    pub redeemed_by_device_key: Option<String>,
}

/// Fail-closed errors for single-use device enrollment link codes.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum LinkCodeError {
    EmptyIdentity,
    UnknownCode,
    Expired,
    AlreadyRedeemed,
    MemberRevoked,
    DeviceLimitExceeded,
}

impl std::fmt::Display for LinkCodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyIdentity => f.write_str("member or device identity must be non-empty"),
            Self::UnknownCode => f.write_str("device link code is unknown"),
            Self::Expired => f.write_str("device link code has expired"),
            Self::AlreadyRedeemed => f.write_str("device link code was already redeemed"),
            Self::MemberRevoked => f.write_str("member or issuing device has been revoked"),
            Self::DeviceLimitExceeded => f.write_str("member device enrollment limit exceeded"),
        }
    }
}

impl std::error::Error for LinkCodeError {}

/// Multi-device member enrollment registry where every machine/browser keeps its own uncopied
/// Ed25519 key and links to a shared member principal via short-lived single-use codes.
#[derive(Clone, Debug, Default)]
pub struct DeviceEnrollmentRegistry {
    codes: BTreeMap<String, DeviceLinkCode>,
    member_devices: BTreeMap<String, BTreeSet<String>>,
    revoked_members: BTreeSet<String>,
    revoked_devices: BTreeSet<String>,
}

impl DeviceEnrollmentRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register the initial bootstrap device key for `member_id`.
    pub fn enroll_bootstrap_device(
        &mut self,
        member_id: &str,
        device_key: &str,
    ) -> Result<(), LinkCodeError> {
        if member_id.is_empty() || device_key.is_empty() {
            return Err(LinkCodeError::EmptyIdentity);
        }
        if self.revoked_members.contains(member_id) {
            return Err(LinkCodeError::MemberRevoked);
        }
        let devices = self
            .member_devices
            .entry(member_id.to_string())
            .or_default();
        if devices.len() >= MAX_DEVICES_PER_MEMBER && !devices.contains(device_key) {
            return Err(LinkCodeError::DeviceLimitExceeded);
        }
        devices.insert(device_key.to_string());
        Ok(())
    }

    /// Issue a single-use 10-minute link code from an enrolled device to attach a new device.
    pub fn issue_link_code(
        &mut self,
        member_id: &str,
        issuer_device_key: &str,
        nonce: &[u8; 32],
        issued_at_secs: u64,
    ) -> Result<DeviceLinkCode, LinkCodeError> {
        if member_id.is_empty() || issuer_device_key.is_empty() {
            return Err(LinkCodeError::EmptyIdentity);
        }
        if self.revoked_members.contains(member_id)
            || self.revoked_devices.contains(issuer_device_key)
        {
            return Err(LinkCodeError::MemberRevoked);
        }
        let enrolled = self
            .member_devices
            .get(member_id)
            .is_some_and(|set| set.contains(issuer_device_key));
        if !enrolled {
            return Err(LinkCodeError::MemberRevoked);
        }
        let digest = derive_link_token_hex(member_id, issuer_device_key, nonce, issued_at_secs);
        let token = format!("{LINK_CODE_PREFIX}{digest}");
        let code = DeviceLinkCode {
            token: token.clone(),
            member_id: member_id.to_string(),
            issuer_device_key: issuer_device_key.to_string(),
            issued_at_secs,
            expires_at_secs: issued_at_secs.saturating_add(DEVICE_LINK_CODE_TTL_SECS),
            redeemed_by_device_key: None,
        };
        self.codes.insert(token, code.clone());
        Ok(code)
    }

    /// Redeem `token` once before expiry to bind `new_device_key` to the issuing member.
    pub fn redeem_link_code(
        &mut self,
        token: &str,
        new_device_key: &str,
        now_secs: u64,
    ) -> Result<String, LinkCodeError> {
        if new_device_key.is_empty() {
            return Err(LinkCodeError::EmptyIdentity);
        }
        let entry = self
            .codes
            .get_mut(token)
            .ok_or(LinkCodeError::UnknownCode)?;
        if self.revoked_members.contains(&entry.member_id)
            || self.revoked_devices.contains(&entry.issuer_device_key)
        {
            return Err(LinkCodeError::MemberRevoked);
        }
        if entry.redeemed_by_device_key.is_some() {
            return Err(LinkCodeError::AlreadyRedeemed);
        }
        if now_secs > entry.expires_at_secs {
            return Err(LinkCodeError::Expired);
        }
        let devices = self
            .member_devices
            .entry(entry.member_id.clone())
            .or_default();
        if devices.len() >= MAX_DEVICES_PER_MEMBER && !devices.contains(new_device_key) {
            return Err(LinkCodeError::DeviceLimitExceeded);
        }
        devices.insert(new_device_key.to_string());
        entry.redeemed_by_device_key = Some(new_device_key.to_string());
        Ok(entry.member_id.clone())
    }

    /// Revoke a member principal, blocking all future redemptions and authorizations.
    pub fn revoke_member(&mut self, member_id: &str) {
        self.revoked_members.insert(member_id.to_string());
    }

    /// Revoke one lost/compromised device key without revoking the member's other devices.
    pub fn revoke_device(&mut self, member_id: &str, device_key: &str) {
        self.revoked_devices.insert(device_key.to_string());
        if let Some(devices) = self.member_devices.get_mut(member_id) {
            devices.remove(device_key);
        }
    }

    pub fn is_device_authorized(&self, member_id: &str, device_key: &str) -> bool {
        !self.revoked_members.contains(member_id)
            && !self.revoked_devices.contains(device_key)
            && self
                .member_devices
                .get(member_id)
                .is_some_and(|devices| devices.contains(device_key))
    }

    pub fn has_enrolled_devices(&self, member_id: &str) -> bool {
        self.member_devices
            .get(member_id)
            .is_some_and(|devices| !devices.is_empty())
    }

    pub fn is_revoked(&self, member_id: &str, device_key: &str) -> bool {
        self.revoked_members.contains(member_id) || self.revoked_devices.contains(device_key)
    }

    pub fn active_code_count(&self, now_secs: u64) -> usize {
        self.codes
            .values()
            .filter(|code| {
                code.redeemed_by_device_key.is_none()
                    && now_secs <= code.expires_at_secs
                    && !self.revoked_members.contains(&code.member_id)
                    && !self.revoked_devices.contains(&code.issuer_device_key)
            })
            .count()
    }

    pub fn total_code_count(&self) -> usize {
        self.codes.len()
    }
}

fn derive_link_token_hex(
    member_id: &str,
    issuer_device_key: &str,
    nonce: &[u8; 32],
    issued_at_secs: u64,
) -> String {
    let mut payload =
        Vec::with_capacity(LINK_CODE_DOMAIN.len() + member_id.len() + issuer_device_key.len() + 48);
    payload.extend_from_slice(LINK_CODE_DOMAIN);
    payload.extend_from_slice(&(member_id.len() as u64).to_le_bytes());
    payload.extend_from_slice(member_id.as_bytes());
    payload.extend_from_slice(&(issuer_device_key.len() as u64).to_le_bytes());
    payload.extend_from_slice(issuer_device_key.as_bytes());
    payload.extend_from_slice(&issued_at_secs.to_le_bytes());
    payload.extend_from_slice(nonce);
    crate::memo_archive::blake3_hash_hex(&payload)
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::SecretKey;

    #[test]
    fn relay_only_endpoint_addr_strips_direct_ips_and_pins_relay()
    -> Result<(), Box<dyn std::error::Error>> {
        let key = SecretKey::from_bytes(&[7u8; 32]);
        let peer_id = key.public();
        let relay: RelayUrl = "https://relay.onix.computer".parse()?;
        let addr = relay_only_endpoint_addr(peer_id, relay.clone());
        assert_eq!(addr.id, peer_id);
        assert_eq!(addr.ip_addrs().count(), 0);
        let relays: Vec<&RelayUrl> = addr.relay_urls().collect();
        assert_eq!(relays, vec![&relay]);
        Ok(())
    }

    #[test]
    fn device_link_codes_are_single_use_ten_minute_ttl_and_revocation_aware()
    -> Result<(), LinkCodeError> {
        let mut reg = DeviceEnrollmentRegistry::new();
        reg.enroll_bootstrap_device("britton", "ed25519:britton-desktop")?;

        let code = reg.issue_link_code("britton", "ed25519:britton-desktop", &[0xAB; 32], 1_000)?;
        assert!(code.token.starts_with(LINK_CODE_PREFIX));
        assert_eq!(code.expires_at_secs, 1_600);

        // Redeem once within 10-minute TTL succeeds.
        let member = reg.redeem_link_code(&code.token, "ed25519:aspen3", 1_599)?;
        assert_eq!(member, "britton");
        assert!(reg.is_device_authorized("britton", "ed25519:aspen3"));

        // Replay fails closed.
        assert_eq!(
            reg.redeem_link_code(&code.token, "ed25519:leviathan", 1_599),
            Err(LinkCodeError::AlreadyRedeemed)
        );

        // Expired code fails closed.
        let exp_code = reg.issue_link_code("britton", "ed25519:aspen3", &[0xCD; 32], 2_000)?;
        assert_eq!(
            reg.redeem_link_code(&exp_code.token, "ed25519:leviathan", 2_601),
            Err(LinkCodeError::Expired)
        );

        // Revoking a compromised device does not revoke the member's other devices.
        reg.revoke_device("britton", "ed25519:aspen3");
        assert!(!reg.is_device_authorized("britton", "ed25519:aspen3"));
        assert!(reg.is_device_authorized("britton", "ed25519:britton-desktop"));

        // Revoking the member blocks everything.
        reg.revoke_member("britton");
        assert!(!reg.is_device_authorized("britton", "ed25519:britton-desktop"));
        Ok(())
    }
}
