use super::*;

const NODE_IDS: [&str; 3] = ["host-a", "host-b", "host-c"];
const TEST_TICK_MILLISECONDS: u64 = 25;
const QUORUM_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
const POLL: std::time::Duration = std::time::Duration::from_millis(20);

fn reserve_loopback_addresses() -> Result<Vec<String>> {
    let listeners = NODE_IDS
        .iter()
        .map(|_| std::net::TcpListener::bind("127.0.0.1:0"))
        .collect::<std::io::Result<Vec<_>>>()
        .map_err(|error| HostBridgeError::Io(format!("reserve port: {error}")))?;
    listeners
        .iter()
        .map(|listener| {
            listener
                .local_addr()
                .map(|address| address.to_string())
                .map_err(|error| HostBridgeError::Io(format!("reserved address: {error}")))
        })
        .collect()
}

fn peer_arguments(addresses: &[String]) -> Vec<PeerClusterArguments> {
    NODE_IDS
        .iter()
        .zip(addresses)
        .map(|(node_id, listen)| PeerClusterArguments {
            node_id: (*node_id).to_string(),
            listen: listen.clone(),
            peers: NODE_IDS
                .iter()
                .zip(addresses)
                .filter(|(peer, _)| peer != &node_id)
                .map(|(peer, address)| format!("{peer}={address}"))
                .collect(),
            tick_milliseconds: Some(TEST_TICK_MILLISECONDS),
        })
        .collect()
}

#[test]
fn host_peers_reach_quorum_report_it_and_shut_down_gracefully() -> Result<()> {
    let addresses = reserve_loopback_addresses()?;
    let clusters = peer_arguments(&addresses)
        .iter()
        .map(HostPeerCluster::start)
        .collect::<Result<Vec<_>>>()?;

    let started = std::time::Instant::now();
    let statuses = loop {
        let statuses = clusters
            .iter()
            .map(HostPeerCluster::quorum_status)
            .collect::<Result<Vec<_>>>()?;
        let leaders = statuses.iter().filter(|status| status.is_leader()).count();
        if leaders == 1 && statuses.iter().all(|status| status.has_quorum) {
            break statuses;
        }
        if started.elapsed() > QUORUM_TIMEOUT {
            return Err(HostBridgeError::State(format!(
                "no quorum within {QUORUM_TIMEOUT:?}: {statuses:?}"
            )));
        }
        std::thread::sleep(POLL);
    };
    for status in &statuses {
        assert_eq!(status.voters.len(), NODE_IDS.len());
        assert_eq!(status.quorum_size, 2);
        assert!(describe_quorum(status).contains("quorum=ok"));
    }

    for cluster in clusters {
        let status = cluster.shutdown()?;
        assert_eq!(status.lifecycle, "stopped");
        assert!(describe_quorum(&status).contains("quorum=lost"));
    }
    Ok(())
}

#[test]
fn peer_arguments_reject_an_even_voter_set() {
    let arguments = PeerClusterArguments {
        node_id: "host-a".to_string(),
        listen: "127.0.0.1:7201".to_string(),
        peers: vec!["host-b=127.0.0.1:7202".to_string()],
        tick_milliseconds: None,
    };
    assert!(matches!(
        arguments.config(),
        Err(HostBridgeError::Admission(_))
    ));
}
