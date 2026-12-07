//! Optional multi-node Molten Raft and Dataspace peer hosted beside the Aspen
//! service socket.
//!
//! The host admits peer-cluster flags, starts one `kiln-adapter-aspen` Raft
//! voter on its peer listener before the native runtime starts, reports quorum
//! status at startup and shutdown, and stops the voter after the service
//! socket drains.

use kiln_adapter_aspen::raft_cluster::{ClusterNodeStatus, RaftClusterNode, RaftPeerConfig};

use crate::error::{HostBridgeError, Result};

/// Host flag values naming this voter, its peer listener, and its peers.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PeerClusterArguments {
    pub node_id: String,
    pub listen: String,
    /// `<node-id>=<host:port>` for every other voter.
    pub peers: Vec<String>,
    pub tick_milliseconds: Option<u64>,
}

impl PeerClusterArguments {
    pub fn config(&self) -> Result<RaftPeerConfig> {
        RaftPeerConfig::from_flag_values(
            &self.node_id,
            &self.listen,
            &self.peers,
            self.tick_milliseconds,
        )
        .map_err(|error| HostBridgeError::Admission(format!("peer cluster: {error}")))
    }
}

/// A running peer-cluster voter owned by the host process.
#[derive(Debug)]
pub struct HostPeerCluster {
    node: RaftClusterNode,
}

impl HostPeerCluster {
    pub fn start(arguments: &PeerClusterArguments) -> Result<Self> {
        let node = RaftClusterNode::bind_and_start(arguments.config()?)
            .map_err(|error| HostBridgeError::Io(format!("peer cluster start: {error}")))?;
        Ok(Self { node })
    }

    #[must_use]
    pub fn local_addr(&self) -> std::net::SocketAddr {
        self.node.local_addr()
    }

    pub fn quorum_status(&self) -> Result<ClusterNodeStatus> {
        self.node
            .status()
            .map_err(|error| HostBridgeError::State(format!("peer cluster status: {error}")))
    }

    /// Stop the voter, close its sockets, join its threads, and return its
    /// final status.
    pub fn shutdown(self) -> Result<ClusterNodeStatus> {
        self.node
            .shutdown()
            .map_err(|error| HostBridgeError::State(format!("peer cluster shutdown: {error}")))
    }
}

/// One-line quorum report for host logs and health probes.
#[must_use]
pub fn describe_quorum(status: &ClusterNodeStatus) -> String {
    format!(
        "kiln-aspen peer {} ({}) role={} lifecycle={} term={} leader={} quorum={} voters={} quorum_size={} commit={} head_rv={} digest={}",
        status.node_id,
        status.listen_addr,
        status.role,
        status.lifecycle,
        status.term,
        status.leader_id.as_deref().unwrap_or("none"),
        if status.has_quorum { "ok" } else { "lost" },
        status.voters.len(),
        status.quorum_size,
        status.commit_index,
        status.head_rv,
        status.state_digest,
    )
}

#[cfg(test)]
#[path = "cluster/tests.rs"]
mod tests;
