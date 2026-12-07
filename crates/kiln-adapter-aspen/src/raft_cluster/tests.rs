use std::collections::BTreeMap;
use std::io::{ErrorKind, Read};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::time::{Duration, Instant};

use molten_raft_core::model::{Message, ReplicaMessageEnvelope, ReplicatedEntry};

use super::wire::{PeerFrame, WireEnvelope, WireMessage, write_frame};
use super::*;
use crate::fleet_replication::{FleetEntityTable, FleetReplRaftIdentity, FleetRowDelta};

const NODE_IDS: [&str; 3] = ["aspen-a", "aspen-b", "aspen-c"];
const TEST_TICK: Duration = Duration::from_millis(25);
const CLIENT_TIMEOUT: Duration = Duration::from_secs(10);
const CONVERGE_TIMEOUT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(20);
const INITIAL_HEAD_RV: u64 = 100;
const TEST_KEY: ClusterKey = ClusterKey::from_bytes([0x5a; 32]);
const WRONG_KEY: ClusterKey = ClusterKey::from_bytes([0xa5; 32]);
const RAW_QUIET: Duration = Duration::from_secs(2);

type TestResult = Result<(), String>;

fn start_cluster(write_timeout: Duration) -> Result<Vec<RaftClusterNode>, String> {
    let mut listeners = Vec::new();
    let mut addresses = BTreeMap::new();
    for node_id in NODE_IDS {
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|err| err.to_string())?;
        let address = listener.local_addr().map_err(|err| err.to_string())?;
        addresses.insert(node_id.to_owned(), address);
        listeners.push((node_id, address, listener));
    }
    let mut nodes = Vec::new();
    for (node_id, address, listener) in listeners {
        let mut peers = addresses.clone();
        peers.remove(node_id);
        let mut config = RaftPeerConfig::new(node_id, address, peers, TEST_KEY);
        config.initial_head_rv = INITIAL_HEAD_RV;
        config.tick = TEST_TICK;
        config.write_timeout = write_timeout;
        nodes.push(RaftClusterNode::start(config, listener).map_err(|err| err.to_string())?);
    }
    Ok(nodes)
}

fn wait_until<T>(what: &str, mut probe: impl FnMut() -> Option<T>) -> Result<T, String> {
    let started = Instant::now();
    loop {
        if let Some(value) = probe() {
            return Ok(value);
        }
        if started.elapsed() > CONVERGE_TIMEOUT {
            return Err(format!(
                "timed out after {CONVERGE_TIMEOUT:?} waiting for {what}"
            ));
        }
        std::thread::sleep(POLL);
    }
}

fn tcp_statuses(nodes: &[&RaftClusterNode]) -> Vec<ClusterNodeStatus> {
    nodes
        .iter()
        .filter_map(|node| query_status_over_tcp(node.local_addr(), &TEST_KEY, CLIENT_TIMEOUT).ok())
        .collect()
}

/// Poll `nodes` over TCP until a fenced leader with quorum contact is
/// acknowledged by at least two of them (itself included) in its term.
fn await_ready_leader(
    nodes: &[&RaftClusterNode],
    min_term: u64,
) -> Result<ClusterNodeStatus, String> {
    wait_until("a ready, quorum-acknowledged leader", || {
        let statuses = tcp_statuses(nodes);
        let leader = statuses.iter().find(|status| {
            status.is_leader()
                && status.term >= min_term
                && status.has_quorum
                && status.leader_fence.is_some()
        })?;
        let acknowledged = statuses
            .iter()
            .filter(|status| {
                status.term == leader.term
                    && status.leader_id.as_deref() == Some(leader.node_id.as_str())
            })
            .count();
        (acknowledged >= 2).then(|| leader.clone())
    })
}

fn leader_fence(status: &ClusterNodeStatus) -> Result<LeaderFence, String> {
    status
        .leader_fence
        .clone()
        .ok_or_else(|| format!("{} reports no leader fence", status.node_id))
}

fn listen_addr(status: &ClusterNodeStatus) -> Result<SocketAddr, String> {
    status
        .listen_addr
        .parse()
        .map_err(|err| format!("{}: {err}", status.listen_addr))
}

/// Discover the current leader over TCP and commit `deltas` under its fence,
/// retrying only while leadership is moving.
fn write_via_leader(
    nodes: &[&RaftClusterNode],
    observed_ms: u64,
    deltas: &[FleetRowDelta],
) -> Result<ClusterWriteReceipt, String> {
    let started = Instant::now();
    loop {
        let leader = await_ready_leader(nodes, 1)?;
        let request = ClusterWriteRequest {
            fencing_token: leader_fence(&leader)?.token,
            observed_ms,
            deltas: deltas.to_vec(),
        };
        match submit_write_over_tcp(listen_addr(&leader)?, &TEST_KEY, &request, CLIENT_TIMEOUT) {
            Ok(receipt) => return Ok(receipt),
            Err(
                ClusterWriteRejection::NotLeader { .. }
                | ClusterWriteRejection::LeaderNotReady { .. }
                | ClusterWriteRejection::QuorumUnavailable { .. }
                | ClusterWriteRejection::StaleFencingToken { .. },
            ) if started.elapsed() < CONVERGE_TIMEOUT => std::thread::sleep(POLL),
            Err(rejection) => return Err(format!("write rejected: {rejection}")),
        }
    }
}

/// Wait until every node reports the same dataspace digest at `head_rv`.
fn await_convergence(
    nodes: &[&RaftClusterNode],
    head_rv: u64,
) -> Result<Vec<ClusterNodeStatus>, String> {
    wait_until("identical dataspace digests on every peer", || {
        let statuses = tcp_statuses(nodes);
        let first = statuses.first()?;
        let converged = statuses.len() == nodes.len()
            && statuses.iter().all(|status| {
                status.head_rv == head_rv && status.state_digest == first.state_digest
            });
        converged.then_some(statuses)
    })
}

fn claim(key: &str, holder: &str, fence: u64) -> FleetRowDelta {
    FleetRowDelta::upsert(
        FleetEntityTable::Claim,
        key,
        format!(
            r#"{{"holder":"{holder}","scope":"onixresearch/kiln crates/kiln-adapter-aspen","fence":{fence}}}"#
        ),
    )
}

fn work(key: &str, state: &str) -> FleetRowDelta {
    FleetRowDelta::upsert(
        FleetEntityTable::Session,
        key,
        format!(r#"{{"work_item":"{key}","state":"{state}","machine":"aspen3"}}"#),
    )
}

fn has_row(node: &RaftClusterNode, table: FleetEntityTable, key: &str) -> Result<bool, String> {
    Ok(node
        .rows()
        .map_err(|err| err.to_string())?
        .contains_key(&(table, key.to_owned())))
}

fn shutdown_all(nodes: Vec<RaftClusterNode>) -> TestResult {
    for node in nodes {
        let status = node.shutdown().map_err(|err| err.to_string())?;
        assert_eq!(status.lifecycle, "stopped");
        assert!(!status.has_quorum);
    }
    Ok(())
}

// r[verify kiln.storage.aspen_replication]
#[test]
fn three_tcp_peers_elect_a_leader_and_converge_identical_dataspace_digests() -> TestResult {
    // GIVEN three live voters on loopback ephemeral ports.
    let nodes = start_cluster(Duration::from_secs(5))?;
    let peers: Vec<&RaftClusterNode> = nodes.iter().collect();

    // WHEN they elect a leader over TCP.
    let leader = await_ready_leader(&peers, 1)?;
    let fence = leader_fence(&leader)?;
    assert_eq!(fencing_token_term(fence.token), leader.term);
    assert_eq!(fence.owner, leader.node_id);

    // AND normalized claim and work row-deltas commit through the leader.
    let first = write_via_leader(
        &peers,
        1,
        &[
            claim("claim-7001", "omp@aspen3", 7001),
            work("work-41", "dispatched"),
        ],
    )?;
    let second = write_via_leader(
        &peers,
        2,
        &[
            work("work-41", "running"),
            claim("claim-7002", "omp@aspen1", 7002),
        ],
    )?;
    let third = write_via_leader(
        &peers,
        3,
        &[FleetRowDelta::delete(FleetEntityTable::Claim, "claim-7001")],
    )?;
    assert_eq!(first.committed.head_rv, INITIAL_HEAD_RV + 1);
    assert_eq!(second.committed.head_rv, INITIAL_HEAD_RV + 2);
    assert_eq!(third.committed.head_rv, INITIAL_HEAD_RV + 3);
    assert!(third.log_index > second.log_index && second.log_index > first.log_index);

    // THEN every peer converges on the same head, chain tip, rows, and dataspace digest.
    let statuses = await_convergence(&peers, third.committed.head_rv)?;
    for status in &statuses {
        assert_eq!(status.last_batch_ref, third.committed.batch_ref);
        assert_eq!(status.row_count, 2);
        assert!(status.rejected_commits.is_empty());
        assert_eq!(status.apply_halted, None);
        assert!(status.peer_frames_received > 0);
    }
    let reference_rows = peers
        .first()
        .ok_or("empty cluster")?
        .rows()
        .map_err(|err| err.to_string())?;
    for node in &peers {
        assert_eq!(node.rows().map_err(|err| err.to_string())?, reference_rows);
        assert!(!has_row(node, FleetEntityTable::Claim, "claim-7001")?);
        assert!(has_row(node, FleetEntityTable::Claim, "claim-7002")?);
        assert!(has_row(node, FleetEntityTable::Session, "work-41")?);
        for receipt in [&first, &second, &third] {
            let asserted = node
                .with_replica(|replica| {
                    replica
                        .dataspace()
                        .live_assertions()
                        .iter()
                        .any(|assertion| assertion.value.value_ref() == receipt.committed.batch_ref)
                })
                .map_err(|err| err.to_string())?;
            assert!(asserted, "{} lacks dataspace assertion", node.node_id());
        }
    }
    shutdown_all(nodes)
}

// r[verify kiln.storage.aspen_replication]
#[test]
fn leader_failover_fences_the_deposed_leader_and_rejoins_without_losing_rows() -> TestResult {
    // GIVEN a converged three-node cluster holding committed claim and work rows.
    let nodes = start_cluster(Duration::from_millis(1_500))?;
    let peers: Vec<&RaftClusterNode> = nodes.iter().collect();
    let first_leader = await_ready_leader(&peers, 1)?;
    let first_fence = leader_fence(&first_leader)?;
    let before_a = write_via_leader(&peers, 10, &[claim("claim-a", "omp@aspen3", 1)])?;
    let before_b = write_via_leader(&peers, 11, &[work("work-b", "dispatched")])?;
    await_convergence(&peers, before_b.committed.head_rv)?;

    // WHEN the leader is cut off from the network.
    let deposed = peers
        .iter()
        .copied()
        .find(|node| node.node_id() == first_leader.node_id)
        .ok_or("leader node missing")?;
    let survivors: Vec<&RaftClusterNode> = peers
        .iter()
        .copied()
        .filter(|node| node.node_id() != first_leader.node_id)
        .collect();
    deposed.disconnect();

    // THEN its own stale write cannot commit without a quorum.
    let stale_local = deposed.submit_write(&ClusterWriteRequest {
        fencing_token: first_fence.token,
        observed_ms: 12,
        deltas: vec![claim("claim-stale", "deposed-leader", 0)],
    });
    assert!(
        matches!(
            stale_local,
            Err(ClusterWriteRejection::CommitTimeout { .. }
                | ClusterWriteRejection::QuorumUnavailable { .. }
                | ClusterWriteRejection::LeadershipLost { .. })
        ),
        "isolated leader must not commit: {stale_local:?}"
    );
    assert!(matches!(
        submit_write_over_tcp(
            deposed.local_addr(),
            &TEST_KEY,
            &ClusterWriteRequest {
                fencing_token: first_fence.token,
                observed_ms: 12,
                deltas: vec![claim("claim-stale", "deposed-leader", 0)],
            },
            Duration::from_secs(1),
        ),
        Err(ClusterWriteRejection::Transport { .. })
    ));

    // AND the remaining two elect a new leader with a strictly higher term and fence.
    let second_leader = await_ready_leader(&survivors, first_leader.term + 1)?;
    let second_fence = leader_fence(&second_leader)?;
    assert_ne!(second_leader.node_id, first_leader.node_id);
    assert!(second_leader.term > first_leader.term);
    assert!(second_fence.token > first_fence.token);
    assert!(fencing_token_term(second_fence.token) > fencing_token_term(first_fence.token));

    // AND new claims commit on the two-node quorum.
    let after_c = write_via_leader(&survivors, 13, &[claim("claim-c", "omp@aspen1", 2)])?;
    let after_d = write_via_leader(
        &survivors,
        14,
        &[work("work-b", "running"), claim("claim-d", "omp@aspen1", 3)],
    )?;
    assert_eq!(after_c.term, second_leader.term);
    assert_eq!(after_d.fencing_token, second_fence.token);
    await_convergence(&survivors, after_d.committed.head_rv)?;

    // AND writes under the deposed leader's fence are refused by the new leader.
    let second_addr = listen_addr(&second_leader)?;
    let stale_request = ClusterWriteRequest {
        fencing_token: first_fence.token,
        observed_ms: 15,
        deltas: vec![claim("claim-stale", "deposed-leader", 0)],
    };
    assert_eq!(
        submit_write_over_tcp(second_addr, &TEST_KEY, &stale_request, CLIENT_TIMEOUT),
        Err(ClusterWriteRejection::StaleFencingToken {
            presented: first_fence.token,
            current: second_fence.token,
        })
    );
    let forged_request = ClusterWriteRequest {
        fencing_token: second_fence.token + 1,
        ..stale_request.clone()
    };
    assert!(matches!(
        submit_write_over_tcp(second_addr, &TEST_KEY, &forged_request, CLIENT_TIMEOUT),
        Err(ClusterWriteRejection::UnknownFencingToken { .. })
    ));
    let follower = survivors
        .iter()
        .find(|node| node.node_id() != second_leader.node_id)
        .ok_or("surviving follower missing")?;
    assert!(matches!(
        submit_write_over_tcp(
            follower.local_addr(),
            &TEST_KEY,
            &stale_request,
            CLIENT_TIMEOUT
        ),
        Err(ClusterWriteRejection::NotLeader { .. })
    ));

    // AND the partitioned node still believes in its old term and lacks the new rows.
    let isolated = deposed.status().map_err(|err| err.to_string())?;
    assert!(isolated.isolated);
    assert_eq!(isolated.term, first_leader.term);
    assert!(!has_row(deposed, FleetEntityTable::Claim, "claim-c")?);

    // WHEN the deposed leader rejoins.
    deposed.reconnect();
    let statuses = await_convergence(&peers, after_d.committed.head_rv)?;

    // THEN it follows the new term and holds every committed row, and no stale row exists.
    let rejoined = statuses
        .iter()
        .find(|status| status.node_id == first_leader.node_id)
        .ok_or("rejoined status missing")?;
    assert!(!rejoined.is_leader());
    assert!(rejoined.term >= second_leader.term);
    for status in &statuses {
        assert_eq!(status.last_batch_ref, after_d.committed.batch_ref);
        assert!(status.rejected_commits.is_empty());
        assert_eq!(status.apply_halted, None);
    }
    for node in &peers {
        for key in ["claim-a", "claim-c", "claim-d"] {
            assert!(
                has_row(node, FleetEntityTable::Claim, key)?,
                "{} lost {key}",
                node.node_id()
            );
        }
        assert!(has_row(node, FleetEntityTable::Session, "work-b")?);
        assert!(!has_row(node, FleetEntityTable::Claim, "claim-stale")?);
    }
    assert!(before_a.committed.head_rv < after_c.committed.head_rv);

    // AND the rejoined node refuses its old fence as a follower, while the
    // three-node cluster keeps committing and replicating to it.
    assert!(matches!(
        submit_write_over_tcp(
            deposed.local_addr(),
            &TEST_KEY,
            &stale_request,
            CLIENT_TIMEOUT
        ),
        Err(ClusterWriteRejection::NotLeader { .. })
    ));
    let after_e = write_via_leader(&peers, 16, &[claim("claim-e", "omp@aspen3", 4)])?;
    await_convergence(&peers, after_e.committed.head_rv)?;
    assert!(has_row(deposed, FleetEntityTable::Claim, "claim-e")?);
    shutdown_all(nodes)
}

/// What a node did with one raw frame: the bytes it sent back, and whether it
/// closed the connection rather than going quiet.
fn raw_send(
    address: SocketAddr,
    key: &ClusterKey,
    frame: &PeerFrame,
) -> Result<(Vec<u8>, bool), String> {
    let mut stream =
        TcpStream::connect_timeout(&address, CLIENT_TIMEOUT).map_err(|err| err.to_string())?;
    stream
        .set_read_timeout(Some(RAW_QUIET))
        .map_err(|err| err.to_string())?;
    write_frame(&mut stream, key, frame).map_err(|err| err.to_string())?;
    let mut received = Vec::new();
    let mut chunk = [0_u8; 4_096];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => return Ok((received, true)),
            Ok(read) => received.extend_from_slice(chunk.get(..read).ok_or("read past chunk")?),
            Err(err) if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                return Ok((received, false));
            }
            Err(err) if err.kind() == ErrorKind::ConnectionReset => return Ok((received, true)),
            Err(err) => return Err(err.to_string()),
        }
    }
}

/// A `RequestVote` from `from` to `to` that, once admitted, forces `to` into
/// `term`.
fn forged_vote_request(from: &str, to: &str, term: u64) -> PeerFrame {
    PeerFrame::Raft {
        envelope: WireEnvelope {
            group_binding_ref: FleetReplRaftIdentity::labeled_ref(
                "group",
                "kiln-fleet-storage-replication",
            ),
            service_generation: 1,
            from: from.to_owned(),
            to: to.to_owned(),
            message: WireMessage::RequestVote {
                term,
                candidate_id: from.to_owned(),
                last_log_index: 0,
                last_log_term: 0,
                config_epoch: 1,
                fencing_epoch: 1,
            },
        },
        batches: Vec::new(),
    }
}

#[test]
fn wrong_key_peer_and_client_frames_are_refused_over_tcp() -> TestResult {
    // GIVEN a converged three-node cluster holding one committed claim.
    let nodes = start_cluster(Duration::from_secs(5))?;
    let peers: Vec<&RaftClusterNode> = nodes.iter().collect();
    let committed = write_via_leader(&peers, 1, &[claim("claim-real", "omp@aspen3", 1)])?;
    await_convergence(&peers, committed.committed.head_rv)?;
    let leader = await_ready_leader(&peers, 1)?;
    let leader_addr = listen_addr(&leader)?;
    let fence = leader_fence(&leader)?;

    // WHEN a client holding the wrong key asks for status.
    let status_error = query_status_over_tcp(leader_addr, &WRONG_KEY, CLIENT_TIMEOUT);
    // THEN it learns nothing: the node closes the connection without a byte.
    assert!(
        status_error.is_err(),
        "wrong key read status: {status_error:?}"
    );
    let (status_bytes, status_closed) =
        raw_send(leader_addr, &WRONG_KEY, &PeerFrame::StatusRequest)?;
    assert!(status_bytes.is_empty() && status_closed);
    // (control: the cluster key receives a status response on a live connection)
    let (control_bytes, control_closed) =
        raw_send(leader_addr, &TEST_KEY, &PeerFrame::StatusRequest)?;
    assert!(!control_bytes.is_empty() && !control_closed);

    // WHEN it submits a write under the live leader fence.
    let forged_write = ClusterWriteRequest {
        fencing_token: fence.token,
        observed_ms: 2,
        deltas: vec![claim("claim-forged", "attacker", 1)],
    };
    let write_error = submit_write_over_tcp(leader_addr, &WRONG_KEY, &forged_write, CLIENT_TIMEOUT);
    // THEN the write is refused at the transport.
    assert!(
        matches!(write_error, Err(ClusterWriteRejection::Transport { .. })),
        "wrong key write: {write_error:?}"
    );

    // WHEN a forged peer RequestVote with a far higher term arrives under the wrong key.
    let voter = peers
        .iter()
        .find(|node| node.node_id() != leader.node_id)
        .ok_or("follower missing")?;
    let forged_term = leader.term + 1_000;
    let forged_vote = forged_vote_request(voter.node_id(), &leader.node_id, forged_term);
    let (vote_bytes, vote_closed) = raw_send(leader_addr, &WRONG_KEY, &forged_vote)?;
    // THEN the leader closes the connection, and no node adopts the forged term
    // or commits the forged write.
    assert!(vote_bytes.is_empty() && vote_closed);
    let statuses = tcp_statuses(&peers);
    assert_eq!(statuses.len(), peers.len());
    for status in &statuses {
        assert!(
            status.term < forged_term,
            "{} adopted forged term",
            status.node_id
        );
        assert_eq!(status.head_rv, committed.committed.head_rv);
        assert_eq!(status.last_batch_ref, committed.committed.batch_ref);
    }
    let refused = statuses
        .iter()
        .find(|status| status.node_id == leader.node_id)
        .ok_or("leader status missing")?;
    assert_eq!(refused.frames_unauthenticated, 4);
    for node in &peers {
        assert!(!has_row(node, FleetEntityTable::Claim, "claim-forged")?);
        assert!(has_row(node, FleetEntityTable::Claim, "claim-real")?);
    }

    // AND the same RequestVote under the cluster key is admitted (control), so
    // only authentication refused the wrong-key frame.
    let (_, admitted_closed) = raw_send(leader_addr, &TEST_KEY, &forged_vote)?;
    assert!(!admitted_closed);
    wait_until("the keyed RequestVote to raise the leader's term", || {
        let node = peers.iter().find(|node| node.node_id() == leader.node_id)?;
        (node.status().ok()?.term >= forged_term).then_some(())
    })?;
    shutdown_all(nodes)
}

#[test]
fn peer_flags_parse_into_a_validated_static_voter_config() -> TestResult {
    let secret = b"kiln-aspen-raft-cluster-test-secret-0001";
    let parse = |peers: &[String], tick: Option<u64>, secret: &[u8]| {
        RaftPeerConfig::from_flag_values("aspen-a", "127.0.0.1:7101", peers, tick, secret)
    };
    let peers = vec![
        "aspen-b=127.0.0.1:7102".to_owned(),
        "aspen-c=127.0.0.1:7103".to_owned(),
    ];
    let config = parse(&peers, Some(30), secret).map_err(|err| err.to_string())?;
    assert_eq!(config.voters(), vec!["aspen-a", "aspen-b", "aspen-c"]);
    assert_eq!(config.tick, Duration::from_millis(30));
    assert_eq!(
        config.cluster_key,
        ClusterKey::derive(secret).map_err(|err| err.to_string())?
    );
    assert_ne!(
        config.cluster_key,
        ClusterKey::derive(b"kiln-aspen-raft-cluster-test-secret-0002")
            .map_err(|err| err.to_string())?
    );
    assert!(format!("{config:?}").contains("ClusterKey(<redacted>)"));
    assert!(parse(&peers, None, b"too-short-cluster-secret").is_err());

    let too_few = vec!["aspen-b=127.0.0.1:7102".to_owned()];
    assert!(parse(&too_few, None, secret).is_err());
    let with_self = vec![
        "aspen-a=127.0.0.1:7102".to_owned(),
        "aspen-c=127.0.0.1:7103".to_owned(),
    ];
    assert!(parse(&with_self, None, secret).is_err());
    let malformed = vec![
        "aspen-b@127.0.0.1:7102".to_owned(),
        "aspen-c=127.0.0.1:7103".to_owned(),
    ];
    assert!(parse(&malformed, None, secret).is_err());
    let duplicated = vec![
        "aspen-b=127.0.0.1:7102".to_owned(),
        "aspen-b=127.0.0.1:7103".to_owned(),
    ];
    assert!(parse(&duplicated, None, secret).is_err());
    assert!(parse(&peers, Some(0), secret).is_err());
    Ok(())
}

#[test]
fn append_entries_envelopes_round_trip_through_the_wire_mirror() -> TestResult {
    let envelope = ReplicaMessageEnvelope {
        group_binding_ref: format!("blake3:{}", "1".repeat(64)),
        service_generation: 1,
        from: "aspen-a".to_owned(),
        to: "aspen-b".to_owned(),
        message: Message::AppendEntries {
            term: 3,
            leader_id: "aspen-a".to_owned(),
            prev_log_index: 4,
            prev_log_term: 2,
            entries: vec![ReplicatedEntry::leader_noop(5, 3)],
            leader_commit: 4,
            config_epoch: 1,
            fencing_epoch: 1,
        },
    };
    let encoded =
        serde_json::to_vec(&WireEnvelope::from(&envelope)).map_err(|err| err.to_string())?;
    let decoded: WireEnvelope = serde_json::from_slice(&encoded).map_err(|err| err.to_string())?;
    assert_eq!(ReplicaMessageEnvelope::from(decoded), envelope);
    Ok(())
}
