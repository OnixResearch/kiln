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
            return Err(reason);
        }

        if let Err(err) = self
            .snapshotter
            .begin_cursor(log_index, record.fencing_token)
        {
            let reason = format!("begin sqlite applied cursor at index {log_index} failed: {err}");
            guard.last_apply_error = Some(reason.clone());
            guard.apply_halted = Some(reason.clone());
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
            guard.last_apply_error = Some(reason.clone());
            guard.apply_halted = Some(reason.clone());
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
        self.snapshotter
            .write_cursor(last_included_index, image.last_applied_fencing_token)
            .map_err(|err| err.to_string())?;
        guard.sqlite_cursor_index = guard.sqlite_cursor_index.max(last_included_index);
        guard.last_applied_token = guard
            .last_applied_token
            .max(image.last_applied_fencing_token);
        guard.applied_total = guard.applied_total.max(image.applied_total);
        if image.term_fence.is_some() {
            guard.latest_term_fence = image.term_fence;
        }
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
            listener,
        } = settings;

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

        let mut all_peers = peers;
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
        if let Ok(guard) = self.state_machine.state.lock()
            && let Some(reason) = &guard.apply_halted
        {
            return Err(CommitRefusal::ApplyHalted {
                reason: reason.clone(),
            });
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
        if proof.term < t.term || (current_fence > 0 && proof.token < current_fence) {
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
}
