//! Authenticated multi-node Molten Raft cluster mode of the unified plane.
//!
//! `kiln-fleet run --unified --cluster-node-id ID --cluster-listen ADDR
//! --cluster-peer ID=ADDR... --cluster-key-file PATH` runs one static
//! `molten-raft-core` voter (3 or 5 voters) next to the API. Peers exchange
//! Raft envelopes over TCP frames authenticated with a BLAKE3 keyed MAC whose
//! key derives from the shared secret in the key file (never from argv).
//!
//! Replicated claim/work commands are admitted only at a leader whose
//! current-term no-op committed, under that leader's `molten-coordination-core`
//! fencing token. The sealed [`fence::VerifiedLeaderFence`] and
//! [`fence::CommitAuthority`] proofs make that a compile-time invariant of the
//! API routing: the replicated handlers take a `CommitAuthority`, which only
//! [`fence::authorize_commit`] (single node) or the replica apply path (a
//! quorum-committed entry) mints. Every replica re-checks at apply time that a
//! record's fence term equals the Raft term that committed it and that fences
//! never regress, so a deposed or partitioned leader cannot commit.
//!
//! State-machine replication: each log entry carries the complete command
//! (method, path, principal, body, and the leader's fence and clock). Every
//! voter, the leader included, hands committed entries in log order to one
//! apply thread that executes them against its own SQLite store through the
//! [`ReplicaApplier`] registered at start, never re-entering Raft; the leader
//! answers the API request with the response its own apply produced. A
//! follower therefore holds every committed control-plane mutation and, once
//! elected, enforces the same state.
//!
//! Durability & snapshots: when `state_dir` is configured (defaulting to
//! `<fleet-db-parent>/raft-state` in `--unified` cluster mode), every voter
//! atomically persists Raft hard state (term, vote, fencing ceiling, applied
//! boundary, snapshot metadata) and log entries via write-and-rename plus
//! `sync_all()`, reloading and replaying any committed-but-unapplied entries
//! before admitting new traffic. When log compaction runs, the leader captures
//! a consistent, BLAKE3-checksummed SQLite + companion-store snapshot via
//! [`ReplicaSnapshotter`] and transfers it in `InstallSnapshot` frames so
//! lagging followers atomically replace their stores, refresh connections, and
//! resume normal log apply without halting.

pub(crate) mod fence;
pub(crate) mod forward;
mod node;
pub mod schedule;
mod storage;
mod wire;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::net::{SocketAddr, TcpListener, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;

use fence::{
    ClusterCommit, CommitAuthority, CommitIntent, CommitIntentSummary, CommitRecord, CommitRefusal,
    LeaderFence, VerifiedLeaderFence,
};
pub use molten_raft_core::model::MemberRole;
pub use storage::{MAX_SNAPSHOT_IMAGE_BYTES, SnapshotImage, SnapshotPayloads};
pub(crate) use wire::ClusterKey;

/// One command this replica's state machine applied, in log order.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct AppliedCommit {
    pub log_index: u64,
    pub term: u64,
    pub fencing_token: u64,
    pub record_ref: String,
    pub leader_node: String,
    pub intent: CommitIntentSummary,
    /// HTTP status of the local apply; a refused command (for example a
    /// conflicting claim) is a deterministic no-op on every replica.
    pub status: u16,
}

/// A committed entry every replica deterministically refused to apply.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct RejectedCommit {
    pub log_index: u64,
    pub term: u64,
    pub record_ref: String,
    pub reason: String,
}

type ApplyFn = dyn Fn(CommitAuthority, &CommitRecord) -> crate::http::Response + Send + Sync;
type CreateSnapshotFn = dyn Fn() -> Result<SnapshotPayloads, RaftClusterError> + Send + Sync;
type InstallSnapshotFn = dyn Fn(&SnapshotImage) -> Result<(), RaftClusterError> + Send + Sync;
type ReadCursorFn = dyn Fn() -> Result<(u64, u64), RaftClusterError> + Send + Sync;
type BeginCursorFn = dyn Fn(u64, u64) -> Result<(), RaftClusterError> + Send + Sync;
type WriteCursorFn = dyn Fn(u64, u64) -> Result<(), RaftClusterError> + Send + Sync;
type ResetCursorFn = dyn Fn() -> Result<(), RaftClusterError> + Send + Sync;
type HasExistingStateFn = dyn Fn() -> Result<bool, RaftClusterError> + Send + Sync;

/// The replicated state machine of one voter: executes a committed command
/// against the local store, under the sealed authority of its log entry, and
/// returns the API response it produced.
#[derive(Clone)]
pub struct ReplicaApplier(Arc<ApplyFn>);

impl ReplicaApplier {
    #[must_use]
    pub fn new(
        apply: impl Fn(CommitAuthority, &CommitRecord) -> crate::http::Response + Send + Sync + 'static,
    ) -> Self {
        Self(Arc::new(apply))
    }

    fn apply(&self, authority: CommitAuthority, record: &CommitRecord) -> crate::http::Response {
        (self.0)(authority, record)
    }
}

impl fmt::Debug for ReplicaApplier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ReplicaApplier")
    }
}

/// Consistent store snapshot producer and atomic installer for Raft log
/// compaction, genesis seeding, and lagging follower catch-up.
#[derive(Clone)]
pub struct ReplicaSnapshotter {
    create: Arc<CreateSnapshotFn>,
    install: Arc<InstallSnapshotFn>,
    read_cursor: Arc<ReadCursorFn>,
    begin_cursor: Arc<BeginCursorFn>,
    write_cursor: Arc<WriteCursorFn>,
    reset_cursor: Arc<ResetCursorFn>,
    has_existing_state: Arc<HasExistingStateFn>,
}

impl ReplicaSnapshotter {
    #[must_use]
    pub fn new(
        create: impl Fn() -> Result<SnapshotPayloads, RaftClusterError> + Send + Sync + 'static,
        install: impl Fn(&SnapshotImage) -> Result<(), RaftClusterError> + Send + Sync + 'static,
    ) -> Self {
        Self {
            create: Arc::new(create),
            install: Arc::new(install),
            read_cursor: Arc::new(|| Ok((0, 0))),
            begin_cursor: Arc::new(|_, _| Ok(())),
            write_cursor: Arc::new(|_, _| Ok(())),
            reset_cursor: Arc::new(|| Ok(())),
            has_existing_state: Arc::new(|| Ok(false)),
        }
    }

    /// Attach durable SQLite cursor and pre-existing state inspection hooks.
    #[must_use]
    pub fn with_durability_hooks(
        mut self,
        read_cursor: impl Fn() -> Result<(u64, u64), RaftClusterError> + Send + Sync + 'static,
        begin_cursor: impl Fn(u64, u64) -> Result<(), RaftClusterError> + Send + Sync + 'static,
        write_cursor: impl Fn(u64, u64) -> Result<(), RaftClusterError> + Send + Sync + 'static,
        reset_cursor: impl Fn() -> Result<(), RaftClusterError> + Send + Sync + 'static,
        has_existing_state: impl Fn() -> Result<bool, RaftClusterError> + Send + Sync + 'static,
    ) -> Self {
        self.read_cursor = Arc::new(read_cursor);
        self.begin_cursor = Arc::new(begin_cursor);
        self.write_cursor = Arc::new(write_cursor);
        self.reset_cursor = Arc::new(reset_cursor);
        self.has_existing_state = Arc::new(has_existing_state);
        self
    }

    /// Lightweight in-memory snapshotter for unit tests without a backing SQLite store.
    #[must_use]
    pub fn in_memory() -> Self {
        Self::new(|| Ok(SnapshotPayloads::default()), |_image| Ok(()))
    }

    pub(super) fn create(&self) -> Result<SnapshotPayloads, RaftClusterError> {
        (self.create)()
    }

    pub(super) fn install(&self, image: &SnapshotImage) -> Result<(), RaftClusterError> {
        (self.install)(image)
    }

    pub(super) fn read_cursor(&self) -> Result<(u64, u64), RaftClusterError> {
        (self.read_cursor)()
    }

    pub(super) fn begin_cursor(
        &self,
        pending_index: u64,
        pending_fencing_token: u64,
    ) -> Result<(), RaftClusterError> {
        (self.begin_cursor)(pending_index, pending_fencing_token)
    }

    pub(super) fn write_cursor(
        &self,
        applied_index: u64,
        applied_fencing_token: u64,
    ) -> Result<(), RaftClusterError> {
        (self.write_cursor)(applied_index, applied_fencing_token)
    }

    pub(super) fn reset_cursor(&self) -> Result<(), RaftClusterError> {
        (self.reset_cursor)()
    }

    pub(super) fn has_existing_state(&self) -> Result<bool, RaftClusterError> {
        (self.has_existing_state)()
    }
}

impl fmt::Debug for ReplicaSnapshotter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ReplicaSnapshotter")
    }
}

/// Default logical tick driving election and heartbeat timers (fast default for unit tests).
pub const DEFAULT_TICK: Duration = Duration::from_millis(40);
/// Default logical tick for production `kiln-fleet run` (`ClusterSettings::from_flags`):
/// 300ms heartbeat, 900ms–1800ms election timeout, 6x lower CPU, <2s failover.
pub const DEFAULT_PRODUCTION_TICK: Duration = Duration::from_millis(150);
/// Minimum admitted cluster logical tick in milliseconds (`--cluster-tick-ms`).
pub const MIN_TICK_MS: u64 = 10;
/// Maximum admitted cluster logical tick in milliseconds (`--cluster-tick-ms`).
pub const MAX_TICK_MS: u64 = 2_000;
/// Default bound a leader waits for a fenced commit to reach quorum.
pub const DEFAULT_COMMIT_TIMEOUT: Duration = Duration::from_secs(5);
/// Default retained applied entry threshold before creating a Raft snapshot.
/// Kept at 512 so worst-case `raft-log.json` stays strictly below `MAX_LOG_FILE_BYTES`.
pub const DEFAULT_SNAPSHOT_THRESHOLD: usize = 256;
/// Upper bound on the cluster key file.
pub const MAX_CLUSTER_KEY_FILE_BYTES: u64 = 4_096;

/// Node-level failure of the peer transport, configuration, or replica driver.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RaftClusterError {
    InvalidConfig(String),
    Io(String),
    Codec(String),
    Raft(String),
    Fence(String),
    /// A frame failed cluster-key authentication; its connection is closed.
    Unauthenticated(String),
    Poisoned(&'static str),
}

impl fmt::Display for RaftClusterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(msg) => write!(f, "invalid cluster config: {msg}"),
            Self::Io(msg) => write!(f, "cluster transport I/O: {msg}"),
            Self::Codec(msg) => write!(f, "cluster frame codec: {msg}"),
            Self::Raft(msg) => write!(f, "molten-raft-core: {msg}"),
            Self::Fence(msg) => write!(f, "fencing: {msg}"),
            Self::Unauthenticated(msg) => write!(f, "frame authentication failed: {msg}"),
            Self::Poisoned(what) => write!(f, "{what} lock poisoned"),
        }
    }
}

impl std::error::Error for RaftClusterError {}

/// Validated configuration of the local voter.
#[derive(Debug)]
pub struct ClusterSettings {
    pub node_id: String,
    pub listen: SocketAddr,
    /// Every other voter's node id and peer address.
    pub peers: BTreeMap<String, SocketAddr>,
    /// Optional voter API base URLs (`http://host:port` or
    /// `iroh://<64-hex>@<ip:port>`) used for transparent follower-to-leader
    /// forwarding (`--cluster-peer-api ID=URL`).
    pub peer_api_urls: BTreeMap<String, String>,
    /// Optional path to this voter's persisted Iroh Ed25519 secret key, used
    /// when authenticating follower-to-leader forwarding over `iroh://` URLs.
    pub iroh_secret_key_path: Option<PathBuf>,
    pub cluster_key: ClusterKey,
    pub tick: Duration,
    pub commit_timeout: Duration,
    /// Optional directory for durable Raft hard state, log, and snapshots.
    pub state_dir: Option<PathBuf>,
    /// Retained applied log entries before creating a Raft snapshot.
    pub snapshot_threshold_entries: usize,
    /// Maximum raw SQLite snapshot payload bytes accepted or produced.
    pub max_snapshot_bytes: usize,
    /// Designate this voter as the genesis seed node (`--cluster-bootstrap`).
    /// Required when starting at Raft genesis on top of a non-empty SQLite DB
    /// or to seed empty followers before any election can succeed.
    pub bootstrap: bool,
    /// Optional preferred leader voter node ID (`--cluster-preferred-leader`).
    /// Non-preferred voters double their election timeout window, and a ready
    /// non-preferred leader transfers leadership to the preferred voter once it
    /// is healthy and caught up.
    pub preferred_leader: Option<String>,
    /// Optional explicit Raft membership roles (`Voter`, `Learner`, `Witness`)
    /// keyed by member node ID. Any configured member omitted from this map
    /// defaults to [`MemberRole::Voter`].
    pub member_roles: BTreeMap<String, MemberRole>,
    /// An already-bound peer listener (tests bind port 0 up front).
    listener: Option<TcpListener>,
}

impl ClusterSettings {
    /// Fast logical tick used by [`ClusterSettings::new`] (unit tests).
    pub const DEFAULT_TICK: Duration = DEFAULT_TICK;
    /// Production logical tick used by [`ClusterSettings::from_flags`] when
    /// `--cluster-tick-ms` is omitted.
    pub const DEFAULT_PRODUCTION_TICK: Duration = DEFAULT_PRODUCTION_TICK;

    /// Build settings from `run` flag values: the node id, the `host:port`
    /// peer listen address, `<node-id>=<host:port>` peer specs, and the path of
    /// the shared-secret key file.
    ///
    /// # Errors
    /// Returns a diagnostic for malformed flags, an unusable key file, or a
    /// voter set `molten-raft-core` does not admit.
    pub fn from_flags(
        node_id: &str,
        listen: &str,
        peer_specs: &[String],
        key_file: &std::path::Path,
    ) -> Result<Self, RaftClusterError> {
        let cluster_key = load_cluster_key(key_file)?;
        let listen = resolve_address(listen)?;
        let mut peers = BTreeMap::new();
        for spec in peer_specs {
            let (peer_id, address) = spec.split_once('=').ok_or_else(|| {
                RaftClusterError::InvalidConfig(format!(
                    "--cluster-peer {spec:?} must be <node-id>=<host:port>"
                ))
            })?;
            if peers
                .insert(peer_id.trim().to_owned(), resolve_address(address.trim())?)
                .is_some()
            {
                return Err(RaftClusterError::InvalidConfig(format!(
                    "peer {peer_id} is listed more than once"
                )));
            }
        }
        let settings =
            Self::new(node_id, listen, peers, cluster_key).with_tick(Self::DEFAULT_PRODUCTION_TICK);
        settings.validate()?;
        Ok(settings)
    }

    #[must_use]
    pub fn new(
        node_id: &str,
        listen: SocketAddr,
        peers: BTreeMap<String, SocketAddr>,
        cluster_key: ClusterKey,
    ) -> Self {
        Self {
            node_id: node_id.to_owned(),
            listen,
            peers,
            peer_api_urls: BTreeMap::new(),
            iroh_secret_key_path: None,
            cluster_key,
            tick: Self::DEFAULT_TICK,
            commit_timeout: DEFAULT_COMMIT_TIMEOUT,
            state_dir: None,
            snapshot_threshold_entries: DEFAULT_SNAPSHOT_THRESHOLD,
            max_snapshot_bytes: MAX_SNAPSHOT_IMAGE_BYTES,
            bootstrap: false,
            preferred_leader: None,
            member_roles: BTreeMap::new(),
            listener: None,
        }
    }

    /// Override the logical tick interval driving Raft election and heartbeat timers.
    #[must_use]
    pub const fn with_tick(mut self, tick: Duration) -> Self {
        self.tick = tick;
        self
    }

    /// Designate a preferred leader voter node ID for election priority and
    /// safe Raft Section 3.10 leadership transfer.
    #[must_use]
    pub fn with_preferred_leader(mut self, preferred_leader: impl Into<String>) -> Self {
        self.preferred_leader = Some(preferred_leader.into());
        self
    }

    /// Configure voter API base URLs (`http://host:port` or
    /// `iroh://<64-hex>@<ip:port>`) for transparent follower-to-leader
    /// forwarding.
    #[must_use]
    pub fn with_peer_api_urls(mut self, peer_api_urls: BTreeMap<String, String>) -> Self {
        self.peer_api_urls = peer_api_urls
            .into_iter()
            .map(|(id, url)| {
                let normalized = url.strip_suffix('/').map_or(url.clone(), str::to_owned);
                (id, normalized)
            })
            .collect();
        self
    }

    /// Configure the local node's Ed25519 Iroh secret key file path for
    /// authenticating follower-to-leader forwarding over `iroh://` URLs.
    #[must_use]
    pub fn with_iroh_secret_key_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.iroh_secret_key_path = Some(path.into());
        self
    }

    /// Parse repeatable `--cluster-peer-api ID=URL` CLI flag specs, attach them
    /// to these settings, and validate the resulting configuration.
    ///
    /// # Errors
    /// Returns a diagnostic for malformed specs, duplicate voter keys, unknown
    /// voters, or invalid `http://` / `iroh://` base URLs.
    pub fn with_peer_api_specs(mut self, specs: &[String]) -> Result<Self, RaftClusterError> {
        for spec in specs {
            let (peer_id, raw_url) = spec.split_once('=').ok_or_else(|| {
                RaftClusterError::InvalidConfig(format!(
                    "--cluster-peer-api {spec:?} must be <node-id>=<http://host:port|iroh://<64-hex>@<ip:port>>"
                ))
            })?;
            let peer_id = peer_id.trim().to_owned();
            let normalized = normalize_peer_api_url(raw_url)?;
            if self
                .peer_api_urls
                .insert(peer_id.clone(), normalized)
                .is_some()
            {
                return Err(RaftClusterError::InvalidConfig(format!(
                    "--cluster-peer-api {peer_id} is listed more than once"
                )));
            }
        }
        self.validate()?;
        Ok(self)
    }

    /// Persist Raft hard state, log entries, and snapshots under `state_dir`.
    #[must_use]
    pub fn with_state_dir(mut self, state_dir: impl Into<PathBuf>) -> Self {
        self.state_dir = Some(state_dir.into());
        self
    }

    /// Override the snapshot compaction threshold (entries retained before snapshotting).
    #[must_use]
    pub const fn with_snapshot_threshold_entries(mut self, threshold: usize) -> Self {
        self.snapshot_threshold_entries = threshold;
        self
    }

    /// Override the maximum raw SQLite snapshot payload bytes (capped at `MAX_SNAPSHOT_IMAGE_BYTES`).
    #[must_use]
    pub const fn with_max_snapshot_bytes(mut self, max_bytes: usize) -> Self {
        self.max_snapshot_bytes = max_bytes;
        self
    }

    /// Designate this voter as the genesis seed node (`--cluster-bootstrap`).
    #[must_use]
    pub const fn with_bootstrap(mut self, bootstrap: bool) -> Self {
        self.bootstrap = bootstrap;
        self
    }

    /// Serve on `listener` instead of binding `listen` at start.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn with_listener(mut self, listener: TcpListener) -> Self {
        self.listener = Some(listener);
        self
    }

    /// Assign an explicit [`MemberRole`] (`Voter`, `Learner`, or `Witness`) to `node_id`.
    #[must_use]
    pub fn with_member_role(mut self, node_id: impl Into<String>, role: MemberRole) -> Self {
        self.member_roles.insert(node_id.into(), role);
        self
    }

    /// Replace the explicit member role map (`Voter`, `Learner`, `Witness`).
    #[must_use]
    pub fn with_member_roles(mut self, member_roles: BTreeMap<String, MemberRole>) -> Self {
        self.member_roles = member_roles;
        self
    }

    /// Effective [`MemberRole`] of `node_id` (defaults to [`MemberRole::Voter`]).
    #[must_use]
    pub fn role_of(&self, node_id: &str) -> MemberRole {
        self.member_roles
            .get(node_id)
            .copied()
            .unwrap_or(MemberRole::Voter)
    }

    /// All configured member IDs in canonical (sorted) order.
    #[must_use]
    pub fn all_members(&self) -> Vec<String> {
        let mut members: BTreeSet<String> = self.peers.keys().cloned().collect();
        members.insert(self.node_id.clone());
        members.into_iter().collect()
    }

    /// The quorum-counting voting cohort (`Voter` + `Witness`) in canonical
    /// (sorted) order, identical on every peer.
    #[must_use]
    pub fn voters(&self) -> Vec<String> {
        self.all_members()
            .into_iter()
            .filter(|id| self.role_of(id).counts_for_quorum())
            .collect()
    }

    /// Non-voting [`MemberRole::Learner`] hosts in canonical (sorted) order.
    #[must_use]
    pub fn learners(&self) -> Vec<String> {
        self.all_members()
            .into_iter()
            .filter(|id| self.role_of(id) == MemberRole::Learner)
            .collect()
    }

    /// Lightweight voting [`MemberRole::Witness`] tiebreakers in canonical (sorted) order.
    #[must_use]
    pub fn witnesses(&self) -> Vec<String> {
        self.all_members()
            .into_iter()
            .filter(|id| self.role_of(id) == MemberRole::Witness)
            .collect()
    }

    /// # Errors
    /// Returns the first violated configuration rule.
    pub fn validate(&self) -> Result<(), RaftClusterError> {
        let is_valid_id = |id: &str| kiln_types::is_valid_safe_id(id, 128);
        if !is_valid_id(&self.node_id) {
            return Err(RaftClusterError::InvalidConfig(format!(
                "node id {:?} must be 1-128 ASCII letters, digits, '-', '_' or '.'",
                self.node_id
            )));
        }
        if let Some(peer) = self.peers.keys().find(|peer| !is_valid_id(peer)) {
            return Err(RaftClusterError::InvalidConfig(format!(
                "peer id {peer:?} must be 1-128 ASCII letters, digits, '-', '_' or '.'"
            )));
        }
        if self.peers.contains_key(&self.node_id) {
            return Err(RaftClusterError::InvalidConfig(
                "--cluster-peer must not name the local node".to_owned(),
            ));
        }
        for member_id in self.member_roles.keys() {
            if member_id != &self.node_id && !self.peers.contains_key(member_id) {
                return Err(RaftClusterError::InvalidConfig(format!(
                    "member role target {member_id:?} is not a configured cluster member"
                )));
            }
        }
        let mut full_voters = 0usize;
        let mut witnesses = 0usize;
        let mut learners = 0usize;
        for id in self.all_members() {
            match self.role_of(&id) {
                MemberRole::Voter => full_voters = full_voters.saturating_add(1),
                MemberRole::Witness => witnesses = witnesses.saturating_add(1),
                MemberRole::Learner => learners = learners.saturating_add(1),
            }
        }
        if full_voters == 0 {
            return Err(RaftClusterError::InvalidConfig(
                "cluster requires at least one full Voter eligible to lead".to_owned(),
            ));
        }
        let voting_total = full_voters.saturating_add(witnesses);
        if voting_total != 3 && voting_total != 5 {
            return Err(RaftClusterError::InvalidConfig(format!(
                "molten-raft-core requires 3 or 5 odd-parity voting members (voters + witnesses), got {voting_total} (voters={full_voters}, witnesses={witnesses}, learners={learners})"
            )));
        }
        if learners > molten_raft_core::model::MAX_STATIC_LEARNERS {
            return Err(RaftClusterError::InvalidConfig(format!(
                "non-voting learner count {learners} exceeds static bound {}",
                molten_raft_core::model::MAX_STATIC_LEARNERS
            )));
        }
        let distinct: BTreeSet<&SocketAddr> = self.peers.values().collect();
        if distinct.len() != self.peers.len() || distinct.contains(&self.listen) {
            return Err(RaftClusterError::InvalidConfig(
                "peer and listen addresses must be distinct".to_owned(),
            ));
        }
        if self.tick < Duration::from_millis(MIN_TICK_MS)
            || self.tick > Duration::from_millis(MAX_TICK_MS)
        {
            return Err(RaftClusterError::InvalidConfig(format!(
                "cluster tick {}ms must be in {MIN_TICK_MS}..={MAX_TICK_MS}ms",
                self.tick.as_millis()
            )));
        }
        if self.commit_timeout.is_zero() {
            return Err(RaftClusterError::InvalidConfig(
                "commit timeout must be positive".to_owned(),
            ));
        }
        if let Some(preferred) = &self.preferred_leader {
            if preferred != &self.node_id && !self.peers.contains_key(preferred) {
                return Err(RaftClusterError::InvalidConfig(format!(
                    "preferred leader {preferred:?} is not a configured cluster voter"
                )));
            }
            if !self.role_of(preferred).may_initiate_election() {
                return Err(RaftClusterError::InvalidConfig(format!(
                    "preferred leader {preferred:?} has role {:?} and cannot initiate elections",
                    self.role_of(preferred)
                )));
            }
        }
        if self.snapshot_threshold_entries == 0
            || self.snapshot_threshold_entries >= molten_raft_core::model::MAX_REPLICA_LOG_ENTRIES
        {
            return Err(RaftClusterError::InvalidConfig(format!(
                "snapshot threshold {} must be in 1..{}",
                self.snapshot_threshold_entries,
                molten_raft_core::model::MAX_REPLICA_LOG_ENTRIES
            )));
        }
        if self.max_snapshot_bytes == 0 || self.max_snapshot_bytes > MAX_SNAPSHOT_IMAGE_BYTES {
            return Err(RaftClusterError::InvalidConfig(format!(
                "max snapshot bytes {} must be in 1..={MAX_SNAPSHOT_IMAGE_BYTES}",
                self.max_snapshot_bytes
            )));
        }
        for (voter_id, url) in &self.peer_api_urls {
            if voter_id != &self.node_id && !self.peers.contains_key(voter_id) {
                return Err(RaftClusterError::InvalidConfig(format!(
                    "peer api url voter {voter_id:?} is not a configured cluster voter"
                )));
            }
            let _normalized = normalize_peer_api_url(url)?;
        }
        Ok(())
    }
}

/// Validate and normalize one `--cluster-peer-api` URL (`http://host:port` or
/// `iroh://<64-hex>@<ip:port>`, optional single trailing `/`, no control chars
/// or whitespace).
pub(crate) fn normalize_peer_api_url(raw: &str) -> Result<String, RaftClusterError> {
    if raw
        .bytes()
        .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
    {
        return Err(RaftClusterError::InvalidConfig(format!(
            "peer api url {raw:?} must not contain control characters or whitespace"
        )));
    }
    if raw.starts_with(crate::service::net::IROH_URL_SCHEME) {
        let (endpoint_id, socket_addr) = crate::service::net::parse_iroh_endpoint_url(raw)
            .map_err(|err| {
                RaftClusterError::InvalidConfig(format!("peer api url {raw:?}: {err}"))
            })?;
        return Ok(format!("iroh://{}@{socket_addr}", endpoint_id.to_hex()));
    }
    let after_scheme = raw.strip_prefix("http://").ok_or_else(|| {
        RaftClusterError::InvalidConfig(format!(
            "peer api url {raw:?} must start with http:// or iroh://"
        ))
    })?;
    let authority = after_scheme.strip_suffix('/').unwrap_or(after_scheme);
    let host_port = authority.rsplit_once(':');
    let valid_host_port = host_port.is_some_and(|(host, port)| {
        let valid_host = if let Some(bracketed) = host.strip_prefix('[') {
            bracketed
                .strip_suffix(']')
                .is_some_and(|inner| inner.parse::<std::net::Ipv6Addr>().is_ok())
        } else {
            !host.is_empty() && !host.contains(':') && !host.contains('[') && !host.contains(']')
        };
        valid_host && port.parse::<u16>().is_ok_and(|p| p > 0)
    });
    if authority.is_empty()
        || authority.contains('/')
        || authority.contains('@')
        || authority.contains('?')
        || authority.contains('#')
        || !valid_host_port
    {
        return Err(RaftClusterError::InvalidConfig(format!(
            "peer api url {raw:?} must be http://host:port"
        )));
    }
    Ok(format!("http://{authority}"))
}

fn resolve_address(text: &str) -> Result<SocketAddr, RaftClusterError> {
    text.to_socket_addrs()
        .map_err(|err| RaftClusterError::InvalidConfig(format!("address {text:?}: {err}")))?
        .next()
        .ok_or_else(|| RaftClusterError::InvalidConfig(format!("address {text:?} resolved empty")))
}

/// Load the shared cluster secret from `path` and derive the frame key.
///
/// The file must be a regular, non-symlink file of at most
/// [`MAX_CLUSTER_KEY_FILE_BYTES`]; trailing whitespace is ignored and the rest
/// must be at least [`wire::MIN_CLUSTER_SECRET_BYTES`] bytes. The secret buffer is
/// zeroized after derivation. Restricting the file to its owner (mode `0600`,
/// or a systemd credential) is the deployment's job: this portable loader
/// cannot inspect Unix permission bits.
///
/// # Errors
/// Returns a diagnostic naming the refused property.
pub fn load_cluster_key(path: &std::path::Path) -> Result<ClusterKey, RaftClusterError> {
    let invalid = |what: String| {
        RaftClusterError::InvalidConfig(format!("--cluster-key-file {}: {what}", path.display()))
    };
    let link = std::fs::symlink_metadata(path).map_err(|err| invalid(err.to_string()))?;
    if link.file_type().is_symlink() {
        return Err(invalid("must not be a symlink".to_owned()));
    }
    let mut file = std::fs::File::open(path).map_err(|err| invalid(err.to_string()))?;
    let metadata = file.metadata().map_err(|err| invalid(err.to_string()))?;
    if !metadata.is_file() {
        return Err(invalid("must be a regular file".to_owned()));
    }
    if metadata.len() > MAX_CLUSTER_KEY_FILE_BYTES {
        return Err(invalid(format!(
            "exceeds {MAX_CLUSTER_KEY_FILE_BYTES} bytes"
        )));
    }
    let mut secret = zeroize::Zeroizing::new(Vec::new());
    std::io::Read::read_to_end(
        &mut std::io::Read::take(&mut file, MAX_CLUSTER_KEY_FILE_BYTES.saturating_add(1)),
        &mut secret,
    )
    .map_err(|err| invalid(err.to_string()))?;
    if !u64::try_from(secret.len()).is_ok_and(|len| len <= MAX_CLUSTER_KEY_FILE_BYTES) {
        return Err(invalid(format!(
            "exceeds {MAX_CLUSTER_KEY_FILE_BYTES} bytes"
        )));
    }
    let trimmed = secret.trim_ascii_end();
    ClusterKey::derive(trimmed).map_err(|err| invalid(err.to_string()))
}

/// Live cluster role, term, quorum, and fencing telemetry of one voter,
/// published under `control_plane.cluster` in `/v1/health`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ClusterTelemetry {
    pub enabled: bool,
    pub node_id: String,
    pub listen: String,
    pub voters: Vec<String>,
    pub peer_count: usize,
    pub quorum_size: usize,
    /// `leader`, `follower`, or `candidate`.
    pub role: String,
    pub lifecycle: String,
    pub term: u64,
    pub leader_id: Option<String>,
    pub preferred_leader: Option<String>,
    /// Active logical Raft tick interval in milliseconds (`--cluster-tick-ms`).
    pub tick_ms: u64,
    pub commit_index: u64,
    pub last_log_index: u64,
    /// Leader: a quorum acknowledged its term within one election timeout.
    /// Follower: it follows a known leader of its current term.
    pub has_quorum: bool,
    /// True iff this voter is the seeded, fenced leader currently able to admit
    /// commits (`verify_leader().is_ok()`).
    pub leader_ready: bool,
    /// The current term's fencing token once its term-start entry committed.
    pub fencing_token: Option<u64>,
    pub highest_fencing_token: u64,
    pub leader_fence: Option<LeaderFence>,
    pub applied_commits: u64,
    pub last_applied_fencing_token: u64,
    pub recent_commits: Vec<AppliedCommit>,
    pub rejected_commits: Vec<RejectedCommit>,
    pub snapshots_installed: u64,
    pub apply_halted: Option<String>,
    pub last_error: Option<String>,
    pub isolated: bool,
    pub peer_frames_received: u64,
    pub peer_frames_rejected: u64,
    pub peer_frames_dropped: u64,
    /// Peer frames refused for failing cluster-key authentication.
    pub frames_unauthenticated: u64,
    /// Raft §3.10 `TransferLeadership` frames this voter sent as the outgoing
    /// leader toward the preferred voter.
    pub leadership_transfers_sent: u64,
    /// Raft §3.10 `TransferLeadership` frames this voter accepted and answered
    /// by campaigning.
    pub leadership_transfers_accepted: u64,
}

/// The running cluster voter shared by the API commit gate, the health status,
/// and the supervisor.
#[derive(Debug)]
pub struct ClusterCoordinator {
    node: node::RaftNode,
}

impl ClusterCoordinator {
    /// Bind the peer listener and start the voter whose committed commands
    /// `applier` executes against the local store (with an in-memory snapshotter).
    ///
    /// # Errors
    /// Returns a configuration, bind, recovery, or bootstrap failure.
    pub fn start(
        settings: ClusterSettings,
        applier: ReplicaApplier,
    ) -> Result<Self, RaftClusterError> {
        Self::start_with_snapshotter(settings, applier, ReplicaSnapshotter::in_memory())
    }

    /// Bind the peer listener and start the voter with explicit state-machine
    /// applier and store snapshotter.
    ///
    /// # Errors
    /// Returns a configuration, bind, recovery, or bootstrap failure.
    pub fn start_with_snapshotter(
        settings: ClusterSettings,
        applier: ReplicaApplier,
        snapshotter: ReplicaSnapshotter,
    ) -> Result<Self, RaftClusterError> {
        settings.validate()?;
        Ok(Self {
            node: node::RaftNode::start(settings, applier, snapshotter)?,
        })
    }

    /// The bound peer listener address.
    #[must_use]
    pub fn local_addr(&self) -> SocketAddr {
        self.node.local_addr()
    }

    /// Configured API base URL (`http://host:port` or `iroh://<64-hex>@<ip:port>`)
    /// for voter `node_id`, if any.
    #[must_use]
    pub fn peer_api_url(&self, node_id: &str) -> Option<&str> {
        self.node.peer_api_url(node_id)
    }

    /// Configured local Ed25519 Iroh secret key path used for `iroh://`
    /// follower-to-leader forwarding, if any.
    #[must_use]
    pub fn iroh_secret_key_path(&self) -> Option<&std::path::Path> {
        self.node.iroh_secret_key_path()
    }

    /// Handle to the cluster voter's dedicated multi-threaded Tokio runtime.
    pub(crate) fn runtime_handle(&self) -> tokio::runtime::Handle {
        self.node.runtime_handle()
    }

    /// Derived cluster-wide BLAKE3 authentication key.
    #[must_use]
    pub fn cluster_key(&self) -> &ClusterKey {
        self.node.cluster_key()
    }

    /// Local Raft voter node identifier.
    #[must_use]
    pub fn node_id(&self) -> &str {
        self.node.node_id()
    }

    /// Whether `node_id` is a configured remote Raft peer (never `self.node_id()`).
    #[must_use]
    pub fn has_peer(&self, node_id: &str) -> bool {
        self.node.has_peer(node_id)
    }

    /// Current leader node ID hint observed by this voter, if known.
    #[must_use]
    pub fn leader_hint(&self) -> Option<String> {
        self.node.leader_hint()
    }

    /// Whether this voter currently holds the Raft leader role.
    #[must_use]
    pub fn is_leader(&self) -> bool {
        self.node.is_leader()
    }

    /// Check and insert `(forwarding_node_id, nonce)` into this voter's bounded
    /// HTTP forwarding replay cache.
    ///
    /// # Errors
    /// Returns a diagnostic if the nonce was already seen within the skew window
    /// or the replay cache is saturated.
    pub(crate) fn record_forward_nonce(
        &self,
        forwarding_node_id: &str,
        nonce: &str,
        ts_ms: u64,
        now_ms: u64,
    ) -> Result<(), String> {
        self.node
            .record_forward_nonce(forwarding_node_id, nonce, ts_ms, now_ms)
    }

    /// Current telemetry; a poisoned replica lock reports a disabled document
    /// with the error rather than failing `/v1/health`.
    #[must_use]
    pub fn telemetry_json(&self) -> serde_json::Value {
        match self.node.telemetry() {
            Ok(telemetry) => serde_json::to_value(telemetry).unwrap_or_else(
                |err| serde_json::json!({ "enabled": true, "error": err.to_string() }),
            ),
            Err(err) => serde_json::json!({ "enabled": true, "error": err.to_string() }),
        }
    }

    /// Typed telemetry.
    ///
    /// # Errors
    /// Returns a poisoned-lock failure.
    pub fn telemetry(&self) -> Result<ClusterTelemetry, RaftClusterError> {
        self.node.telemetry()
    }

    /// Verify that this node is the ready leader of its current term and mint
    /// the sealed proof a commit must present.
    ///
    /// # Errors
    /// Returns why this node cannot admit commits now.
    pub fn verify_leader(&self) -> Result<VerifiedLeaderFence, CommitRefusal> {
        self.node.verify_leader()
    }

    /// Commit `intent` through a Raft quorum under `proof`, consuming it, and
    /// wait for this leader's state machine to apply it.
    ///
    /// # Errors
    /// Returns a stale or foreign fence, an oversized command, a lost
    /// leadership, or a commit that did not reach quorum and apply in time.
    pub fn commit(
        &self,
        proof: VerifiedLeaderFence,
        intent: CommitIntent,
        observed_ms: u64,
    ) -> Result<ClusterCommit, CommitRefusal> {
        self.node.commit(&proof, intent, observed_ms)
    }

    /// The bounded history of commits this replica applied, in log order.
    ///
    /// # Errors
    /// Returns a poisoned-lock failure.
    pub fn applied(&self) -> Result<Vec<AppliedCommit>, RaftClusterError> {
        self.node.applied()
    }

    /// Initiate a controlled Raft §3.10 leadership transfer from this leader to
    /// remote voter `target_id`.
    ///
    /// # Errors
    /// Returns an error if this node is not the current leader, is shutting
    /// down, or `target_id` is not a configured remote voter.
    pub fn transfer_leadership(&self, target_id: &str) -> Result<(), RaftClusterError> {
        self.node.transfer_leadership(target_id)
    }

    /// Partition or heal this voter (fault injection for tests).
    #[cfg(test)]
    pub(crate) fn set_isolated(&self, isolated: bool) {
        self.node.set_isolated(isolated);
    }

    /// Stop the voter and join its threads. Idempotent.
    ///
    /// # Errors
    /// Returns a replica stop failure after every thread was joined.
    pub fn shutdown(&self) -> Result<(), RaftClusterError> {
        self.node.shutdown()
    }
}
