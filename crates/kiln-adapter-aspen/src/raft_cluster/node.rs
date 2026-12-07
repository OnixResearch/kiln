//! The live TCP node: listener, per-connection readers, per-peer senders, and
//! the logical tick driver around one [`NodeCore`].

use std::collections::BTreeMap;
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, sync_channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::driver::{NodeCore, PeerSenders, WritePoll};
use super::wire::{ClusterKey, FrameRead, FrameReader, PeerFrame, write_frame};
use super::{
    ClusterNodeStatus, ClusterWriteReceipt, ClusterWriteRejection, ClusterWriteRequest,
    RaftClusterError, RaftPeerConfig,
};
use crate::fleet_replication::{FleetEntityTable, FleetReplicationReplica};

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
    write_timeout: Duration,
    tick: Duration,
    cluster_key: ClusterKey,
    frames_unauthenticated: AtomicU64,
    core: Mutex<NodeCore>,
    changed: Condvar,
    write_gate: Mutex<()>,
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

    fn status(&self) -> Result<ClusterNodeStatus, RaftClusterError> {
        let core = self.lock_core()?;
        Ok(core.status(
            self.local_addr.to_string(),
            self.is_isolated(),
            self.frames_unauthenticated.load(Ordering::Acquire),
        ))
    }

    fn submit_write(
        &self,
        request: &ClusterWriteRequest,
    ) -> Result<ClusterWriteReceipt, ClusterWriteRejection> {
        let poisoned = || ClusterWriteRejection::ApplyHalted {
            reason: "replica lock poisoned".to_owned(),
        };
        let _gate = self.write_gate.lock().map_err(|_| poisoned())?;
        let deadline = Instant::now()
            .checked_add(self.write_timeout)
            .ok_or_else(poisoned)?;
        let mut core = self.core.lock().map_err(|_| poisoned())?;
        let pending = core.propose(request, &self.senders)?;
        self.changed.notify_all();
        loop {
            match core.poll_write(&pending) {
                WritePoll::Committed(receipt) => return Ok(*receipt),
                WritePoll::Failed(rejection) => return Err(rejection),
                WritePoll::Pending => {}
            }
            if self.is_shutdown() {
                return Err(ClusterWriteRejection::ShuttingDown);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(ClusterWriteRejection::CommitTimeout {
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

    fn on_raft_frame(&self, frame: PeerFrame) -> Result<(), RaftClusterError> {
        let PeerFrame::Raft { envelope, batches } = frame else {
            return Err(RaftClusterError::Codec("expected a Raft frame".to_owned()));
        };
        let mut core = self.lock_core()?;
        let result = core.on_raft_frame(envelope, batches, &self.senders);
        if let Err(err) = &result {
            core.note_error(err);
        }
        drop(core);
        self.changed.notify_all();
        Ok(())
    }
}

/// One live cluster voter serving peer Raft traffic and client requests on a
/// TCP listener.
#[derive(Debug)]
pub struct RaftClusterNode {
    shared: Arc<NodeShared>,
    threads: Vec<JoinHandle<()>>,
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

impl RaftClusterNode {
    /// Bind `config.listen` and start serving.
    pub fn bind_and_start(config: RaftPeerConfig) -> Result<Self, RaftClusterError> {
        let listener = TcpListener::bind(config.listen)
            .map_err(|err| RaftClusterError::Io(format!("bind {}: {err}", config.listen)))?;
        Self::start(config, listener)
    }

    /// Start serving on an already-bound listener (whose address peers know).
    pub fn start(config: RaftPeerConfig, listener: TcpListener) -> Result<Self, RaftClusterError> {
        config.validate()?;
        listener
            .set_nonblocking(true)
            .map_err(|err| RaftClusterError::Io(format!("listener nonblocking: {err}")))?;
        let local_addr = listener
            .local_addr()
            .map_err(|err| RaftClusterError::Io(format!("listener address: {err}")))?;
        let core = NodeCore::new(&config)?;
        let mut senders = BTreeMap::new();
        let mut receivers = Vec::new();
        for (peer, address) in &config.peers {
            let (sender, receiver) = sync_channel(PEER_QUEUE_DEPTH);
            senders.insert(peer.clone(), sender);
            receivers.push((peer.clone(), *address, receiver));
        }
        let shared = Arc::new(NodeShared {
            node_id: config.node_id.clone(),
            local_addr,
            write_timeout: config.write_timeout,
            tick: config.tick,
            cluster_key: config.cluster_key.clone(),
            frames_unauthenticated: AtomicU64::new(0),
            core: Mutex::new(core),
            changed: Condvar::new(),
            write_gate: Mutex::new(()),
            senders,
            isolated: AtomicBool::new(false),
            shutdown: AtomicBool::new(false),
            connections: Mutex::new(Vec::new()),
        });
        let mut node = Self {
            shared,
            threads: Vec::new(),
        };
        let accept_shared = Arc::clone(&node.shared);
        node.threads.push(spawn_named(
            format!("raft-accept-{}", config.node_id),
            move || accept_loop(&accept_shared, &listener),
        )?);
        let tick_shared = Arc::clone(&node.shared);
        node.threads.push(spawn_named(
            format!("raft-tick-{}", config.node_id),
            move || tick_loop(&tick_shared),
        )?);
        for (peer, address, receiver) in receivers {
            let send_shared = Arc::clone(&node.shared);
            node.threads.push(spawn_named(
                format!("raft-send-{}-{peer}", config.node_id),
                move || sender_loop(&send_shared, address, &receiver),
            )?);
        }
        Ok(node)
    }

    #[must_use]
    pub fn node_id(&self) -> &str {
        &self.shared.node_id
    }

    #[must_use]
    pub fn local_addr(&self) -> SocketAddr {
        self.shared.local_addr
    }

    pub fn status(&self) -> Result<ClusterNodeStatus, RaftClusterError> {
        self.shared.status()
    }

    /// Submit a fenced write through this node (it must be the ready leader).
    pub fn submit_write(
        &self,
        request: &ClusterWriteRequest,
    ) -> Result<ClusterWriteReceipt, ClusterWriteRejection> {
        self.shared.submit_write(request)
    }

    /// Materialized normalized rows this replica applied.
    pub fn rows(&self) -> Result<BTreeMap<(FleetEntityTable, String), String>, RaftClusterError> {
        Ok(self.shared.lock_core()?.replica().rows().clone())
    }

    /// Run `inspect` against this node's replica under the replica lock.
    pub fn with_replica<T>(
        &self,
        inspect: impl FnOnce(&FleetReplicationReplica) -> T,
    ) -> Result<T, RaftClusterError> {
        Ok(inspect(self.shared.lock_core()?.replica()))
    }

    /// Partition this node from the network: drop every peer and client
    /// connection and refuse new ones until [`Self::reconnect`].
    pub fn disconnect(&self) {
        self.shared.isolated.store(true, Ordering::Release);
        self.shared.changed.notify_all();
    }

    pub fn reconnect(&self) {
        self.shared.isolated.store(false, Ordering::Release);
        self.shared.changed.notify_all();
    }

    /// Stop the replica, close every socket, join every thread, and return the
    /// final status.
    pub fn shutdown(mut self) -> Result<ClusterNodeStatus, RaftClusterError> {
        let stop_result = {
            let mut core = self.shared.lock_core()?;
            core.stop(&self.shared.senders)
        };
        self.join_all();
        stop_result?;
        self.shared.status()
    }

    fn join_all(&mut self) {
        self.shared.shutdown.store(true, Ordering::Release);
        self.shared.changed.notify_all();
        let mut panicked = false;
        for thread in self.threads.drain(..) {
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

impl Drop for RaftClusterNode {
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
                let spawned = spawn_named(format!("raft-conn-{}", shared.node_id), move || {
                    connection_loop(&connection_shared, stream);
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
        .and_then(|()| stream.set_write_timeout(Some(PEER_WRITE_TIMEOUT)))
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
        let key = &shared.cluster_key;
        let handled = match frame {
            frame @ PeerFrame::Raft { .. } => shared.on_raft_frame(frame),
            PeerFrame::ClientWrite { request } => {
                let result = shared.submit_write(&request);
                write_frame(&mut stream, key, &PeerFrame::ClientWriteResult { result })
            }
            PeerFrame::StatusRequest => shared.status().and_then(|status| {
                write_frame(
                    &mut stream,
                    key,
                    &PeerFrame::StatusResponse {
                        status: Box::new(status),
                    },
                )
            }),
            PeerFrame::ClientWriteResult { .. } | PeerFrame::StatusResponse { .. } => Err(
                RaftClusterError::Codec("response frame sent to a node".to_owned()),
            ),
        };
        if handled.is_err() {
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
