//! Client side of the peer protocol: fenced writes and status queries over a
//! short-lived TCP connection.

use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use super::wire::{FrameRead, FrameReader, PeerFrame, write_frame};
use super::{
    ClusterNodeStatus, ClusterWriteReceipt, ClusterWriteRejection, ClusterWriteRequest,
    RaftClusterError,
};

const CLIENT_READ_POLL: Duration = Duration::from_millis(50);

fn exchange(
    address: SocketAddr,
    request: &PeerFrame,
    timeout: Duration,
) -> Result<PeerFrame, RaftClusterError> {
    let deadline = Instant::now()
        .checked_add(timeout)
        .ok_or_else(|| RaftClusterError::InvalidConfig("client timeout overflow".to_owned()))?;
    let mut stream = TcpStream::connect_timeout(&address, timeout)
        .map_err(|err| RaftClusterError::Io(format!("connect {address}: {err}")))?;
    stream
        .set_read_timeout(Some(CLIENT_READ_POLL))
        .and_then(|()| stream.set_write_timeout(Some(timeout)))
        .and_then(|()| stream.set_nodelay(true))
        .map_err(|err| RaftClusterError::Io(format!("configure client stream: {err}")))?;
    write_frame(&mut stream, request)?;
    let mut reader = FrameReader::default();
    loop {
        match reader.read(&mut stream)? {
            FrameRead::Frame(frame) => return Ok(*frame),
            FrameRead::Closed => {
                return Err(RaftClusterError::Io(format!(
                    "{address} closed the connection before responding"
                )));
            }
            FrameRead::Idle if Instant::now() >= deadline => {
                return Err(RaftClusterError::Io(format!(
                    "{address} did not respond within {timeout:?}"
                )));
            }
            FrameRead::Idle => {}
        }
    }
}

/// Submit a fenced write to the node at `address` and wait for its verdict.
pub fn submit_write_over_tcp(
    address: SocketAddr,
    request: &ClusterWriteRequest,
    timeout: Duration,
) -> Result<ClusterWriteReceipt, ClusterWriteRejection> {
    let frame = PeerFrame::ClientWrite {
        request: request.clone(),
    };
    match exchange(address, &frame, timeout) {
        Ok(PeerFrame::ClientWriteResult { result }) => result,
        Ok(_) => Err(ClusterWriteRejection::Transport {
            reason: "unexpected response frame".to_owned(),
        }),
        Err(err) => Err(ClusterWriteRejection::Transport {
            reason: err.to_string(),
        }),
    }
}

/// Query the status of the node at `address`.
pub fn query_status_over_tcp(
    address: SocketAddr,
    timeout: Duration,
) -> Result<ClusterNodeStatus, RaftClusterError> {
    match exchange(address, &PeerFrame::StatusRequest, timeout)? {
        PeerFrame::StatusResponse { status } => Ok(*status),
        _ => Err(RaftClusterError::Codec(
            "unexpected response to status request".to_owned(),
        )),
    }
}
