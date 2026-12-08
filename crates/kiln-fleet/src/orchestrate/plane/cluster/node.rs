//! The live TCP voter: listener, per-connection readers, per-peer senders, the
//! logical tick driver, and the state-machine apply thread around one
//! [`NodeCore`].

use std::collections::BTreeMap;
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel, sync_channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::driver::{AppliedCommit, ApplyTask, CommitPoll, NodeCore, PeerSenders};
use super::fence::{ClusterCommit, CommitIntent, CommitRefusal, VerifiedLeaderFence};
use super::wire::{ClusterKey, FrameRead, FrameReader, PeerFrame, write_frame};
use super::{ClusterSettings, ClusterTelemetry, RaftClusterError, ReplicaApplier};

const PEER_QUEUE_DEPTH: usize = 1_024;
const ACCEPT_POLL: Duration = Duration::from_millis(5);
const CONNECTION_POLL: Duration = Duration::from_millis(50);
const SENDER_POLL: Duration = Duration::from_millis(50);
const CONNECT_TIMEOUT: Duration = Duration::from_millis(250);
const PEER_WRITE_TIMEOUT: Duration = Duration::from_secs(1);

#[derive(Debug)]
struct NodeShared {
    node_id: String,
    local_addr: SocketAddr,
    commit_timeout: Duration,
    tick: Duration,
    cluster_key: ClusterKey,
    applier: ReplicaApplier,
    frames_unauthenticated: AtomicU64,
    core: Mutex<NodeCore>,
    changed: Condvar,
    commit_gate: Mutex<()>,
    senders: PeerSenders,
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
        Ok(core.telemetry(
            self.local_addr.to_string(),
            self.is_isolated(),
            self.frames_unauthenticated.load(Ordering::Acquire),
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
        let mut core = self.lock_core()?;
        if let Err(err) = core.on_frame(frame, &self.senders) {
            core.note_error(&err);
        }
        drop(core);
        self.changed.notify_all();
        Ok(())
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
    /// Bind (or adopt) the listener and start serving.
    pub(super) fn start(
        settings: ClusterSettings,
        applier: ReplicaApplier,
    ) -> Result<Self, RaftClusterError> {
        let voters = settings.voters();
        let ClusterSettings {
            node_id,
            listen,
            peers,
            cluster_key,
            tick,
            commit_timeout,
            listener,
        } = settings;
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
        let (apply_tx, apply_rx) = channel();
        let core = NodeCore::new(&node_id, voters, apply_tx)?;
        let mut senders = BTreeMap::new();
        let mut receivers = Vec::new();
        for (peer, address) in &peers {
            let (sender, receiver) = sync_channel(PEER_QUEUE_DEPTH);
            senders.insert(peer.clone(), sender);
            receivers.push((peer.clone(), *address, receiver));
        }
        let shared = Arc::new(NodeShared {
            node_id: node_id.clone(),
            local_addr,
            commit_timeout,
            tick,
            cluster_key,
            applier,
            frames_unauthenticated: AtomicU64::new(0),
            core: Mutex::new(core),
            changed: Condvar::new(),
            commit_gate: Mutex::new(()),
            senders,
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
            for (peer, address, receiver) in receivers {
                let send_shared = Arc::clone(&node.shared);
                threads.push(spawn_named(
                    format!("plane-raft-send-{node_id}-{peer}"),
                    move || sender_loop(&send_shared, address, &receiver),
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
        let Ok(mut core) = shared.lock_core() else {
            return;
        };
        if let Err(err) = core.on_tick(&shared.senders) {
            core.note_error(&err);
        }
        drop(core);
        shared.changed.notify_all();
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
    let response = shared.applier.apply(authority, &record);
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
