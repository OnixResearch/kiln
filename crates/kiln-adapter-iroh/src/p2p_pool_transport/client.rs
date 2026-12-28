use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use iroh::{Endpoint, EndpointAddr, EndpointId, RelayUrl};
use kiln_fleet_core::p2p_builder_pool::{
    EquivocationQuarantine, PoolCreditLedger, QuorumCheckVerdict,
};
use onix_fleet_wire_core::hex::blake3_hash_hex;
use tokio::sync::Mutex;
use tokio::task::JoinSet;
use tokio::time::timeout;

use crate::nat_dialer::{ResilientPeerDialer, relay_only_endpoint_addr};

use super::bao::{BaoBuildDispatchManifest, BaoManifestBuildResult, verify_inline_bao_blobs};
use super::protocol::{
    BuildArtifact, P2pPoolError, P2pPoolErrorCode, P2pPoolRequest, P2pPoolResponse,
    PoolStatusSnapshot, parse_blake3_hex, parse_link_code_error, read_framed_message,
    write_framed_message,
};
use super::{
    DEFAULT_MAX_P2P_POOL_FRAME_BYTES, DEFAULT_P2P_POOL_RPC_TIMEOUT, MIN_QUORUM_DISTINCT_OWNERS,
    P2P_BUILDER_POOL_ALPN,
};

/// Peer dial target supporting both production relay-first NAT rendezvous and direct/loopback
/// addresses (still routed through [`ResilientPeerDialer`] with active 2s liveness eviction).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PeerDialTarget {
    /// Strip direct IPs and rendezvous on `relay_url` first via [`relay_only_endpoint_addr`].
    RelayFirst {
        peer_id: EndpointId,
        relay_url: RelayUrl,
    },
    /// Dial an explicit `EndpointAddr` (e.g., loopback integration tests or private LAN links).
    DirectAddr(EndpointAddr),
}

impl PeerDialTarget {
    pub fn peer_id(&self) -> EndpointId {
        match self {
            Self::RelayFirst { peer_id, .. } => *peer_id,
            Self::DirectAddr(addr) => addr.id,
        }
    }

    pub fn to_endpoint_addr(&self) -> EndpointAddr {
        match self {
            Self::RelayFirst { peer_id, relay_url } => {
                relay_only_endpoint_addr(*peer_id, relay_url.clone())
            }
            Self::DirectAddr(addr) => addr.clone(),
        }
    }
}

/// Builder peer entry used by [`QuorumBuildCoordinator`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PoolPeer {
    pub builder_id: String,
    pub owner_id: String,
    pub target: PeerDialTarget,
}

/// Framed bi-stream RPC client backed by [`ResilientPeerDialer`] on [`P2P_BUILDER_POOL_ALPN`].
#[derive(Clone, Debug)]
pub struct P2pPoolClient {
    dialer: ResilientPeerDialer,
    rpc_timeout: Duration,
    max_frame_bytes: usize,
}

impl P2pPoolClient {
    pub fn new(endpoint: Endpoint) -> Self {
        Self {
            dialer: ResilientPeerDialer::new(endpoint, P2P_BUILDER_POOL_ALPN.to_vec()),
            rpc_timeout: DEFAULT_P2P_POOL_RPC_TIMEOUT,
            max_frame_bytes: DEFAULT_MAX_P2P_POOL_FRAME_BYTES,
        }
    }

    pub fn with_dialer(dialer: ResilientPeerDialer) -> Self {
        Self {
            dialer,
            rpc_timeout: DEFAULT_P2P_POOL_RPC_TIMEOUT,
            max_frame_bytes: DEFAULT_MAX_P2P_POOL_FRAME_BYTES,
        }
    }

    pub fn with_rpc_timeout(mut self, rpc_timeout: Duration) -> Self {
        self.rpc_timeout = rpc_timeout;
        self
    }

    pub fn with_max_frame_bytes(mut self, max_frame_bytes: usize) -> Self {
        self.max_frame_bytes = max_frame_bytes;
        self
    }

    pub fn dialer(&self) -> &ResilientPeerDialer {
        &self.dialer
    }

    pub async fn exchange(
        &self,
        target: &PeerDialTarget,
        request: &P2pPoolRequest,
    ) -> Result<P2pPoolResponse, P2pPoolError> {
        let (mut send, mut recv) = match target {
            PeerDialTarget::RelayFirst { peer_id, relay_url } => {
                self.dialer
                    .open_bi_relay_first(*peer_id, relay_url.clone())
                    .await?
            }
            PeerDialTarget::DirectAddr(addr) => self.dialer.open_bi_addr(addr.clone()).await?,
        };
        timeout(self.rpc_timeout, async {
            write_framed_message(&mut send, request, self.max_frame_bytes).await?;
            send.finish()
                .map_err(|err| P2pPoolError::Transport(err.to_string()))?;
            read_framed_message::<P2pPoolResponse>(&mut recv, self.max_frame_bytes).await
        })
        .await
        .map_err(|_| P2pPoolError::Deadline)?
    }

    pub async fn enroll_redeem(
        &self,
        target: &PeerDialTarget,
        code: &str,
        device_id: &str,
    ) -> Result<String, P2pPoolError> {
        let response = self
            .exchange(
                target,
                &P2pPoolRequest::EnrollRedeem {
                    code: code.to_owned(),
                    device_id: device_id.to_owned(),
                },
            )
            .await?;
        match response {
            P2pPoolResponse::EnrollRedeemed { member_id, .. } => Ok(member_id),
            P2pPoolResponse::Error { code, message } => {
                if code == P2pPoolErrorCode::LinkCodeRejected
                    && let Some(parsed) = parse_link_code_error(&message)
                {
                    return Err(P2pPoolError::LinkCode(parsed));
                }
                Err(P2pPoolError::RemoteError { code, message })
            }
            other => Err(P2pPoolError::InvalidResponse(format!(
                "expected EnrollRedeemed, got {other:?}"
            ))),
        }
    }

    pub async fn build_dispatch(
        &self,
        target: &PeerDialTarget,
        drv_hash: &str,
        drv_path: &str,
        nar_input_bytes: &[u8],
    ) -> Result<BuildArtifact, P2pPoolError> {
        let response = self
            .exchange(
                target,
                &P2pPoolRequest::BuildDispatch {
                    drv_hash: drv_hash.to_owned(),
                    drv_path: drv_path.to_owned(),
                    nar_input_bytes: nar_input_bytes.to_vec(),
                },
            )
            .await?;
        match response {
            P2pPoolResponse::BuildArtifact(artifact) => Ok(artifact),
            P2pPoolResponse::Error { code, message } => {
                Err(P2pPoolError::RemoteError { code, message })
            }
            other => Err(P2pPoolError::InvalidResponse(format!(
                "expected BuildArtifact, got {other:?}"
            ))),
        }
    }

    pub async fn pool_status(
        &self,
        target: &PeerDialTarget,
    ) -> Result<PoolStatusSnapshot, P2pPoolError> {
        let response = self.exchange(target, &P2pPoolRequest::PoolStatus).await?;
        match response {
            P2pPoolResponse::PoolStatus(snapshot) => Ok(snapshot),
            P2pPoolResponse::Error { code, message } => {
                Err(P2pPoolError::RemoteError { code, message })
            }
            other => Err(P2pPoolError::InvalidResponse(format!(
                "expected PoolStatus, got {other:?}"
            ))),
        }
    }

    /// Dispatch a remote Bao CAS build manifest over Iroh P2P QUIC without SSH `nix copy`
    /// and fail-closed verify the returned output manifest digest and inline Bao blob integrity.
    pub async fn dispatch_bao_manifest_build(
        &self,
        target: &PeerDialTarget,
        manifest: &BaoBuildDispatchManifest,
        inline_input_blobs: &BTreeMap<String, Vec<u8>>,
    ) -> Result<BaoManifestBuildResult, P2pPoolError> {
        manifest.validate()?;
        verify_inline_bao_blobs(&manifest.input_entries, inline_input_blobs, "client-input")?;
        let response = self
            .exchange(
                target,
                &P2pPoolRequest::BaoManifestBuildDispatch {
                    manifest: manifest.clone(),
                    inline_input_blobs: inline_input_blobs.clone(),
                },
            )
            .await?;
        match response {
            P2pPoolResponse::BaoManifestBuildResult(result) => {
                result.receipt.validate_for_request(manifest)?;
                verify_inline_bao_blobs(
                    &result.receipt.output_entries,
                    &result.inline_output_blobs,
                    &result.receipt.builder_id,
                )?;
                Ok(result)
            }
            P2pPoolResponse::Error { code, message } => {
                Err(P2pPoolError::RemoteError { code, message })
            }
            other => Err(P2pPoolError::InvalidResponse(format!(
                "expected BaoManifestBuildResult, got {other:?}"
            ))),
        }
    }

    /// Walk a deterministic ranked sequence of `(host_id, PeerDialTarget)` assignments (for
    /// example primary + fallbacks produced by the Liquid Build Dispatcher) over live Iroh P2P
    /// QUIC, failing over automatically when an earlier peer rejects, times out, or fails
    /// integrity verification.
    pub async fn dispatch_bao_manifest_with_fallback(
        &self,
        ranked_targets: &[(String, PeerDialTarget)],
        manifest: &BaoBuildDispatchManifest,
        inline_input_blobs: &BTreeMap<String, Vec<u8>>,
    ) -> Result<(String, BaoManifestBuildResult), P2pPoolError> {
        if ranked_targets.is_empty() {
            return Err(P2pPoolError::InvalidRequest(
                "ranked_targets must be non-empty".to_owned(),
            ));
        }
        manifest.validate()?;
        let mut last_error: Option<P2pPoolError> = None;
        for (host_id, target) in ranked_targets {
            match self
                .dispatch_bao_manifest_build(target, manifest, inline_input_blobs)
                .await
            {
                Ok(result) => {
                    if !host_id.is_empty() && result.receipt.builder_id != *host_id {
                        last_error = Some(P2pPoolError::IdentityMismatch {
                            expected_builder: host_id.clone(),
                            actual_builder: result.receipt.builder_id,
                            expected_owner: String::new(),
                            actual_owner: result.receipt.owner_id,
                        });
                        continue;
                    }
                    return Ok((host_id.clone(), result));
                }
                Err(err) => {
                    last_error = Some(err);
                }
            }
        }
        Err(last_error.unwrap_or_else(|| {
            P2pPoolError::Transport("all ranked Liquid Build peers failed".to_owned())
        }))
    }
}

/// Verified bit-for-bit quorum build outcome returned by [`QuorumBuildCoordinator`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QuorumBuildResult {
    pub artifact: BuildArtifact,
    pub verified_builders: Vec<String>,
    pub blake3_digest: String,
    pub digest_bytes: [u8; 32],
}

/// Zero-trust quorum build coordinator that dispatches derivations to distinct-owner peers over
/// [`ResilientPeerDialer`], verifies bit-for-bit BLAKE3 equality across quorum outputs,
/// immediately quarantines equivocating peers via [`EquivocationQuarantine`], and records
/// fairness credits via [`PoolCreditLedger`].
#[derive(Clone, Debug)]
pub struct QuorumBuildCoordinator {
    client: P2pPoolClient,
    requester_id: String,
    min_distinct_owners: usize,
    quarantine: Arc<Mutex<EquivocationQuarantine>>,
    credit_ledger: Arc<Mutex<PoolCreditLedger>>,
}

impl QuorumBuildCoordinator {
    pub fn new(
        client: P2pPoolClient,
        requester_id: impl Into<String>,
        min_distinct_owners: usize,
    ) -> Result<Self, P2pPoolError> {
        if min_distinct_owners < MIN_QUORUM_DISTINCT_OWNERS {
            return Err(P2pPoolError::InvalidQuorumThreshold {
                requested: min_distinct_owners,
                minimum: MIN_QUORUM_DISTINCT_OWNERS,
            });
        }
        let requester_id = requester_id.into();
        if requester_id.is_empty() {
            return Err(P2pPoolError::InvalidRequest(
                "requester_id must be non-empty".to_owned(),
            ));
        }
        Ok(Self {
            client,
            requester_id,
            min_distinct_owners,
            quarantine: Arc::new(Mutex::new(EquivocationQuarantine::new())),
            credit_ledger: Arc::new(Mutex::new(PoolCreditLedger::new())),
        })
    }

    pub fn client(&self) -> &P2pPoolClient {
        &self.client
    }

    pub async fn is_quarantined(&self, builder_id: &str) -> bool {
        self.quarantine.lock().await.is_quarantined(builder_id)
    }

    pub async fn quarantined_builders(&self) -> Vec<String> {
        self.quarantine
            .lock()
            .await
            .quarantined_builders()
            .iter()
            .cloned()
            .collect()
    }

    pub async fn credit_balance(&self, member_id: &str) -> i64 {
        self.credit_ledger.lock().await.balance(member_id)
    }

    pub async fn quarantine_snapshot(&self) -> EquivocationQuarantine {
        self.quarantine.lock().await.clone()
    }

    pub async fn credit_ledger_snapshot(&self) -> PoolCreditLedger {
        self.credit_ledger.lock().await.clone()
    }

    /// Select `min_distinct_owners` eligible non-quarantined peers with strictly distinct
    /// `owner_id`s and `builder_id`s.
    pub async fn select_quorum_peers(
        &self,
        peers: &[PoolPeer],
    ) -> Result<Vec<PoolPeer>, P2pPoolError> {
        self.select_quorum_peers_with_min(peers, self.min_distinct_owners)
            .await
    }

    /// Select `required` (clamped at least `self.min_distinct_owners`) eligible non-quarantined
    /// peers with strictly distinct `owner_id`s and `builder_id`s.
    pub async fn select_quorum_peers_with_min(
        &self,
        peers: &[PoolPeer],
        required: usize,
    ) -> Result<Vec<PoolPeer>, P2pPoolError> {
        let required = required.max(self.min_distinct_owners);
        let quarantine = self.quarantine.lock().await;
        let mut selected = Vec::with_capacity(required);
        let mut seen_owners = BTreeSet::new();
        let mut seen_builders = BTreeSet::new();
        let mut first_quarantined: Option<String> = None;

        for peer in peers {
            if quarantine.is_quarantined(&peer.builder_id) {
                if first_quarantined.is_none() {
                    first_quarantined = Some(peer.builder_id.clone());
                }
                continue;
            }
            if !seen_builders.insert(peer.builder_id.clone()) {
                continue;
            }
            if !seen_owners.insert(peer.owner_id.clone()) {
                continue;
            }
            selected.push(peer.clone());
            if selected.len() == required {
                break;
            }
        }

        if selected.len() < required {
            if let Some(builder_id) = first_quarantined {
                return Err(P2pPoolError::QuarantinedBuilder { builder_id });
            }
            return Err(P2pPoolError::InsufficientDistinctOwners {
                required,
                available: selected.len(),
            });
        }
        Ok(selected)
    }

    /// Dispatch `(drv_hash, drv_path, nar_input_bytes)` concurrently to distinct-owner peers,
    /// validate every returned artifact's BLAKE3 digest locally, verify bit-for-bit equality
    /// across all quorum outputs, quarantine any equivocating builders immediately, and update
    /// the credit ledger on unanimous match.
    pub async fn dispatch_quorum_build(
        &self,
        peers: &[PoolPeer],
        drv_hash: &str,
        drv_path: &str,
        nar_input_bytes: &[u8],
    ) -> Result<QuorumBuildResult, P2pPoolError> {
        self.dispatch_quorum_build_with_min(
            peers,
            drv_hash,
            drv_path,
            nar_input_bytes,
            self.min_distinct_owners,
        )
        .await
    }

    /// Dispatch `(drv_hash, drv_path, nar_input_bytes)` concurrently to at least
    /// `required.max(self.min_distinct_owners)` distinct-owner peers.
    pub async fn dispatch_quorum_build_with_min(
        &self,
        peers: &[PoolPeer],
        drv_hash: &str,
        drv_path: &str,
        nar_input_bytes: &[u8],
        required: usize,
    ) -> Result<QuorumBuildResult, P2pPoolError> {
        if drv_hash.is_empty() || drv_path.is_empty() {
            return Err(P2pPoolError::InvalidRequest(
                "drv_hash and drv_path must be non-empty".to_owned(),
            ));
        }
        let selected = self.select_quorum_peers_with_min(peers, required).await?;

        let mut join_set = JoinSet::new();
        for (idx, peer) in selected.iter().cloned().enumerate() {
            let client = self.client.clone();
            let hash = drv_hash.to_owned();
            let path = drv_path.to_owned();
            let input = nar_input_bytes.to_vec();
            join_set.spawn(async move {
                let result = client
                    .build_dispatch(&peer.target, &hash, &path, &input)
                    .await;
                (idx, peer, result)
            });
        }

        let mut collected: Vec<(usize, PoolPeer, BuildArtifact, [u8; 32])> =
            Vec::with_capacity(selected.len());
        while let Some(joined) = join_set.join_next().await {
            let (idx, peer, result) = joined
                .map_err(|err| P2pPoolError::Transport(format!("dispatch join error: {err}")))?;
            let artifact = result?;
            if artifact.builder_id != peer.builder_id || artifact.owner_id != peer.owner_id {
                return Err(P2pPoolError::IdentityMismatch {
                    expected_builder: peer.builder_id,
                    actual_builder: artifact.builder_id,
                    expected_owner: peer.owner_id,
                    actual_owner: artifact.owner_id,
                });
            }
            let computed = blake3_hash_hex(&artifact.nar_bytes);
            if computed != artifact.blake3_digest {
                return Err(P2pPoolError::DigestMismatch {
                    builder_id: peer.builder_id,
                    claimed: artifact.blake3_digest,
                    computed,
                });
            }
            let digest_bytes = parse_blake3_hex(&computed).ok_or_else(|| {
                P2pPoolError::InvalidResponse(format!("non-canonical blake3 digest: {computed}"))
            })?;
            collected.push((idx, peer, artifact, digest_bytes));
        }

        collected.sort_by_key(|(idx, _, _, _)| *idx);
        let Some(((_, anchor_peer, anchor_artifact, anchor_digest), rest)) =
            collected.split_first()
        else {
            return Err(P2pPoolError::InsufficientDistinctOwners {
                required: self.min_distinct_owners,
                available: 0,
            });
        };

        let mut verified_builders = Vec::with_capacity(collected.len());
        verified_builders.push(anchor_peer.builder_id.clone());

        let mut evict_endpoints: Vec<EndpointId> = Vec::new();
        {
            let mut quarantine = self.quarantine.lock().await;
            for (_, other_peer, other_artifact, other_digest) in rest {
                match quarantine.verify_pair(
                    &anchor_peer.builder_id,
                    *anchor_digest,
                    &other_peer.builder_id,
                    *other_digest,
                ) {
                    QuorumCheckVerdict::VerifiedBitForBit { output_digest } => {
                        if output_digest != *anchor_digest
                            || other_artifact.nar_bytes != anchor_artifact.nar_bytes
                        {
                            // Defensive double-check on raw NAR bytes.
                            let _ = quarantine.verify_pair(
                                &anchor_peer.builder_id,
                                [0x00; 32],
                                &other_peer.builder_id,
                                [0xFF; 32],
                            );
                            evict_endpoints.push(anchor_peer.target.peer_id());
                            evict_endpoints.push(other_peer.target.peer_id());
                            drop(quarantine);
                            for ep in evict_endpoints {
                                self.client.dialer().evict_peer(ep).await;
                            }
                            return Err(P2pPoolError::EquivocationDetected {
                                builder_a: anchor_peer.builder_id.clone(),
                                builder_b: other_peer.builder_id.clone(),
                            });
                        }
                        verified_builders.push(other_peer.builder_id.clone());
                    }
                    QuorumCheckVerdict::EquivocationDetected {
                        builder_a,
                        builder_b,
                    } => {
                        evict_endpoints.push(anchor_peer.target.peer_id());
                        evict_endpoints.push(other_peer.target.peer_id());
                        drop(quarantine);
                        for ep in evict_endpoints {
                            self.client.dialer().evict_peer(ep).await;
                        }
                        return Err(P2pPoolError::EquivocationDetected {
                            builder_a,
                            builder_b,
                        });
                    }
                    QuorumCheckVerdict::QuarantinedBuilderRejected { builder } => {
                        return Err(P2pPoolError::QuarantinedBuilder {
                            builder_id: builder,
                        });
                    }
                    QuorumCheckVerdict::SameBuilderRejected => {
                        return Err(P2pPoolError::SameBuilderRejected);
                    }
                }
            }
        }

        {
            let mut ledger = self.credit_ledger.lock().await;
            for (_, peer, _, _) in &collected {
                ledger.record_completed_build(&self.requester_id, &peer.owner_id, 1, 1_000);
            }
        }

        let blake3_digest = anchor_artifact.blake3_digest.clone();
        Ok(QuorumBuildResult {
            artifact: anchor_artifact.clone(),
            verified_builders,
            blake3_digest,
            digest_bytes: *anchor_digest,
        })
    }
}
