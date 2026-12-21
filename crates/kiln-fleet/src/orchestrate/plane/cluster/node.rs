//! Live multi-node voter wrapping Aspen's [`molten_raft_runtime::RaftNode`]
//! (Iroh QUIC mutual-authenticated peer transport + Redb atomic ACID log/snapshot
//! store + `molten-raft-core` Pre-Vote, disk-loss rebuild, and §3.10
//! `TransferLeadership`).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::net::{SocketAddr, TcpListener};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use molten_raft_runtime::{
    BootstrapMode, RaftNode as MoltenRaftNode, RaftNodeConfig, RaftStateMachine, RedbRaftStore,
    RuntimeError,
};
use serde::{Deserialize, Serialize};

use super::fence::{
    ClusterCommit, ClusterCommitReceipt, CommitAuthority, CommitIntent, CommitRecord,
    CommitRefusal, CommittedEntry, LeaderFence, MAX_COMMIT_BODY_BYTES, VerifiedLeaderFence,
    fencing_token_term, issue_leader_fence_from_receipt,
};
use super::storage::SnapshotImage;
use super::wire::ClusterKey;
use super::{
    AppliedCommit, ClusterSettings, ClusterTelemetry, RaftClusterError, RejectedCommit,
    ReplicaApplier, ReplicaSnapshotter,
};
use crate::orchestrate::runner::cycle::molten_coord::KilnRaftIdentity;

const PLANE_GROUP: &str = "kiln-fleet-unified-plane";
const COMMIT_RECORD_SCHEMA: &str = "kiln.fleet.plane-commit-record.v1";
const MAX_APPLIED_HISTORY: usize = 64;
const MAX_REJECTED_COMMITS: usize = 64;

#[derive(Clone, Debug, Serialize, Deserialize)]
struct WireResponse {
    status: u16,
    body: serde_json::Value,
    html: Option<String>,
    text: Option<String>,
    sse: Option<String>,
    location: Option<String>,
    etag: Option<String>,
    extra_headers: Vec<(String, String)>,
}

impl From<&crate::http::Response> for WireResponse {
    fn from(resp: &crate::http::Response) -> Self {
        Self {
            status: resp.status,
            body: resp.body.clone(),
            html: resp.html.clone(),
            text: resp.text.clone(),
            sse: resp.sse.clone(),
            location: resp.location.clone(),
            etag: resp.etag.clone(),
            extra_headers: resp.extra_headers.clone(),
        }
    }
}

impl From<WireResponse> for crate::http::Response {
    fn from(resp: WireResponse) -> Self {
        Self {
            status: resp.status,
            body: resp.body,
            html: resp.html,
            text: resp.text,
            sse: resp.sse,
            location: resp.location,
            etag: resp.etag,
            extra_headers: resp.extra_headers,
        }
    }
}

#[derive(Debug)]
struct ApplyState {
    sqlite_cursor_index: u64,
    last_applied_token: u64,
    applied_total: u64,
    applied: VecDeque<AppliedCommit>,
    rejected: VecDeque<RejectedCommit>,
    apply_halted: Option<String>,
    latest_term_fence: Option<LeaderFence>,
    last_apply_error: Option<String>,
}

struct KilnStateMachine {
    applier: ReplicaApplier,
    snapshotter: ReplicaSnapshotter,
    max_snapshot_bytes: usize,
    /// Lock-free halt indicator read by [`RaftNode::verify_leader`] so calling
    /// `is_commit_authority()` / `verify_leader()` from inside `apply_replicated`
    /// never re-enters `self.state.lock()` on the apply thread.
    apply_halted_flag: AtomicBool,
    /// Leaf lock storing the halt diagnostic string (NEVER held across `applier`
    /// or `snapshotter` callbacks) so `verify_leader` can report the halt reason
    /// without touching `self.state`.
    apply_halted_reason: Mutex<Option<String>>,
    state: Mutex<ApplyState>,
}

impl KilnStateMachine {
    fn new(
        applier: ReplicaApplier,
        snapshotter: ReplicaSnapshotter,
        max_snapshot_bytes: usize,
        initial_cursor_index: u64,
        initial_cursor_token: u64,
    ) -> Self {
        Self {
            applier,
            snapshotter,
            max_snapshot_bytes,
            apply_halted_flag: AtomicBool::new(false),
            apply_halted_reason: Mutex::new(None),
            state: Mutex::new(ApplyState {
                sqlite_cursor_index: initial_cursor_index,
                last_applied_token: initial_cursor_token,
                applied_total: 0,
                applied: VecDeque::new(),
                rejected: VecDeque::new(),
                apply_halted: None,
                latest_term_fence: None,
                last_apply_error: None,
            }),
        }
    }

    fn latch_halt(&self, guard: &mut ApplyState, reason: String) {
        guard.last_apply_error = Some(reason.clone());
        guard.apply_halted = Some(reason.clone());
        if let Ok(mut reason_guard) = self.apply_halted_reason.lock() {
            *reason_guard = Some(reason);
        }
        self.apply_halted_flag.store(true, Ordering::Release);
    }

    fn clear_halt(&self, guard: &mut ApplyState) {
        guard.apply_halted = None;
        guard.last_apply_error = None;
        if let Ok(mut reason_guard) = self.apply_halted_reason.lock() {
            *reason_guard = None;
        }
        self.apply_halted_flag.store(false, Ordering::Release);
    }

    fn halted_reason_lockfree(&self) -> Option<String> {
        if !self.apply_halted_flag.load(Ordering::Acquire) {
            return None;
        }
        let reason = self
            .apply_halted_reason
            .lock()
            .ok()
            .and_then(|guard| guard.clone())
            .unwrap_or_else(|| "replica apply halted".to_owned());
        Some(reason)
    }

    fn applied_commits(&self) -> Result<Vec<AppliedCommit>, RaftClusterError> {
        let guard = self
            .state
            .lock()
            .map_err(|_| RaftClusterError::Poisoned("apply state"))?;
        Ok(guard.applied.iter().cloned().collect())
    }

    fn record_term_fence(&self, fence: &LeaderFence) {
        if let Ok(mut guard) = self.state.lock() {
            guard.latest_term_fence = Some(fence.clone());
        }
    }
}

impl RaftStateMachine for KilnStateMachine {
    fn apply(
        &self,
        log_index: u64,
        term: u64,
        _fencing_token: u64,
        payload: &[u8],
    ) -> Result<Vec<u8>, String> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| "replica apply state lock poisoned".to_owned())?;

        if let Some(halted) = &guard.apply_halted {
            return Err(format!("replica apply halted: {halted}"));
        }

        let record: CommitRecord = serde_json::from_slice(payload)
            .map_err(|err| format!("decode commit record at {log_index}: {err}"))?;
        let record_ref = record
            .record_ref()
            .map_err(|err| format!("hash commit record at {log_index}: {err}"))?;

        if log_index <= guard.sqlite_cursor_index {
            // Crash-window idempotency: SQLite already durably committed this log index
            // before restart, so skip re-executing the mutation against SQLite.
            guard.last_applied_token = guard.last_applied_token.max(record.fencing_token);
            return Ok(Vec::new());
        }

        if fencing_token_term(record.fencing_token) != term {
            let reason = format!(
                "commit fence term {} does not match Raft commit term {term}",
                fencing_token_term(record.fencing_token)
            );
            push_bounded(
                &mut guard.rejected,
                RejectedCommit {
                    log_index,
                    term,
                    record_ref,
                    reason: reason.clone(),
                },
                MAX_REJECTED_COMMITS,
            );
            self.latch_halt(&mut guard, reason.clone());
            return Err(reason);
        }

        if record.fencing_token < guard.last_applied_token {
            let reason = format!(
                "commit fence {} regresses below last applied fence {}",
                record.fencing_token, guard.last_applied_token
            );
            push_bounded(
                &mut guard.rejected,
                RejectedCommit {
                    log_index,
                    term,
                    record_ref,
                    reason: reason.clone(),
                },
                MAX_REJECTED_COMMITS,
            );
            self.latch_halt(&mut guard, reason.clone());
            return Err(reason);
        }

        if let Err(err) = self
            .snapshotter
            .begin_cursor(log_index, record.fencing_token)
        {
            let reason = format!("begin sqlite applied cursor at index {log_index} failed: {err}");
            self.latch_halt(&mut guard, reason.clone());
            return Err(reason);
        }

        let authority = CommitAuthority::committed(CommittedEntry {
            log_index,
            term,
            fencing_token: record.fencing_token,
        });
        let response = self.applier.apply(authority, &record);

        if let Err(err) = self
            .snapshotter
            .write_cursor(log_index, record.fencing_token)
        {
            let reason = format!("commit sqlite applied cursor at index {log_index} failed: {err}");
            self.latch_halt(&mut guard, reason.clone());
            return Err(reason);
        }

        guard.sqlite_cursor_index = log_index;
        guard.last_applied_token = guard.last_applied_token.max(record.fencing_token);
        guard.applied_total = guard.applied_total.saturating_add(1);
        push_bounded(
            &mut guard.applied,
            AppliedCommit {
                log_index,
                term,
                fencing_token: record.fencing_token,
                record_ref,
                leader_node: record.leader_node,
                intent: record.intent.summary(),
                status: response.status,
            },
            MAX_APPLIED_HISTORY,
        );

        let wire = WireResponse::from(&response);
        serde_json::to_vec(&wire).map_err(|err| format!("encode apply response: {err}"))
    }

    fn create_snapshot(&self) -> Result<Vec<u8>, String> {
        let guard = self
            .state
            .lock()
            .map_err(|_| "replica apply state lock poisoned".to_owned())?;
        if let Some(halted) = &guard.apply_halted {
            return Err(format!(
                "cannot create snapshot while replica apply is halted: {halted}"
            ));
        }
        let payloads = self.snapshotter.create().map_err(|err| err.to_string())?;
        let image = SnapshotImage::seal_with_limit(
            payloads,
            guard.last_applied_token,
            guard.applied_total,
            guard.latest_term_fence.clone(),
            self.max_snapshot_bytes,
        )
        .map_err(|err| err.to_string())?;
        image.to_bytes().map_err(|err| err.to_string())
    }

    fn install_snapshot(
        &self,
        last_included_index: u64,
        _last_included_term: u64,
        bytes: &[u8],
    ) -> Result<(), String> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| "replica apply state lock poisoned".to_owned())?;
        let image = SnapshotImage::from_bytes(bytes, self.max_snapshot_bytes)
            .map_err(|err| err.to_string())?;
        self.snapshotter
            .install(&image)
            .map_err(|err| err.to_string())?;
        if let Err(err) = self
            .snapshotter
            .write_cursor(last_included_index, image.last_applied_fencing_token)
        {
            let reason = format!(
                "write sqlite applied cursor after snapshot install at index {last_included_index} failed: {err}"
            );
            self.latch_halt(&mut guard, reason.clone());
            return Err(reason);
        }
        guard.sqlite_cursor_index = guard.sqlite_cursor_index.max(last_included_index);
        guard.last_applied_token = guard
            .last_applied_token
            .max(image.last_applied_fencing_token);
        guard.applied_total = guard.applied_total.max(image.applied_total);
        if image.term_fence.is_some() {
            guard.latest_term_fence = image.term_fence;
        }
        self.clear_halt(&mut guard);
        Ok(())
    }
}

fn push_bounded<T>(queue: &mut VecDeque<T>, item: T, limit: usize) {
    while queue.len() >= limit {
        let _ = queue.pop_front();
    }
    queue.push_back(item);
}

/// Live cluster voter powered directly by Aspen's [`molten_raft_runtime::RaftNode`].
pub(super) struct RaftNode {
    node_id: String,
    peer_ids: BTreeSet<String>,
    peer_api_urls: BTreeMap<String, String>,
    iroh_secret_key_path: Option<std::path::PathBuf>,
    cluster_key: ClusterKey,
    commit_timeout: Duration,
    molten: MoltenRaftNode,
    state_machine: Arc<KilnStateMachine>,
    runtime: tokio::runtime::Runtime,
    forward_replay_cache: Mutex<super::forward::ForwardReplayCache>,
    proposal_seq: AtomicU64,
    shutdown: AtomicBool,
    _reserved_listener: Option<TcpListener>,
}

impl std::fmt::Debug for RaftNode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RaftNode")
            .field("node_id", &self.node_id)
            .field("local_addr", &self.molten.local_addr())
            .finish()
    }
}

impl RaftNode {
    pub(super) fn start(
        settings: ClusterSettings,
        applier: ReplicaApplier,
        snapshotter: ReplicaSnapshotter,
    ) -> Result<Self, RaftClusterError> {
        let ClusterSettings {
            node_id,
            listen,
            peers,
            peer_api_urls,
            iroh_secret_key_path,
            cluster_key,
            tick,
            commit_timeout,
            state_dir,
            snapshot_threshold_entries,
            max_snapshot_bytes,
            bootstrap,
            preferred_leader,
            member_roles,
            listener,
        } = settings;

        let local_role = member_roles
            .get(&node_id)
            .copied()
            .unwrap_or(super::MemberRole::Voter);
        if !local_role.counts_for_quorum() {
            return Err(RaftClusterError::InvalidConfig(format!(
                "local node {node_id:?} has non-voting role {:?}; molten-raft-runtime live node startup currently requires a voting member",
                local_role
            )));
        }

        let peer_ids: BTreeSet<String> = peers.keys().cloned().collect();
        let peer_api_urls: BTreeMap<String, String> = peer_api_urls
            .into_iter()
            .map(|(id, url)| Ok((id, super::normalize_peer_api_url(&url)?)))
            .collect::<Result<_, RaftClusterError>>()?;

        // Check whether Redb already contains persisted Raft hard state before starting.
        let has_persisted_state = match &state_dir {
            Some(dir) => RedbRaftStore::has_persisted_state(dir)
                .map_err(|err| RaftClusterError::Io(err.to_string()))?,
            None => false,
        };

        let (initial_cursor_index, initial_cursor_token) = if !has_persisted_state {
            let has_existing = snapshotter.has_existing_state()?;
            let (cursor_index, _) = snapshotter.read_cursor()?;
            if bootstrap {
                snapshotter.reset_cursor()?;
                (0, 0)
            } else if has_existing || cursor_index > 0 {
                return Err(RaftClusterError::InvalidConfig(
                    "local SQLite store already has state or a non-zero Raft apply cursor while Raft state is at genesis; pass --cluster-bootstrap on the single designated seed node or start from an empty database on followers".to_owned(),
                ));
            } else {
                (0, 0)
            }
        } else {
            snapshotter.read_cursor()?
        };

        let state_machine = Arc::new(KilnStateMachine::new(
            applier,
            snapshotter,
            max_snapshot_bytes,
            initial_cursor_index,
            initial_cursor_token,
        ));

        let listen_addr = match &listener {
            Some(bound) => bound
                .local_addr()
                .map_err(|err| RaftClusterError::Io(format!("listener address: {err}")))?,
            None => listen,
        };

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .max_blocking_threads(crate::service::net::DEFAULT_RAFT_MAX_BLOCKING_THREADS)
            .thread_keep_alive(std::time::Duration::from_secs(
                crate::service::net::DEFAULT_BLOCKING_KEEP_ALIVE_SECS,
            ))
            .thread_name(format!("kiln-molten-raft-{node_id}"))
            .enable_all()
            .build()
            .map_err(|err| RaftClusterError::Io(format!("build raft tokio runtime: {err}")))?;

        let mut all_peers: BTreeMap<String, SocketAddr> = peers
            .into_iter()
            .filter(|(id, _)| {
                member_roles
                    .get(id)
                    .copied()
                    .unwrap_or(super::MemberRole::Voter)
                    .counts_for_quorum()
            })
            .collect();
        all_peers.insert(node_id.clone(), listen_addr);

        let config = RaftNodeConfig {
            group_name: PLANE_GROUP.to_owned(),
            command_schema: COMMIT_RECORD_SCHEMA.to_owned(),
            node_id: node_id.clone(),
            listen_addr,
            peers: all_peers,
            key: cluster_key.molten_key().clone(),
            state_dir,
            tick,
            commit_timeout,
            snapshot_threshold: snapshot_threshold_entries,
            preferred_leader,
            bootstrap_mode: BootstrapMode::GenesisSeed { is_seed: bootstrap },
            rebuild_on_empty: false,
        };

        let sm_dyn: Arc<dyn RaftStateMachine> =
            Arc::clone(&state_machine) as Arc<dyn RaftStateMachine>;
        let molten = runtime
            .block_on(MoltenRaftNode::start(config, sm_dyn))
            .map_err(map_runtime_error)?;

        Ok(Self {
            node_id,
            peer_ids,
            peer_api_urls,
            iroh_secret_key_path,
            cluster_key,
            commit_timeout,
            molten,
            state_machine,
            runtime,
            forward_replay_cache: Mutex::new(super::forward::ForwardReplayCache::default()),
            proposal_seq: AtomicU64::new(0),
            shutdown: AtomicBool::new(false),
            _reserved_listener: listener,
        })
    }

    pub(super) fn local_addr(&self) -> SocketAddr {
        self.molten.local_addr()
    }

    pub(super) fn node_id(&self) -> &str {
        &self.node_id
    }

    pub(super) const fn cluster_key(&self) -> &ClusterKey {
        &self.cluster_key
    }

    pub(super) fn has_peer(&self, node_id: &str) -> bool {
        self.peer_ids.contains(node_id)
    }

    pub(super) fn peer_api_url(&self, node_id: &str) -> Option<&str> {
        self.peer_api_urls.get(node_id).map(String::as_str)
    }

    pub(super) fn iroh_secret_key_path(&self) -> Option<&std::path::Path> {
        self.iroh_secret_key_path.as_deref()
    }

    pub(super) fn runtime_handle(&self) -> tokio::runtime::Handle {
        self.runtime.handle().clone()
    }

    pub(super) fn leader_hint(&self) -> Option<String> {
        self.molten.telemetry().leader_id
    }

    pub(super) fn is_leader(&self) -> bool {
        self.molten.telemetry().role == "leader"
    }

    pub(super) fn record_forward_nonce(
        &self,
        forwarding_node_id: &str,
        nonce: &str,
        ts_ms: u64,
        now_ms: u64,
    ) -> Result<(), String> {
        let mut cache = self
            .forward_replay_cache
            .lock()
            .map_err(|_| "cluster forwarding replay cache lock poisoned".to_owned())?;
        cache.check_and_insert(forwarding_node_id, nonce, ts_ms, now_ms)
    }

    pub(super) fn telemetry(&self) -> Result<ClusterTelemetry, RaftClusterError> {
        let t = self.molten.telemetry();
        let leader_fence = build_leader_fence(&t);
        if let Some(fence) = &leader_fence {
            self.state_machine.record_term_fence(fence);
        }
        let guard = self
            .state_machine
            .state
            .lock()
            .map_err(|_| RaftClusterError::Poisoned("apply state"))?;
        let last_error = t.last_error.or_else(|| guard.last_apply_error.clone());
        Ok(ClusterTelemetry {
            enabled: true,
            node_id: t.node_id,
            listen: t.listen,
            voters: t.voters,
            peer_count: t.peer_count,
            quorum_size: t.quorum_size,
            role: t.role,
            lifecycle: t.lifecycle,
            term: t.term,
            leader_id: t.leader_id,
            preferred_leader: t.preferred_leader,
            tick_ms: t.tick_ms,
            commit_index: t.commit_index,
            last_log_index: t.last_log_index,
            has_quorum: t.has_quorum,
            leader_ready: t.leader_ready,
            fencing_token: t.fencing_token,
            highest_fencing_token: t.highest_fencing_token.max(guard.last_applied_token),
            leader_fence,
            applied_commits: guard.applied_total.max(t.applied_commits),
            last_applied_fencing_token: guard.last_applied_token,
            recent_commits: guard.applied.iter().cloned().collect(),
            rejected_commits: guard.rejected.iter().cloned().collect(),
            snapshots_installed: t.snapshots_installed,
            apply_halted: guard.apply_halted.clone(),
            last_error,
            isolated: t.isolated,
            peer_frames_received: t.peer_frames_received,
            peer_frames_rejected: t.peer_frames_rejected,
            peer_frames_dropped: t.peer_frames_dropped,
            frames_unauthenticated: t.frames_unauthenticated,
            leadership_transfers_sent: t.leadership_transfers_sent,
            leadership_transfers_accepted: t.leadership_transfers_accepted,
        })
    }

    pub(super) fn verify_leader(&self) -> Result<VerifiedLeaderFence, CommitRefusal> {
        if self.shutdown.load(Ordering::Acquire) {
            return Err(CommitRefusal::ShuttingDown);
        }
        if let Some(reason) = self.state_machine.halted_reason_lockfree() {
            return Err(CommitRefusal::ApplyHalted { reason });
        }
        let t = self.molten.telemetry();
        if t.role != "leader" {
            return Err(CommitRefusal::NotLeader {
                node_id: t.node_id,
                leader_hint: t.leader_id,
                term: t.term,
            });
        }
        if !t.has_quorum {
            return Err(CommitRefusal::QuorumUnavailable { term: t.term });
        }
        if !t.leader_ready {
            return Err(CommitRefusal::LeaderNotReady { term: t.term });
        }
        let Some(token) = t.fencing_token else {
            return Err(CommitRefusal::LeaderNotReady { term: t.term });
        };
        Ok(VerifiedLeaderFence {
            node_id: self.node_id.clone(),
            term: t.term,
            token,
        })
    }

    pub(super) fn commit(
        &self,
        proof: &VerifiedLeaderFence,
        intent: CommitIntent,
        observed_ms: u64,
    ) -> Result<ClusterCommit, CommitRefusal> {
        if self.shutdown.load(Ordering::Acquire) {
            return Err(CommitRefusal::ShuttingDown);
        }
        if proof.node_id != self.node_id {
            return Err(CommitRefusal::ForeignFence {
                presented_node: proof.node_id.clone(),
                node_id: self.node_id.clone(),
            });
        }
        let t = self.molten.telemetry();
        let current_fence = t.fencing_token.unwrap_or(t.highest_fencing_token);
        if proof.term == 0
            || proof.token == 0
            || proof.term < t.term
            || (current_fence > 0 && proof.token < current_fence)
        {
            return Err(CommitRefusal::StaleFence {
                presented: proof.token,
                current: current_fence.max(t.term << 32),
            });
        }
        if intent.body.len() > MAX_COMMIT_BODY_BYTES {
            return Err(CommitRefusal::CommandTooLarge {
                bytes: intent.body.len(),
                limit: MAX_COMMIT_BODY_BYTES,
            });
        }
        let record = CommitRecord {
            leader_node: self.node_id.clone(),
            fencing_token: proof.token,
            observed_ms,
            intent,
        };
        let record_ref = record
            .record_ref()
            .map_err(|err| CommitRefusal::ProposalRefused {
                reason: err.to_string(),
            })?;
        let payload =
            serde_json::to_vec(&record).map_err(|err| CommitRefusal::ProposalRefused {
                reason: format!("encode commit record: {err}"),
            })?;
        let seq = self
            .proposal_seq
            .fetch_add(1, Ordering::AcqRel)
            .saturating_add(1);
        let request_ref = KilnRaftIdentity::labeled_ref(
            "kiln-fleet-req",
            &format!("{}:{}:{seq}:{record_ref}", self.node_id, proof.term),
        );

        let outcome = self
            .runtime
            .block_on(self.molten.propose_fenced(
                proof.term,
                proof.token,
                request_ref,
                payload,
                self.commit_timeout,
            ))
            .map_err(|err| map_propose_error(err, proof.term))?;

        let wire_resp: WireResponse = serde_json::from_slice(&outcome.response).map_err(|err| {
            CommitRefusal::ApplyHalted {
                reason: format!("decode leader apply response: {err}"),
            }
        })?;
        let term_start_index = outcome.fencing_token & 0xFFFF_FFFF;
        let fence = issue_leader_fence_from_receipt(
            &outcome.leader_node,
            outcome.term,
            term_start_index,
            outcome.fencing_token,
            &outcome.commit_receipt_ref,
        )
        .map_err(|err| CommitRefusal::ProposalRefused {
            reason: err.to_string(),
        })?;
        self.state_machine.record_term_fence(&fence);

        Ok(ClusterCommit {
            receipt: ClusterCommitReceipt {
                leader_node: outcome.leader_node,
                term: outcome.term,
                log_index: outcome.log_index,
                fencing_token: outcome.fencing_token,
                fence_token_ref: fence.token_ref,
                record_ref,
            },
            response: crate::http::Response::from(wire_resp),
        })
    }

    pub(super) fn applied(&self) -> Result<Vec<AppliedCommit>, RaftClusterError> {
        self.state_machine.applied_commits()
    }

    pub(super) fn transfer_leadership(&self, target_id: &str) -> Result<(), RaftClusterError> {
        if self.shutdown.load(Ordering::Acquire) {
            return Err(RaftClusterError::Raft(
                "cluster node is shutting down".to_owned(),
            ));
        }
        if !self.has_peer(target_id) {
            return Err(RaftClusterError::InvalidConfig(format!(
                "leadership transfer target {target_id:?} is not a configured remote voter"
            )));
        }
        self.runtime
            .block_on(self.molten.transfer_leadership(target_id.to_owned()))
            .map_err(map_runtime_error)
    }

    #[cfg(test)]
    pub(super) fn set_isolated(&self, isolated: bool) {
        self.molten.set_isolated(isolated);
    }

    pub(super) fn shutdown(&self) -> Result<(), RaftClusterError> {
        if self.shutdown.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        self.runtime.block_on(self.molten.shutdown());
        Ok(())
    }
}

impl Drop for RaftNode {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

fn build_leader_fence(t: &molten_raft_runtime::RaftTelemetry) -> Option<LeaderFence> {
    let owner = t.leader_id.as_deref()?;
    let token = t.fencing_token?;
    let term_start_index = t.term_start_index?;
    let entry_ref = t.term_start_entry_ref.as_deref()?;
    issue_leader_fence_from_receipt(owner, t.term, term_start_index, token, entry_ref).ok()
}

fn map_runtime_error(err: RuntimeError) -> RaftClusterError {
    match err {
        RuntimeError::Config(msg) => RaftClusterError::InvalidConfig(msg),
        RuntimeError::Storage(msg) | RuntimeError::Transport(msg) => RaftClusterError::Io(msg),
        RuntimeError::Codec(msg) => RaftClusterError::Codec(msg),
        RuntimeError::Unauthenticated(msg) => RaftClusterError::Unauthenticated(msg),
        other => RaftClusterError::Raft(other.to_string()),
    }
}

fn map_propose_error(err: RuntimeError, term: u64) -> CommitRefusal {
    match err {
        RuntimeError::NotLeader {
            node_id,
            term,
            leader_hint,
        } => CommitRefusal::NotLeader {
            node_id,
            leader_hint,
            term,
        },
        RuntimeError::LeaderNotReady { term } => CommitRefusal::LeaderNotReady { term },
        RuntimeError::QuorumUnavailable { term } => CommitRefusal::QuorumUnavailable { term },
        RuntimeError::StaleFence { presented, current } => {
            CommitRefusal::StaleFence { presented, current }
        }
        RuntimeError::UnknownFence { presented, current } => {
            CommitRefusal::UnknownFence { presented, current }
        }
        RuntimeError::LeadershipLost { term, log_index } => {
            CommitRefusal::LeadershipLost { term, log_index }
        }
        RuntimeError::Timeout(_) => CommitRefusal::CommitTimeout { term, log_index: 0 },
        RuntimeError::ShuttingDown => CommitRefusal::ShuttingDown,
        RuntimeError::Apply(reason)
        | RuntimeError::Config(reason)
        | RuntimeError::Storage(reason)
        | RuntimeError::Transport(reason)
        | RuntimeError::Codec(reason)
        | RuntimeError::Unauthenticated(reason) => CommitRefusal::ProposalRefused { reason },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn sample_commit_payload(term: u64, fencing_token: u64) -> Vec<u8> {
        let principal = kiln_fleet_core::multi_user::PrincipalIdentity {
            machine: "britton-desktop".to_owned(),
            user_login: None,
            token_id: None,
            role: kiln_fleet_core::tokens::TokenRole::Admin,
            allowed_repos: vec!["*".to_owned()],
        };
        let intent = CommitIntent::new("POST", "/v1/claims", &principal, b"{}");
        let record = CommitRecord {
            leader_node: "node-a".to_owned(),
            fencing_token,
            observed_ms: 1_770_000_000_000 + term,
            intent,
        };
        serde_json::to_vec(&record).unwrap_or_default()
    }

    #[test]
    fn apply_propagates_begin_cursor_failure_without_advancing_cursor_or_applying() {
        let apply_calls = Arc::new(AtomicUsize::new(0));
        let calls_ref = Arc::clone(&apply_calls);
        let applier = ReplicaApplier::new(move |_auth, _rec| {
            calls_ref.fetch_add(1, Ordering::SeqCst);
            crate::http::Response::new(200, serde_json::json!({ "ok": true }))
        });
        let snapshotter = ReplicaSnapshotter::in_memory().with_durability_hooks(
            || Ok((0, 0)),
            |_idx, _tok| Err(RaftClusterError::Io("disk full on begin_cursor".to_owned())),
            |_idx, _tok| Ok(()),
            || Ok(()),
            || Ok(false),
        );
        let sm = KilnStateMachine::new(applier, snapshotter, 1024 * 1024, 0, 0);
        let term = 1_u64;
        let fencing_token = (term << 32) | 1;
        let payload = sample_commit_payload(term, fencing_token);

        let err = sm.apply(1, term, fencing_token, &payload);
        assert!(
            err.is_err(),
            "begin_cursor failure must return Err instead of swallowing"
        );
        assert_eq!(
            apply_calls.load(Ordering::SeqCst),
            0,
            "applier must not execute when begin_cursor fails"
        );

        let guard = sm.state.lock().expect("state lock");
        assert_eq!(
            guard.sqlite_cursor_index, 0,
            "sqlite_cursor_index must remain unchanged on begin_cursor error"
        );
        assert_eq!(guard.applied_total, 0);
        assert!(
            guard.apply_halted.is_some(),
            "replica must be marked apply_halted after begin_cursor failure"
        );
        assert!(guard.last_apply_error.is_some());
        drop(guard);

        let follow_up = sm.apply(2, term, fencing_token, &payload);
        assert!(
            matches!(follow_up, Err(ref msg) if msg.contains("replica apply halted")),
            "subsequent applies must fail closed once halted: {follow_up:?}"
        );
    }

    #[test]
    fn apply_propagates_write_cursor_failure_without_advancing_cursor_and_halts_replica() {
        let apply_calls = Arc::new(AtomicUsize::new(0));
        let calls_ref = Arc::clone(&apply_calls);
        let applier = ReplicaApplier::new(move |_auth, _rec| {
            calls_ref.fetch_add(1, Ordering::SeqCst);
            crate::http::Response::new(200, serde_json::json!({ "ok": true }))
        });
        let snapshotter = ReplicaSnapshotter::in_memory().with_durability_hooks(
            || Ok((4, (1_u64 << 32) | 1)),
            |_idx, _tok| Ok(()),
            |_idx, _tok| {
                Err(RaftClusterError::Io(
                    "sqlite busy on write_cursor".to_owned(),
                ))
            },
            || Ok(()),
            || Ok(true),
        );
        let term = 1_u64;
        let fencing_token = (term << 32) | 1;
        let sm = KilnStateMachine::new(applier, snapshotter, 1024 * 1024, 4, fencing_token);
        let payload = sample_commit_payload(term, fencing_token);

        let err = sm.apply(5, term, fencing_token, &payload);
        assert!(
            err.is_err(),
            "write_cursor failure must return Err instead of swallowing"
        );
        assert_eq!(apply_calls.load(Ordering::SeqCst), 1);

        let guard = sm.state.lock().expect("state lock");
        assert_eq!(
            guard.sqlite_cursor_index, 4,
            "sqlite_cursor_index must remain at 4 when write_cursor fails at index 5"
        );
        assert_eq!(
            guard.applied_total, 0,
            "applied_total must not increment on write_cursor failure"
        );
        assert!(
            guard.apply_halted.is_some(),
            "replica must be marked apply_halted after write_cursor failure"
        );
        assert!(guard.last_apply_error.is_some());
        drop(guard);

        let follow_up = sm.apply(6, term, fencing_token, &payload);
        assert!(
            matches!(follow_up, Err(ref msg) if msg.contains("replica apply halted")),
            "subsequent applies must fail closed once halted: {follow_up:?}"
        );
    }

    #[test]
    fn apply_fence_mismatch_and_regression_latch_halt_and_block_create_snapshot()
    -> Result<(), String> {
        let applier = ReplicaApplier::new(|_auth, _rec| {
            crate::http::Response::new(200, serde_json::json!({ "ok": true }))
        });
        let sm = KilnStateMachine::new(
            applier.clone(),
            ReplicaSnapshotter::in_memory(),
            1024 * 1024,
            0,
            0,
        );

        // 1. Fence term mismatch (payload carries term 2 token committed in Raft term 1) latches halt.
        let mismatched_payload = sample_commit_payload(2, (2_u64 << 32) | 1);
        let mismatch_err = sm.apply(1, 1, (1_u64 << 32) | 1, &mismatched_payload);
        assert!(mismatch_err.is_err(), "fence term mismatch must fail");
        let snap_err = sm.create_snapshot();
        assert!(
            matches!(snap_err, Err(ref msg) if msg.contains("replica apply is halted")),
            "halted replica must refuse create_snapshot: {snap_err:?}"
        );
        let follow_up = sm.apply(
            2,
            1,
            (1_u64 << 32) | 1,
            &sample_commit_payload(1, (1_u64 << 32) | 1),
        );
        assert!(
            matches!(follow_up, Err(ref msg) if msg.contains("replica apply halted")),
            "subsequent apply after fence mismatch must stay halted: {follow_up:?}"
        );

        // 2. Fence regression below last_applied_token latches halt and blocks create_snapshot.
        let high_token = (2_u64 << 32) | 5;
        let sm2 = KilnStateMachine::new(
            applier,
            ReplicaSnapshotter::in_memory(),
            1024 * 1024,
            2,
            high_token,
        );
        let regressed_token = (2_u64 << 32) | 2;
        let regressed_payload = sample_commit_payload(2, regressed_token);
        let regress_err = sm2.apply(3, 2, regressed_token, &regressed_payload);
        assert!(regress_err.is_err(), "fence regression must fail");
        let snap_err2 = sm2.create_snapshot();
        assert!(
            matches!(snap_err2, Err(ref msg) if msg.contains("replica apply is halted")),
            "halted replica after fence regression must refuse create_snapshot: {snap_err2:?}"
        );
        Ok(())
    }

    #[test]
    fn install_snapshot_clears_halt_on_success_and_latches_halt_on_cursor_failure()
    -> Result<(), String> {
        let applier = ReplicaApplier::new(|_auth, _rec| {
            crate::http::Response::new(200, serde_json::json!({ "ok": true }))
        });
        let fail_cursor = Arc::new(AtomicBool::new(false));
        let fail_cursor_hook = Arc::clone(&fail_cursor);
        let snapshotter = ReplicaSnapshotter::in_memory().with_durability_hooks(
            || Ok((0, 0)),
            |_idx, _tok| Ok(()),
            move |_idx, _tok| {
                if fail_cursor_hook.load(Ordering::SeqCst) {
                    Err(RaftClusterError::Io("cursor write failure".to_owned()))
                } else {
                    Ok(())
                }
            },
            || Ok(()),
            || Ok(false),
        );
        let sm = KilnStateMachine::new(applier, snapshotter, 1024 * 1024, 0, 0);

        // Produce a valid snapshot before halting.
        let valid_snapshot = sm.create_snapshot()?;

        // Halt replica via fence mismatch.
        let bad_payload = sample_commit_payload(3, (3_u64 << 32) | 1);
        assert!(sm.apply(1, 1, (1_u64 << 32) | 1, &bad_payload).is_err());
        assert!(sm.create_snapshot().is_err());

        // Successful install_snapshot clears apply_halted so create_snapshot and apply work again.
        sm.install_snapshot(5, 2, &valid_snapshot)?;
        assert!(sm.create_snapshot().is_ok());

        // Failing write_cursor after snapshotter.install latches apply_halted.
        fail_cursor.store(true, Ordering::SeqCst);
        let err = sm.install_snapshot(6, 2, &valid_snapshot);
        assert!(
            matches!(err, Err(ref msg) if msg.contains("write sqlite applied cursor after snapshot install")),
            "cursor write failure on install_snapshot must fail: {err:?}"
        );
        assert!(
            matches!(sm.create_snapshot(), Err(ref msg) if msg.contains("replica apply is halted")),
            "cursor write failure on install_snapshot must latch apply_halted"
        );
        Ok(())
    }

    #[test]
    fn cluster_settings_member_roles_validate_four_host_learner_and_witness_parity()
    -> Result<(), String> {
        let key = ClusterKey::derive(b"0123456789abcdef0123456789abcdef")
            .map_err(|err| err.to_string())?;
        let listen: SocketAddr = "127.0.0.1:9100"
            .parse()
            .map_err(|err: std::net::AddrParseError| err.to_string())?;
        let mut three_peers = BTreeMap::new();
        for (idx, name) in ["node-b", "node-c", "node-d"].iter().enumerate() {
            let port = 9101_u16 + u16::try_from(idx).map_err(|err| err.to_string())?;
            let addr: SocketAddr = format!("127.0.0.1:{port}")
                .parse()
                .map_err(|err: std::net::AddrParseError| err.to_string())?;
            three_peers.insert((*name).to_owned(), addr);
        }

        // 4 voters (even parity) MUST be rejected.
        let four_voters = ClusterSettings::new("node-a", listen, three_peers.clone(), key.clone());
        assert!(
            four_voters.validate().is_err(),
            "4 voting members (even parity) must be rejected"
        );

        // 4-host fleet with 3 voters + 1 non-voting learner MUST pass!
        let four_host_with_learner =
            ClusterSettings::new("node-a", listen, three_peers.clone(), key.clone())
                .with_member_role("node-d", super::super::MemberRole::Learner);
        four_host_with_learner
            .validate()
            .map_err(|err| err.to_string())?;
        assert_eq!(four_host_with_learner.voters().len(), 3);
        assert_eq!(four_host_with_learner.learners(), vec!["node-d".to_owned()]);

        // 4-host fleet with 2 voters + 1 witness + 1 learner MUST pass!
        let two_voters_witness_learner =
            ClusterSettings::new("node-a", listen, three_peers.clone(), key.clone())
                .with_member_role("node-c", super::super::MemberRole::Witness)
                .with_member_role("node-d", super::super::MemberRole::Learner);
        two_voters_witness_learner
            .validate()
            .map_err(|err| err.to_string())?;
        assert_eq!(two_voters_witness_learner.voters().len(), 3);
        assert_eq!(
            two_voters_witness_learner.witnesses(),
            vec!["node-c".to_owned()]
        );

        // Preferred leader set to a Learner or Witness MUST be rejected.
        let bad_pref_learner = four_host_with_learner.with_preferred_leader("node-d");
        assert!(bad_pref_learner.validate().is_err());
        let bad_pref_witness = two_voters_witness_learner.with_preferred_leader("node-c");
        assert!(bad_pref_witness.validate().is_err());

        // 3 voters + 1 witness = 4 voting members (even parity) MUST be rejected.
        let four_voting_with_witness =
            ClusterSettings::new("node-a", listen, three_peers, key.clone())
                .with_member_role("node-d", super::super::MemberRole::Witness);
        assert!(four_voting_with_witness.validate().is_err());

        // 0 full voters + 3 witnesses MUST be rejected.
        let mut two_peers = BTreeMap::new();
        two_peers.insert(
            "node-b".to_owned(),
            "127.0.0.1:9201"
                .parse()
                .map_err(|err: std::net::AddrParseError| err.to_string())?,
        );
        two_peers.insert(
            "node-c".to_owned(),
            "127.0.0.1:9202"
                .parse()
                .map_err(|err: std::net::AddrParseError| err.to_string())?,
        );
        let all_witnesses = ClusterSettings::new("node-a", listen, two_peers, key)
            .with_member_role("node-a", super::super::MemberRole::Witness)
            .with_member_role("node-b", super::super::MemberRole::Witness)
            .with_member_role("node-c", super::super::MemberRole::Witness);
        assert!(all_witnesses.validate().is_err());
        Ok(())
    }

    #[test]
    fn halted_reason_lockfree_is_reentrant_safe_during_apply_and_tracks_halt_lifecycle()
    -> Result<(), String> {
        let sm_slot: Arc<Mutex<Option<Arc<KilnStateMachine>>>> = Arc::new(Mutex::new(None));
        let sm_slot_applier = Arc::clone(&sm_slot);
        let applier = ReplicaApplier::new(move |_auth, _rec| {
            // Re-enter halted_reason_lockfree() from the SAME thread while
            // KilnStateMachine::apply holds `self.state.lock()`. Must NEVER deadlock!
            if let Ok(slot) = sm_slot_applier.lock()
                && let Some(sm) = slot.as_ref()
            {
                assert!(
                    sm.halted_reason_lockfree().is_none(),
                    "unhalted state machine must report None without taking state mutex"
                );
            }
            crate::http::Response::new(200, serde_json::json!({ "ok": true }))
        });
        let sm = Arc::new(KilnStateMachine::new(
            applier,
            ReplicaSnapshotter::in_memory(),
            1024 * 1024,
            0,
            0,
        ));
        if let Ok(mut slot) = sm_slot.lock() {
            *slot = Some(Arc::clone(&sm));
        }

        let term = 1_u64;
        let token = (term << 32) | 1;
        let ok_payload = sample_commit_payload(term, token);
        sm.apply(1, term, token, &ok_payload)?;
        assert!(sm.halted_reason_lockfree().is_none());

        let valid_snapshot = sm.create_snapshot()?;
        let bad_payload = sample_commit_payload(3, (3_u64 << 32) | 1);
        assert!(sm.apply(2, term, token, &bad_payload).is_err());
        assert!(
            sm.halted_reason_lockfree()
                .is_some_and(|reason| reason.contains("does not match Raft commit term")),
            "lock-free halt reason must expose halt cause"
        );

        sm.install_snapshot(3, 2, &valid_snapshot)?;
        assert!(
            sm.halted_reason_lockfree().is_none(),
            "successful install_snapshot must clear lock-free halt flag"
        );
        Ok(())
    }
}
