use kiln_aspen_host::cluster::PeerClusterArguments;
use kiln_aspen_host::error::{HostBridgeError, Result};

const PROFILE_ARGUMENT: &str = "--aspen-profile";
const RADICLE_PROFILE_ARGUMENT: &str = "--radicle-profile";
const SOCKET_ARGUMENT: &str = "--socket";
const EXTENSION_ARGUMENT: &str = "--extension";
const STATE_ROOT_ARGUMENT: &str = "--state-root";
const MAXIMUM_REQUESTS_ARGUMENT: &str = "--max-requests";
const TIMEOUT_MILLISECONDS_ARGUMENT: &str = "--timeout-ms";
const POLL_INTERVAL_MILLISECONDS_ARGUMENT: &str = "--poll-interval-ms";
const CLUSTER_NODE_ID_ARGUMENT: &str = "--cluster-node-id";
const CLUSTER_LISTEN_ARGUMENT: &str = "--cluster-listen";
const CLUSTER_PEER_ARGUMENT: &str = "--cluster-peer";
const CLUSTER_TICK_MILLISECONDS_ARGUMENT: &str = "--cluster-tick-ms";
/// A five-voter cluster names four peers.
const MAXIMUM_CLUSTER_PEERS: usize = 4;
const MAXIMUM_ARGUMENT_PAIRS: usize = 8 + 3 + MAXIMUM_CLUSTER_PEERS;

#[derive(Debug, Default)]
struct ArgumentFields {
    aspen_profile: Option<std::path::PathBuf>,
    radicle_profile: Option<std::path::PathBuf>,
    socket: Option<std::path::PathBuf>,
    extension: Option<std::path::PathBuf>,
    state_root: Option<std::path::PathBuf>,
    maximum_requests: Option<usize>,
    timeout_milliseconds: Option<u64>,
    poll_interval_milliseconds: Option<u64>,
    cluster_node_id: Option<String>,
    cluster_listen: Option<String>,
    cluster_peers: Vec<String>,
    cluster_tick_milliseconds: Option<u64>,
}

#[derive(Debug)]
pub(super) struct Arguments {
    pub(super) aspen_profile: std::path::PathBuf,
    pub(super) radicle_profile: std::path::PathBuf,
    pub(super) socket: std::path::PathBuf,
    pub(super) extension: std::path::PathBuf,
    pub(super) state_root: std::path::PathBuf,
    pub(super) maximum_requests: usize,
    pub(super) timeout_milliseconds: u64,
    pub(super) poll_interval_milliseconds: u64,
    pub(super) peer_cluster: Option<PeerClusterArguments>,
}

pub(super) fn parse_arguments(mut arguments: impl Iterator<Item = String>) -> Result<Arguments> {
    let mut fields = ArgumentFields::default();
    for _argument_index in 0..MAXIMUM_ARGUMENT_PAIRS {
        let Some(argument) = arguments.next() else {
            break;
        };
        let value = arguments
            .next()
            .ok_or_else(|| HostBridgeError::Protocol(format!("{argument} requires a value")))?;
        match argument.as_str() {
            PROFILE_ARGUMENT => set_path(&mut fields.aspen_profile, value, PROFILE_ARGUMENT)?,
            RADICLE_PROFILE_ARGUMENT => {
                set_path(&mut fields.radicle_profile, value, RADICLE_PROFILE_ARGUMENT)?;
            }
            SOCKET_ARGUMENT => set_path(&mut fields.socket, value, SOCKET_ARGUMENT)?,
            EXTENSION_ARGUMENT => {
                set_path(&mut fields.extension, value, EXTENSION_ARGUMENT)?;
            }
            STATE_ROOT_ARGUMENT => {
                set_path(&mut fields.state_root, value, STATE_ROOT_ARGUMENT)?;
            }
            MAXIMUM_REQUESTS_ARGUMENT => set_usize(
                &mut fields.maximum_requests,
                &value,
                MAXIMUM_REQUESTS_ARGUMENT,
            )?,
            TIMEOUT_MILLISECONDS_ARGUMENT => set_u64(
                &mut fields.timeout_milliseconds,
                &value,
                TIMEOUT_MILLISECONDS_ARGUMENT,
            )?,
            POLL_INTERVAL_MILLISECONDS_ARGUMENT => set_u64(
                &mut fields.poll_interval_milliseconds,
                &value,
                POLL_INTERVAL_MILLISECONDS_ARGUMENT,
            )?,
            CLUSTER_NODE_ID_ARGUMENT => {
                set_string(&mut fields.cluster_node_id, value, CLUSTER_NODE_ID_ARGUMENT)?;
            }
            CLUSTER_LISTEN_ARGUMENT => {
                set_string(&mut fields.cluster_listen, value, CLUSTER_LISTEN_ARGUMENT)?;
            }
            CLUSTER_PEER_ARGUMENT => {
                if fields.cluster_peers.len() >= MAXIMUM_CLUSTER_PEERS {
                    return Err(HostBridgeError::Protocol(format!(
                        "{CLUSTER_PEER_ARGUMENT} exceeds {MAXIMUM_CLUSTER_PEERS} peers",
                    )));
                }
                fields.cluster_peers.push(value);
            }
            CLUSTER_TICK_MILLISECONDS_ARGUMENT => set_u64(
                &mut fields.cluster_tick_milliseconds,
                &value,
                CLUSTER_TICK_MILLISECONDS_ARGUMENT,
            )?,
            _ => {
                return Err(HostBridgeError::Protocol(format!(
                    "unknown argument {argument}",
                )));
            }
        }
    }
    if arguments.next().is_some() {
        return Err(HostBridgeError::Protocol(
            "argument count exceeds the closed host interface".to_string(),
        ));
    }
    finish_arguments(fields)
}

fn finish_arguments(fields: ArgumentFields) -> Result<Arguments> {
    let peer_cluster = finish_peer_cluster(
        fields.cluster_node_id,
        fields.cluster_listen,
        fields.cluster_peers,
        fields.cluster_tick_milliseconds,
    )?;
    Ok(Arguments {
        aspen_profile: required(fields.aspen_profile, PROFILE_ARGUMENT)?,
        radicle_profile: required(fields.radicle_profile, RADICLE_PROFILE_ARGUMENT)?,
        socket: required(fields.socket, SOCKET_ARGUMENT)?,
        extension: required(fields.extension, EXTENSION_ARGUMENT)?,
        state_root: required(fields.state_root, STATE_ROOT_ARGUMENT)?,
        maximum_requests: required(fields.maximum_requests, MAXIMUM_REQUESTS_ARGUMENT)?,
        timeout_milliseconds: required(fields.timeout_milliseconds, TIMEOUT_MILLISECONDS_ARGUMENT)?,
        poll_interval_milliseconds: required(
            fields.poll_interval_milliseconds,
            POLL_INTERVAL_MILLISECONDS_ARGUMENT,
        )?,
        peer_cluster,
    })
}

/// Peer-cluster flags are all-or-nothing: a node id and listen address plus at
/// least one peer start a voter; no cluster flag keeps the single-node host.
fn finish_peer_cluster(
    node_id: Option<String>,
    listen: Option<String>,
    peers: Vec<String>,
    tick_milliseconds: Option<u64>,
) -> Result<Option<PeerClusterArguments>> {
    if node_id.is_none() && listen.is_none() && peers.is_empty() && tick_milliseconds.is_none() {
        return Ok(None);
    }
    if peers.is_empty() {
        return Err(HostBridgeError::Protocol(format!(
            "{CLUSTER_PEER_ARGUMENT} is required with peer-cluster flags",
        )));
    }
    Ok(Some(PeerClusterArguments {
        node_id: required(node_id, CLUSTER_NODE_ID_ARGUMENT)?,
        listen: required(listen, CLUSTER_LISTEN_ARGUMENT)?,
        peers,
        tick_milliseconds,
    }))
}

fn set_string(field: &mut Option<String>, value: String, label: &'static str) -> Result<()> {
    if field.is_some() {
        return Err(HostBridgeError::Protocol(format!("{label} is duplicated",)));
    }
    *field = Some(value);
    Ok(())
}

fn set_path(
    field: &mut Option<std::path::PathBuf>,
    value: String,
    label: &'static str,
) -> Result<()> {
    if field.is_some() {
        return Err(HostBridgeError::Protocol(format!("{label} is duplicated",)));
    }
    *field = Some(std::path::PathBuf::from(value));
    Ok(())
}

fn set_usize(field: &mut Option<usize>, value: &str, label: &'static str) -> Result<()> {
    if field.is_some() {
        return Err(HostBridgeError::Protocol(format!("{label} is duplicated",)));
    }
    let parsed = value
        .parse::<usize>()
        .map_err(|_| HostBridgeError::Protocol(format!("{label} is not a positive integer")))?;
    if parsed == 0 {
        return Err(HostBridgeError::Protocol(format!(
            "{label} must be positive",
        )));
    }
    *field = Some(parsed);
    Ok(())
}

fn set_u64(field: &mut Option<u64>, value: &str, label: &'static str) -> Result<()> {
    if field.is_some() {
        return Err(HostBridgeError::Protocol(format!("{label} is duplicated",)));
    }
    let parsed = value
        .parse::<u64>()
        .map_err(|_| HostBridgeError::Protocol(format!("{label} is not a positive integer")))?;
    if parsed == 0 {
        return Err(HostBridgeError::Protocol(format!(
            "{label} must be positive",
        )));
    }
    *field = Some(parsed);
    Ok(())
}

fn required<T>(value: Option<T>, label: &'static str) -> Result<T> {
    value.ok_or_else(|| HostBridgeError::Protocol(format!("{label} is required")))
}
