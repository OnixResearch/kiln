use std::io::Read;

use kiln_adapter_aspen::raft_cluster::{RaftClusterNode, RaftPeerConfig};
use kiln_aspen_host::error::{HostBridgeError, Result};
use rustix::fs::{FileType, Mode, OFlags};

use super::arguments::ClusterArguments;

/// Upper bound on the cluster key file; the secret itself needs only 32 bytes.
pub(super) const CLUSTER_KEY_FILE_MAXIMUM_BYTES: u64 = 4096;
const KEY_FILE_OVERFLOW_SENTINEL_BYTES: u64 = 1;
const NON_OWNER_PERMISSION_BITS: u32 = 0o077;

/// Read the cluster secret, derive the peer configuration, and start serving
/// Raft peer traffic on the listen address.
pub(super) fn start_cluster(arguments: &ClusterArguments) -> Result<RaftClusterNode> {
    let secret = read_cluster_secret(&arguments.key_file)?;
    let config = cluster_config(arguments, &secret)?;
    RaftClusterNode::bind_and_start(config)
        .map_err(|error| HostBridgeError::Io(format!("start Raft cluster node: {error}")))
}

pub(super) fn cluster_config(
    arguments: &ClusterArguments,
    secret: &[u8],
) -> Result<RaftPeerConfig> {
    RaftPeerConfig::from_flag_values(
        &arguments.node_id,
        &arguments.listen,
        &arguments.peers,
        None,
        secret,
    )
    .map_err(|error| HostBridgeError::Admission(format!("Raft cluster: {error}")))
}

/// Stop the cluster node, joining its threads.
pub(super) fn shutdown_cluster(node: RaftClusterNode) -> Result<()> {
    node.shutdown()
        .map(drop)
        .map_err(|error| HostBridgeError::Io(format!("shut down Raft cluster node: {error}")))
}

/// Read the shared cluster secret from an owner-only regular file. Symlinks,
/// non-regular files, group/other-accessible modes, and oversized files are
/// refused; trailing line terminators are trimmed.
pub(super) fn read_cluster_secret(path: &std::path::Path) -> Result<Vec<u8>> {
    let descriptor = rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|error| {
        HostBridgeError::Admission(format!(
            "open cluster key file (symlinks are refused): {error}"
        ))
    })?;
    let status = rustix::fs::fstat(&descriptor)
        .map_err(|error| HostBridgeError::Io(format!("inspect cluster key file: {error}")))?;
    if FileType::from_raw_mode(status.st_mode) != FileType::RegularFile {
        return Err(HostBridgeError::Admission(
            "cluster key file must be a regular file".to_string(),
        ));
    }
    if status.st_mode & NON_OWNER_PERMISSION_BITS != 0 {
        return Err(HostBridgeError::Admission(
            "cluster key file must not be group- or other-accessible (use mode 0600)".to_string(),
        ));
    }
    let declared_bytes = u64::try_from(status.st_size).map_err(|_| {
        HostBridgeError::Admission("cluster key file reports a negative size".to_string())
    })?;
    if declared_bytes > CLUSTER_KEY_FILE_MAXIMUM_BYTES {
        return Err(oversized_key_file());
    }
    let mut secret = Vec::new();
    std::fs::File::from(descriptor)
        .take(CLUSTER_KEY_FILE_MAXIMUM_BYTES + KEY_FILE_OVERFLOW_SENTINEL_BYTES)
        .read_to_end(&mut secret)
        .map_err(|error| HostBridgeError::Io(format!("read cluster key file: {error}")))?;
    if u64::try_from(secret.len()).map_or(true, |bytes| bytes > CLUSTER_KEY_FILE_MAXIMUM_BYTES) {
        return Err(oversized_key_file());
    }
    while matches!(secret.last(), Some(b'\n' | b'\r')) {
        secret.pop();
    }
    Ok(secret)
}

fn oversized_key_file() -> HostBridgeError {
    HostBridgeError::Admission(format!(
        "cluster key file exceeds {CLUSTER_KEY_FILE_MAXIMUM_BYTES} bytes"
    ))
}
