//! The live TCP voter: listener, per-connection readers, per-peer senders, the
//! logical tick driver, and the state-machine apply thread around one
//! [`NodeCore`].

use std::collections::{BTreeMap, BTreeSet};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel, sync_channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::driver::{
    AppliedCommit, ApplyTask, CommitPoll, LatestSnapshotSlot, NodeCore, OpenNodeCoreConfig,
    PeerChannel, PeerSenders, ReverifiedInstall,
};
use super::fence::{ClusterCommit, CommitIntent, CommitRefusal, VerifiedLeaderFence};
use super::storage::SnapshotImage;
use super::wire::{ClusterKey, FrameRead, FrameReader, PeerFrame, write_frame};
use super::{
    ClusterSettings, ClusterTelemetry, RaftClusterError, ReplicaApplier, ReplicaSnapshotter,
};

const PEER_QUEUE_DEPTH: usize = 1_024;
const ACCEPT_POLL: Duration = Duration::from_millis(5);
const CONNECTION_POLL: Duration = Duration::from_millis(50);
const SENDER_POLL: Duration = Duration::from_millis(50);
const CONNECT_TIMEOUT: Duration = Duration::from_millis(250);
const PEER_WRITE_TIMEOUT: Duration = Duration::from_secs(1);
const SNAPSHOT_TRANSFER_DEADLINE: Duration = Duration::from_secs(30);

#[derive(Debug)]
struct NodeShared {
    node_id: String,
    peer_ids: BTreeSet<String>,
    peer_api_urls: BTreeMap<String, String>,
    local_addr: SocketAddr,
    commit_timeout: Duration,
    tick: Duration,
    cluster_key: ClusterKey,
    applier: ReplicaApplier,
    snapshotter: ReplicaSnapshotter,
    frames_unauthenticated: AtomicU64,
    /// Serializes local store mutations between `apply_loop`, snapshot capture,
    /// and follower snapshot installation. Lock order: `apply_serialize` before
    /// `core` (never acquire `apply_serialize` while holding `core`).
    apply_serialize: Mutex<()>,
    /// Highest log index covered by an installed snapshot; stale queued apply
    /// tasks at or below this floor are skipped.
    snapshot_floor: AtomicU64,
    core: Mutex<NodeCore>,
    changed: Condvar,
    commit_gate: Mutex<()>,
    senders: PeerSenders,
    forward_replay_cache: Mutex<super::forward::ForwardReplayCache>,
    isolated: AtomicBool,
    shutdown: AtomicBool,
    connections: Mutex<Vec<JoinHandle<()>>>,
}

impl NodeShared {
    fn lock_core(&self) -> Result<MutexGuard<'_, NodeCore>, RaftClusterError> {
        self.core
            .lock()
            .map_err(|_| RaftClusterError::Poisoned("replica core"))
    }

    fn is_isolated(&self) -> bool {
        self.isolated.load(Ordering::Acquire)
    }

    fn is_shutdown(&self) -> bool {
        self.shutdown.load(Ordering::Acquire)
    }

    fn telemetry(&self) -> Result<ClusterTelemetry, RaftClusterError> {
        let core = self.lock_core()?;
        let tick_ms = u64::try_from(self.tick.as_millis()).unwrap_or(u64::MAX);
        Ok(core.telemetry(
            self.local_addr.to_string(),
            self.is_isolated(),
            self.frames_unauthenticated.load(Ordering::Acquire),
            tick_ms,
        ))
    }

    fn verify_leader(&self) -> Result<VerifiedLeaderFence, CommitRefusal> {
        let core = self.core.lock().map_err(|_| CommitRefusal::ApplyHalted {
            reason: "replica lock poisoned".to_owned(),
        })?;
        core.verify_leader()
    }

    fn commit(
        &self,
        proof: &VerifiedLeaderFence,
        intent: CommitIntent,
        observed_ms: u64,
    ) -> Result<ClusterCommit, CommitRefusal> {
        let poisoned = || CommitRefusal::ApplyHalted {
            reason: "replica lock poisoned".to_owned(),
        };
        if self.is_shutdown() {
            return Err(CommitRefusal::ShuttingDown);
        }
        let _gate = self.commit_gate.lock().map_err(|_| poisoned())?;
        let deadline = Instant::now()
            .checked_add(self.commit_timeout)
            .ok_or_else(poisoned)?;
        let mut core = self.core.lock().map_err(|_| poisoned())?;
        let pending = core.propose(proof, intent, observed_ms, &self.senders)?;
        self.changed.notify_all();
        loop {
            match core.poll_commit(&pending) {
                CommitPoll::Committed(receipt) => return Ok(*receipt),
                CommitPoll::Failed(refusal) => return Err(refusal),
                CommitPoll::Pending => {}
            }
            if self.is_shutdown() {
                return Err(CommitRefusal::ShuttingDown);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(CommitRefusal::CommitTimeout {
                    term: pending.term(),
                    log_index: pending.log_index(),
                });
            }
            let (guard, _) = self
                .changed
                .wait_timeout(core, remaining)
                .map_err(|_| poisoned())?;
            core = guard;
        }
    }

    fn on_frame(&self, frame: PeerFrame) -> Result<(), RaftClusterError> {
        enum FramePlan {
            Genesis(super::driver::GenesisSeedPlan),
            Install(super::driver::InstallSnapshotPlan),
            Regular,
            Error,
        }

        let plan = {
            let mut core = self.lock_core()?;
            match core.prepare_genesis_seed(&frame) {
                Ok(Some(plan)) => FramePlan::Genesis(plan),
                Ok(None) => match core.prepare_install_snapshot(&frame) {
                    Ok(Some(plan)) => FramePlan::Install(plan),
                    Ok(None) => FramePlan::Regular,
                    Err(err) => {
                        core.note_error(&err);
                        FramePlan::Error
                    }
                },
                Err(err) => {
                    core.note_error(&err);
                    FramePlan::Error
                }
            }
        };

        match plan {
            FramePlan::Error => {
                self.changed.notify_all();
                return Ok(());
            }
            FramePlan::Regular => {
                let snapshot_due = {
                    let mut core = self.lock_core()?;
                    if let Err(err) = core.on_frame(frame, &self.senders) {
                        core.note_error(&err);
                    }
                    core.is_snapshot_ready()
                };
                self.changed.notify_all();
                if snapshot_due && !self.is_shutdown() {
                    self.maybe_capture_snapshot();
                }
                return Ok(());
            }
            FramePlan::Genesis(plan) => {
                let snapshot_due = {
                    let _apply_guard = self
                        .apply_serialize
                        .lock()
                        .map_err(|_| RaftClusterError::Poisoned("apply serialize"))?;
                    let still_valid = {
                        let core = self.lock_core()?;
                        core.reverify_genesis_seed(&plan)
                    };
                    if still_valid {
                        if let Err(err) = self.snapshotter.install(&plan.image).and_then(|()| {
                            self.snapshotter.write_cursor(
                                plan.snapshot_index,
                                plan.image.last_applied_fencing_token,
                            )
                        }) {
                            let mut core = self.lock_core()?;
                            core.note_error(&err);
                            drop(core);
                            self.changed.notify_all();
                            return Ok(());
                        }
                        let mut core = self.lock_core()?;
                        if let Err(err) = core.complete_genesis_seed(&plan) {
                            core.note_error(&err);
                            drop(core);
                            self.changed.notify_all();
                            return Ok(());
                        }
                        if core.store_applied_index() >= plan.snapshot_index {
                            self.snapshot_floor
                                .fetch_max(plan.snapshot_index, Ordering::AcqRel);
                        }
                        if let Err(err) = core.on_frame(frame, &self.senders) {
                            core.note_error(&err);
                        }
                        core.is_snapshot_ready()
                    } else {
                        let mut core = self.lock_core()?;
                        if let Err(err) = core.on_frame(frame, &self.senders) {
                            core.note_error(&err);
                        }
                        core.is_snapshot_ready()
                    }
                };
                self.changed.notify_all();
                if snapshot_due && !self.is_shutdown() {
                    self.maybe_capture_snapshot();
                }
            }
            FramePlan::Install(plan) => {
                let _apply_guard = self
                    .apply_serialize
                    .lock()
                    .map_err(|_| RaftClusterError::Poisoned("apply serialize"))?;
                let decision = {
                    let core = self.lock_core()?;
                    core.reverify_install_snapshot(&plan)
                };
                match decision {
                    ReverifiedInstall::Skip => {
                        let mut core = self.lock_core()?;
                        if let Err(err) = core.on_frame(frame, &self.senders) {
                            core.note_error(&err);
                        }
                        drop(core);
                        self.changed.notify_all();
                        return Ok(());
                    }
                    ReverifiedInstall::InstallAndStage => {
                        if let Err(err) = self.snapshotter.install(&plan.image).and_then(|()| {
                            self.snapshotter.write_cursor(
                                plan.snapshot_index,
                                plan.image.last_applied_fencing_token,
                            )
                        }) {
                            let mut core = self.lock_core()?;
                            core.note_error(&err);
                            drop(core);
                            self.changed.notify_all();
                            return Ok(());
                        }
                    }
                    ReverifiedInstall::StageOnly => {}
                }
                let mut core = self.lock_core()?;
                core.stage_installed_snapshot(plan.application_state_ref, plan.image);
                if let Err(err) = core.on_frame(frame, &self.senders) {
                    core.note_error(&err);
                }
                if core.store_applied_index() >= plan.snapshot_index {
                    self.snapshot_floor
                        .fetch_max(plan.snapshot_index, Ordering::AcqRel);
                }
                drop(core);
                self.changed.notify_all();
            }
        }
        Ok(())
    }

    fn maybe_capture_snapshot(&self) {
        let Ok(_apply_guard) = self.apply_serialize.lock() else {
            return;
        };
        let (plan, max_snapshot_bytes) = {
            let Ok(core) = self.lock_core() else {
                return;
            };
            (core.snapshot_capture_plan(), core.max_snapshot_bytes())
        };
        let Some(plan) = plan else {
            return;
        };
        let payloads = match self.snapshotter.create() {
            Ok(payloads) => payloads,
            Err(err) => {
                if let Ok(mut core) = self.lock_core() {
                    core.note_error(&err);
                }
                return;
            }
        };
        let image = match SnapshotImage::seal_with_limit(
            payloads,
            plan.last_applied_token,
            plan.applied_total,
            plan.term_fence,
            max_snapshot_bytes,
        ) {
            Ok(image) => image,
            Err(err) => {
                if let Ok(mut core) = self.lock_core() {
                    core.note_error(&err);
                }
                return;
            }
        };
        let Ok(mut core) = self.lock_core() else {
            return;
        };
        if let Err(err) = core.commit_snapshot(plan.target_index, Arc::new(image), &self.senders) {
            core.note_error(&err);
        }
        drop(core);
        self.changed.notify_all();
    }
}

/// One live cluster voter serving peer Raft traffic on a TCP listener.
#[derive(Debug)]
pub(super) struct RaftNode {
    shared: Arc<NodeShared>,
    threads: Mutex<Vec<JoinHandle<()>>>,
}

fn spawn_named(
    name: String,
    body: impl FnOnce() + Send + 'static,
) -> Result<JoinHandle<()>, RaftClusterError> {
    std::thread::Builder::new()
        .name(name)
        .spawn(body)
        .map_err(|err| RaftClusterError::Io(format!("spawn cluster thread: {err}")))
}

impl RaftNode {
    /// Bind (or adopt) the listener, recover durable Raft state (replaying any
    /// committed-but-unapplied entries), and start serving.
    pub(super) fn start(
        settings: ClusterSettings,
        applier: ReplicaApplier,
        snapshotter: ReplicaSnapshotter,
    ) -> Result<Self, RaftClusterError> {
        let voters = settings.voters();
        let ClusterSettings {
            node_id,
            listen,
            peers,
            peer_api_urls,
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
        let (apply_tx, apply_rx) = channel();
        let core = NodeCore::open_and_replay(
            OpenNodeCoreConfig {
                node_id: node_id.clone(),
                voters,
                snapshot_threshold_entries,
                max_snapshot_bytes,
                is_bootstrap: bootstrap,
                preferred_leader,
                state_dir,
            },
            apply_tx,
            &applier,
            &snapshotter,
        )?;
        let initial_floor = core.store_applied_index();
        let listener = match listener {
            Some(listener) => listener,
            None => TcpListener::bind(listen)
                .map_err(|err| RaftClusterError::Io(format!("bind {listen}: {err}")))?,
        };
        listener
            .set_nonblocking(true)
            .map_err(|err| RaftClusterError::Io(format!("listener nonblocking: {err}")))?;
        let local_addr = listener
            .local_addr()
            .map_err(|err| RaftClusterError::Io(format!("listener address: {err}")))?;
        let mut senders = BTreeMap::new();
        let mut receivers = Vec::new();
        for (peer, address) in &peers {
            let (sender, receiver) = sync_channel(PEER_QUEUE_DEPTH);
            let snapshot_slot = Arc::new(LatestSnapshotSlot::default());
            senders.insert(
                peer.clone(),
                PeerChannel {
                    control: sender,
                    snapshot: Arc::clone(&snapshot_slot),
                },
            );
            receivers.push((peer.clone(), *address, receiver, snapshot_slot));
        }
        let shared = Arc::new(NodeShared {
            node_id: node_id.clone(),
            peer_ids,
            peer_api_urls,
            local_addr,
            commit_timeout,
            tick,
            cluster_key,
            applier,
            snapshotter,
            frames_unauthenticated: AtomicU64::new(0),
            apply_serialize: Mutex::new(()),
            snapshot_floor: AtomicU64::new(initial_floor),
            core: Mutex::new(core),
            changed: Condvar::new(),
            commit_gate: Mutex::new(()),
            senders,
            forward_replay_cache: Mutex::new(super::forward::ForwardReplayCache::default()),
            isolated: AtomicBool::new(false),
            shutdown: AtomicBool::new(false),
            connections: Mutex::new(Vec::new()),
        });
        let node = Self {
            shared,
            threads: Mutex::new(Vec::new()),
        };
        let mut threads = Vec::new();
        let accept_shared = Arc::clone(&node.shared);
        let spawned = spawn_named(format!("plane-raft-accept-{node_id}"), move || {
            accept_loop(&accept_shared, &listener);
        })
        .and_then(|accept| {
            threads.push(accept);
            let tick_shared = Arc::clone(&node.shared);
            spawn_named(format!("plane-raft-tick-{node_id}"), move || {
                tick_loop(&tick_shared);
            })
        })
        .and_then(|ticker| {
            threads.push(ticker);
            let apply_shared = Arc::clone(&node.shared);
            spawn_named(format!("plane-raft-apply-{node_id}"), move || {
                apply_loop(&apply_shared, &apply_rx);
            })
        })
        .and_then(|applier| {
            threads.push(applier);
            for (peer, address, receiver, snapshot_slot) in receivers {
                let send_shared = Arc::clone(&node.shared);
                threads.push(spawn_named(
                    format!("plane-raft-send-{node_id}-{peer}"),
                    move || sender_loop(&send_shared, address, &receiver),
                )?);
                let snap_shared = Arc::clone(&node.shared);
                threads.push(spawn_named(
                    format!("plane-raft-snap-{node_id}-{peer}"),
                    move || snapshot_sender_loop(&snap_shared, address, &snapshot_slot),
                )?);
            }
            Ok(())
        });
        if let Ok(mut held) = node.threads.lock() {
            held.extend(threads);
        }
        spawned?;
        Ok(node)
    }

    pub(super) fn local_addr(&self) -> SocketAddr {
        self.shared.local_addr
    }

    pub(super) fn node_id(&self) -> &str {
        &self.shared.node_id
    }

    pub(super) fn cluster_key(&self) -> &ClusterKey {
        &self.shared.cluster_key
    }

    pub(super) fn has_peer(&self, node_id: &str) -> bool {
        self.shared.peer_ids.contains(node_id)
    }

    pub(super) fn peer_api_url(&self, node_id: &str) -> Option<&str> {
        self.shared.peer_api_urls.get(node_id).map(String::as_str)
    }

    pub(super) fn leader_hint(&self) -> Option<String> {
        self.shared
            .lock_core()
            .ok()
            .and_then(|core| core.leader_id().map(str::to_owned))
    }

    pub(super) fn is_leader(&self) -> bool {
        self.shared
            .lock_core()
            .is_ok_and(|core| core.is_leader())
    }

    pub(super) fn record_forward_nonce(
        &self,
        forwarding_node_id: &str,
        nonce: &str,
        ts_ms: u64,
        now_ms: u64,
    ) -> Result<(), String> {
        let mut cache = self
            .shared
            .forward_replay_cache
            .lock()
            .map_err(|_| "cluster forwarding replay cache lock poisoned".to_owned())?;
        cache.check_and_insert(forwarding_node_id, nonce, ts_ms, now_ms)
    }

    pub(super) fn telemetry(&self) -> Result<ClusterTelemetry, RaftClusterError> {
        self.shared.telemetry()
    }

    pub(super) fn verify_leader(&self) -> Result<VerifiedLeaderFence, CommitRefusal> {
        self.shared.verify_leader()
    }

    pub(super) fn commit(
        &self,
        proof: &VerifiedLeaderFence,
        intent: CommitIntent,
        observed_ms: u64,
    ) -> Result<ClusterCommit, CommitRefusal> {
        self.shared.commit(proof, intent, observed_ms)
    }

    pub(super) fn applied(&self) -> Result<Vec<AppliedCommit>, RaftClusterError> {
        Ok(self.shared.lock_core()?.applied().iter().cloned().collect())
    }

    /// Partition this node: drop every peer connection and refuse new ones
    /// until [`Self::set_isolated`] clears it (fault injection for tests).
    #[cfg(test)]
    pub(super) fn set_isolated(&self, isolated: bool) {
        self.shared.isolated.store(isolated, Ordering::Release);
        self.shared.changed.notify_all();
    }

    /// Stop the replica, close every socket, and join every thread. Idempotent.
    pub(super) fn shutdown(&self) -> Result<(), RaftClusterError> {
        let stop_result = self
            .shared
            .lock_core()
            .and_then(|mut core| core.stop(&self.shared.senders));
        self.join_all();
        stop_result
    }

    fn join_all(&self) {
        self.shared.shutdown.store(true, Ordering::Release);
        self.shared.changed.notify_all();
        for channel in self.shared.senders.values() {
            channel.snapshot.notify_all();
        }
        let mut panicked = false;
        let threads = self
            .threads
            .lock()
            .map(|mut threads| std::mem::take(&mut *threads))
            .unwrap_or_default();
        for thread in threads {
            panicked |= thread.join().is_err();
        }
        let connections = self
            .shared
            .connections
            .lock()
            .map(|mut connections| std::mem::take(&mut *connections))
            .unwrap_or_default();
        for connection in connections {
            panicked |= connection.join().is_err();
        }
        if panicked && let Ok(mut core) = self.shared.lock_core() {
            core.note_error(&RaftClusterError::Io(
                "a cluster thread panicked".to_owned(),
            ));
        }
    }
}

impl Drop for RaftNode {
    fn drop(&mut self) {
        self.join_all();
    }
}

fn accept_loop(shared: &Arc<NodeShared>, listener: &TcpListener) {
    while !shared.is_shutdown() {
        match listener.accept() {
            Ok((stream, _)) => {
                if shared.is_isolated() {
                    drop(stream.shutdown(Shutdown::Both));
                    continue;
                }
                let connection_shared = Arc::clone(shared);
                let spawned =
                    spawn_named(format!("plane-raft-conn-{}", shared.node_id), move || {
                        connection_loop(&connection_shared, stream)
                    });
                if let Ok(handle) = spawned
                    && let Ok(mut connections) = shared.connections.lock()
                {
                    connections.retain(|connection| !connection.is_finished());
                    connections.push(handle);
                }
            }
            Err(_) => std::thread::sleep(ACCEPT_POLL),
        }
    }
}

fn connection_loop(shared: &NodeShared, mut stream: TcpStream) {
    let configured = stream
        .set_nonblocking(false)
        .and_then(|()| stream.set_read_timeout(Some(CONNECTION_POLL)))
        .and_then(|()| stream.set_nodelay(true));
    if configured.is_err() {
        return;
    }
    let mut reader = FrameReader::new(&shared.cluster_key);
    while !shared.is_shutdown() && !shared.is_isolated() {
        let frame = match reader.read(&mut stream) {
            Ok(FrameRead::Frame(frame)) => *frame,
            Ok(FrameRead::Idle) => continue,
            Err(RaftClusterError::Unauthenticated(_)) => {
                shared.frames_unauthenticated.fetch_add(1, Ordering::AcqRel);
                break;
            }
            Ok(FrameRead::Closed) | Err(_) => break,
        };
        if shared.on_frame(frame).is_err() {
            break;
        }
    }
    drop(stream.shutdown(Shutdown::Both));
}

fn tick_loop(shared: &NodeShared) {
    while !shared.is_shutdown() {
        std::thread::sleep(shared.tick);
        let snapshot_due = {
            let Ok(mut core) = shared.lock_core() else {
                return;
            };
            match core.on_tick(&shared.senders) {
                Ok(due) => due,
                Err(err) => {
                    core.note_error(&err);
                    false
                }
            }
        };
        shared.changed.notify_all();
        if snapshot_due && !shared.is_shutdown() {
            shared.maybe_capture_snapshot();
        }
    }
}

/// Execute committed commands against the local store, one at a time in log
/// order, outside the replica lock so a slow store never stalls consensus.
/// Commands already queued at shutdown still apply.
fn apply_loop(shared: &NodeShared, tasks: &Receiver<ApplyTask>) {
    loop {
        match tasks.recv_timeout(SENDER_POLL) {
            Ok(task) => apply_task(shared, task),
            Err(RecvTimeoutError::Timeout) if shared.is_shutdown() => break,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
    while let Ok(task) = tasks.try_recv() {
        apply_task(shared, task);
    }
}

fn apply_task(shared: &NodeShared, task: ApplyTask) {
    let ApplyTask {
        authority,
        record,
        record_ref,
        log_index,
        term,
    } = task;
    let (response, cursor_err) = {
        let Ok(_apply_guard) = shared.apply_serialize.lock() else {
            return;
        };
        if log_index <= shared.snapshot_floor.load(Ordering::Acquire) {
            return;
        }
        let begin_err = shared
            .snapshotter
            .begin_cursor(log_index, record.fencing_token)
            .err();
        let response = shared.applier.apply(authority, &record);
        let cursor_err = begin_err.or_else(|| {
            shared
                .snapshotter
                .write_cursor(log_index, record.fencing_token)
                .err()
        });
        (response, cursor_err)
    };
    let applied = AppliedCommit {
        log_index,
        term,
        fencing_token: record.fencing_token,
        record_ref,
        intent: record.intent.summary(),
        leader_node: record.leader_node,
        status: response.status,
    };
    if let Ok(mut core) = shared.lock_core() {
        if let Some(err) = cursor_err {
            core.note_error(&err);
        }
        core.record_applied(applied, response);
    }
    shared.changed.notify_all();
}

fn connect_peer(address: SocketAddr) -> Option<TcpStream> {
    let stream = TcpStream::connect_timeout(&address, CONNECT_TIMEOUT).ok()?;
    stream.set_nodelay(true).ok()?;
    stream.set_write_timeout(Some(PEER_WRITE_TIMEOUT)).ok()?;
    Some(stream)
}

fn connect_snapshot_peer(address: SocketAddr) -> Option<TcpStream> {
    let stream = TcpStream::connect_timeout(&address, CONNECT_TIMEOUT).ok()?;
    stream.set_nodelay(true).ok()?;
    stream
        .set_write_timeout(Some(SNAPSHOT_TRANSFER_DEADLINE))
        .ok()?;
    Some(stream)
}

fn snapshot_sender_loop(shared: &NodeShared, address: SocketAddr, slot: &LatestSnapshotSlot) {
    while !shared.is_shutdown() {
        let Some(frame) = slot.take_wait(&shared.shutdown, SENDER_POLL) else {
            continue;
        };
        if shared.is_isolated() {
            continue;
        }
        if let Some(mut stream) = connect_snapshot_peer(address) {
            let _ = write_frame(&mut stream, &shared.cluster_key, &frame);
            drop(stream.shutdown(Shutdown::Both));
        }
    }
}

fn sender_loop(shared: &NodeShared, address: SocketAddr, receiver: &Receiver<PeerFrame>) {
    let mut stream: Option<TcpStream> = None;
    while !shared.is_shutdown() {
        match receiver.recv_timeout(SENDER_POLL) {
            Ok(frame) => {
                if shared.is_isolated() {
                    stream = None;
                    continue;
                }
                if stream.is_none() {
                    stream = connect_peer(address);
                }
                let failed = stream.as_mut().is_some_and(|connection| {
                    write_frame(connection, &shared.cluster_key, &frame).is_err()
                });
                if failed {
                    stream = None;
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                if shared.is_isolated() {
                    stream = None;
                }
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}
