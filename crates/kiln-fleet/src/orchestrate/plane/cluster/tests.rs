//! Cluster-mode tests: key-file admission, settings validation, sealed-fence
//! refusal paths, and a live three-voter election with fenced commits.

use std::collections::BTreeMap;
use std::net::{SocketAddr, TcpListener};
use std::sync::Arc;
use std::time::Duration;

use super::fence::{
    AuthorizedCommit, ClusterCommit, CommitIntent, CommitRefusal, VerifiedLeaderFence,
    authorize_commit,
};
use super::{
    ClusterCoordinator, ClusterKey, ClusterSettings, RaftClusterError, ReplicaApplier,
    load_cluster_key,
};

const SECRET: &[u8] = b"0123456789abcdef0123456789abcdef-unified-plane";

fn dbg<E: std::fmt::Debug>(error: E) -> String {
    format!("{error:?}")
}

fn key() -> Result<ClusterKey, String> {
    ClusterKey::derive(SECRET).map_err(dbg)
}

fn wait_for(what: &str, mut condition: impl FnMut() -> bool) -> Result<(), String> {
    for _ in 0..3_000 {
        if condition() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Err(format!("timed out waiting for {what}"))
}

/// A state machine that only acknowledges each command with its log index.
fn acknowledging_applier() -> ReplicaApplier {
    ReplicaApplier::new(|authority, _record| {
        crate::http::Response::new(
            200,
            serde_json::json!({ "applied": authority.committed_entry() }),
        )
    })
}

/// Start a cluster of `ids` on pre-bound loopback listeners.
pub(crate) fn start_cluster(
    ids: &[&str],
    secret: &[u8],
) -> Result<Vec<Arc<ClusterCoordinator>>, String> {
    let listeners = ids
        .iter()
        .map(|_| TcpListener::bind("127.0.0.1:0"))
        .collect::<Result<Vec<_>, _>>()
        .map_err(dbg)?;
    let addresses: Vec<SocketAddr> = listeners
        .iter()
        .map(TcpListener::local_addr)
        .collect::<Result<_, _>>()
        .map_err(dbg)?;
    let mut nodes = Vec::new();
    for (index, listener) in listeners.into_iter().enumerate() {
        let id = ids.get(index).ok_or("node id missing")?;
        let listen = *addresses.get(index).ok_or("address missing")?;
        let peers: BTreeMap<String, SocketAddr> = ids
            .iter()
            .zip(&addresses)
            .filter(|(peer, _)| *peer != id)
            .map(|(peer, address)| ((*peer).to_owned(), *address))
            .collect();
        let settings =
            ClusterSettings::new(id, listen, peers, ClusterKey::derive(secret).map_err(dbg)?)
                .with_bootstrap(index == 0)
                .with_listener(listener);
        nodes.push(Arc::new(
            ClusterCoordinator::start(settings, acknowledging_applier()).map_err(dbg)?,
        ));
    }
    Ok(nodes)
}

/// Index of the single ready leader every other node follows, if converged.
pub(crate) fn converged_leader(nodes: &[Arc<ClusterCoordinator>]) -> Option<usize> {
    let telemetry: Vec<_> = nodes
        .iter()
        .map(|node| node.telemetry().ok())
        .collect::<Option<_>>()?;
    let leaders: Vec<usize> = telemetry
        .iter()
        .enumerate()
        .filter(|(index, status)| {
            status.role == "leader"
                && status.leader_ready
                && status.has_quorum
                && status.fencing_token.is_some()
                && nodes
                    .get(*index)
                    .is_some_and(|node| node.verify_leader().is_ok())
        })
        .map(|(index, _)| index)
        .collect();
    let [leader] = leaders.as_slice() else {
        return None;
    };
    let leader_status = telemetry.get(*leader)?;
    let agreed = telemetry.iter().all(|status| {
        status.term == leader_status.term
            && status.leader_id.as_deref() == Some(leader_status.node_id.as_str())
            && status.fencing_token == leader_status.fencing_token
    });
    agreed.then_some(*leader)
}

fn intent(path: &str) -> CommitIntent {
    let principal = kiln_fleet_core::multi_user::PrincipalIdentity {
        machine: "britton-desktop".to_owned(),
        user_login: None,
        token_id: None,
        role: kiln_fleet_core::tokens::TokenRole::Admin,
        allowed_repos: Vec::new(),
    };
    CommitIntent::new("POST", path, &principal, b"{}")
}

fn replicated(admitted: AuthorizedCommit) -> Result<ClusterCommit, String> {
    match admitted {
        AuthorizedCommit::Replicated(commit) => Ok(*commit),
        AuthorizedCommit::SingleNode { .. } => Err("clustered commit applied single-node".into()),
    }
}

#[test]
fn key_file_admits_only_regular_long_enough_secrets() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(dbg)?;
    let good = dir.path().join("cluster.key");
    std::fs::write(&good, [SECRET, b"\n"].concat()).map_err(dbg)?;
    assert_eq!(load_cluster_key(&good).map_err(dbg)?, key()?);

    let short = dir.path().join("short.key");
    std::fs::write(&short, b"too-short\n").map_err(dbg)?;
    assert!(matches!(
        load_cluster_key(&short),
        Err(RaftClusterError::InvalidConfig(_))
    ));

    let oversized = dir.path().join("big.key");
    std::fs::write(&oversized, vec![b'k'; 8_192]).map_err(dbg)?;
    assert!(load_cluster_key(&oversized).is_err());

    assert!(
        load_cluster_key(dir.path()).is_err(),
        "a directory is no key file"
    );
    assert!(load_cluster_key(&dir.path().join("missing.key")).is_err());

    let other = ClusterKey::derive(b"another-cluster-secret-of-32-bytes!!").map_err(dbg)?;
    assert_ne!(other, key()?);
    assert_eq!(format!("{:?}", key()?), "ClusterKey(<redacted>)");
    Ok(())
}

#[test]
fn settings_require_three_or_five_distinct_voters() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(dbg)?;
    let key_file = dir.path().join("cluster.key");
    std::fs::write(&key_file, SECRET).map_err(dbg)?;
    let peers = |specs: &[&str]| {
        specs
            .iter()
            .map(|spec| (*spec).to_owned())
            .collect::<Vec<_>>()
    };

    let settings = ClusterSettings::from_flags(
        "a",
        "127.0.0.1:7101",
        &peers(&["b=127.0.0.1:7102", "c=127.0.0.1:7103"]),
        &key_file,
    )
    .map_err(dbg)?;
    assert_eq!(settings.voters(), ["a", "b", "c"]);

    for (node, specs) in [
        ("a", peers(&["b=127.0.0.1:7102"])),
        (
            "a",
            peers(&["b=127.0.0.1:7102", "c=127.0.0.1:7103", "d=127.0.0.1:7104"]),
        ),
        ("a", peers(&["a=127.0.0.1:7102", "c=127.0.0.1:7103"])),
        ("a", peers(&["b=127.0.0.1:7102", "c=127.0.0.1:7102"])),
        ("a", peers(&["b=127.0.0.1:7101", "c=127.0.0.1:7103"])),
        ("a", peers(&["b=127.0.0.1:7102", "b=127.0.0.1:7103"])),
        ("a", peers(&["b127.0.0.1:7102", "c=127.0.0.1:7103"])),
        ("a b", peers(&["b=127.0.0.1:7102", "c=127.0.0.1:7103"])),
    ] {
        assert!(
            ClusterSettings::from_flags(node, "127.0.0.1:7101", &specs, &key_file).is_err(),
            "{node} {specs:?} must be refused"
        );
    }

    // Valid `--cluster-peer-api` specs (including local node and trailing `/` stripped).
    let with_apis = settings
        .with_peer_api_specs(&[
            "a=http://127.0.0.1:8095/".to_owned(),
            "b=http://127.0.0.1:8096".to_owned(),
            "c=http://[::1]:8097/".to_owned(),
        ])
        .map_err(dbg)?;
    assert_eq!(
        with_apis.peer_api_urls.get("a").map(String::as_str),
        Some("http://127.0.0.1:8095")
    );
    assert_eq!(
        with_apis.peer_api_urls.get("b").map(String::as_str),
        Some("http://127.0.0.1:8096")
    );
    assert_eq!(
        with_apis.peer_api_urls.get("c").map(String::as_str),
        Some("http://[::1]:8097")
    );

    // Invalid `--cluster-peer-api` specs must be rejected.
    for bad_specs in [
        vec!["unknown=http://127.0.0.1:8095".to_owned()],
        vec!["b=https://127.0.0.1:8096".to_owned()],
        vec!["b=http://127.0.0.1:8096/v1".to_owned()],
        vec!["b=http://user@127.0.0.1:8096".to_owned()],
        vec!["b=http://127.0.0.1:notaport".to_owned()],
        vec!["b=http://127.0.0.1:0".to_owned()],
        vec!["b=http://127.0.0.1:8096 ".to_owned()],
        vec!["b=http://127.0.0.1:8096\r\n".to_owned()],
        vec!["b=http://:8096".to_owned()],
        vec!["b=http://a:b:80".to_owned()],
        vec!["b=http://[::1:8096".to_owned()],
        vec!["b=http://[not-ipv6]:8096".to_owned()],
        vec!["b_missing_equals".to_owned()],
        vec![
            "b=http://127.0.0.1:8096".to_owned(),
            "b=http://127.0.0.1:8097".to_owned(),
        ],
    ] {
        let base = ClusterSettings::from_flags(
            "a",
            "127.0.0.1:7101",
            &peers(&["b=127.0.0.1:7102", "c=127.0.0.1:7103"]),
            &key_file,
        )
        .map_err(dbg)?;
        assert!(
            base.with_peer_api_specs(&bad_specs).is_err(),
            "bad peer api specs {bad_specs:?} must be refused"
        );
    }
    Ok(())
}

#[test]
fn forged_and_follower_fences_never_reach_a_proposal() -> Result<(), String> {
    let nodes = start_cluster(&["fa", "fb", "fc"], SECRET)?;
    let node = nodes.first().ok_or("node missing")?;
    // A proof verified on another node is refused before Raft sees it.
    let foreign = VerifiedLeaderFence {
        node_id: "fb".to_owned(),
        term: 1,
        token: 1 << 32,
    };
    assert!(matches!(
        node.commit(foreign, intent("/v1/claims"), 1),
        Err(CommitRefusal::ForeignFence { .. })
    ));
    for node in &nodes {
        node.shutdown().map_err(dbg)?;
    }
    // A stopped node admits nothing.
    assert!(matches!(
        authorize_commit(Some(node), intent("/v1/claims"), 2),
        Err(CommitRefusal::ShuttingDown | CommitRefusal::NotLeader { .. })
    ));
    Ok(())
}

#[test]
// r[verify kiln.aspen_molten.consensus_coordination]
fn three_voters_elect_commit_fenced_and_refuse_stale_fences() -> Result<(), String> {
    let nodes = start_cluster(&["na", "nb", "nc"], SECRET)?;
    wait_for("leader election", || converged_leader(&nodes).is_some())?;
    let leader_index = converged_leader(&nodes).ok_or("no leader")?;
    let leader = nodes.get(leader_index).ok_or("leader missing")?;
    let followers: Vec<&Arc<ClusterCoordinator>> = nodes
        .iter()
        .enumerate()
        .filter(|(index, _)| *index != leader_index)
        .map(|(_, node)| node)
        .collect();

    // Followers cannot mint a leader proof.
    for follower in &followers {
        assert!(matches!(
            follower.verify_leader(),
            Err(CommitRefusal::NotLeader {
                leader_hint: Some(_),
                ..
            })
        ));
    }

    // Fenced commit admission: the leader commits through a quorum and every
    // replica applies the same fenced record.
    let commit = replicated(
        authorize_commit(Some(leader.as_ref()), intent("/v1/claims"), 10).map_err(dbg)?,
    )?;
    let receipt = commit.receipt;
    // The leader answers with the response its own state machine produced.
    assert_eq!(commit.response.status, 200);
    assert_eq!(
        commit.response.body.pointer("/applied/log_index"),
        Some(&serde_json::json!(receipt.log_index))
    );
    let first_term = receipt.term;
    assert_eq!(
        super::fence::fencing_token_term(receipt.fencing_token),
        first_term
    );
    wait_for("replicated apply", || {
        nodes.iter().all(|node| {
            node.applied().is_ok_and(|applied| {
                applied
                    .iter()
                    .any(|commit| commit.record_ref == receipt.record_ref)
            })
        })
    })?;

    // A proof held across a leader transition is stale.
    let held = leader.verify_leader().map_err(dbg)?;
    assert_eq!(held.token(), receipt.fencing_token);
    leader.set_isolated(true);
    let survivors: Vec<Arc<ClusterCoordinator>> =
        followers.iter().map(|node| Arc::clone(node)).collect();
    wait_for("re-election among survivors", || {
        survivors.iter().any(|node| {
            node.telemetry().is_ok_and(|status| {
                status.role == "leader"
                    && status.term > first_term
                    && status.fencing_token.is_some()
            })
        })
    })?;
    leader.set_isolated(false);
    // The healed node may even win a later election; either way its proof
    // from the earlier term is stale once the cluster converged past it.
    wait_for("cluster converges past the old term", || {
        converged_leader(&nodes).is_some()
            && leader
                .telemetry()
                .is_ok_and(|status| status.term > first_term)
    })?;
    let refusal = leader
        .commit(held, intent("/v1/work/admit"), 20)
        .err()
        .ok_or("stale fence was admitted")?;
    let CommitRefusal::StaleFence { presented, current } = refusal else {
        return Err(format!("expected a stale-fence refusal, got {refusal:?}"));
    };
    assert_eq!(presented, receipt.fencing_token);
    assert!(current > presented, "fences must increase across terms");

    // The new leader admits commits under its strictly larger fence.
    let new_leader = nodes
        .get(converged_leader(&nodes).ok_or("no new leader")?)
        .ok_or("new leader missing")?;
    let next = replicated(
        authorize_commit(Some(new_leader.as_ref()), intent("/v1/work/admit"), 30)
            .map_err(dbg)?,
    )?;
    let next_receipt = &next.receipt;
    assert!(next_receipt.fencing_token > receipt.fencing_token);
    assert!(next_receipt.term > first_term);
    wait_for("second replicated apply", || {
        nodes.iter().all(|node| {
            node.telemetry().is_ok_and(|status| {
                status.applied_commits == 2
                    && status.last_applied_fencing_token == next_receipt.fencing_token
                    && status.rejected_commits.is_empty()
            })
        })
    })?;
    for node in &nodes {
        node.shutdown().map_err(dbg)?;
    }
    Ok(())
}

#[test]
fn frames_under_a_foreign_key_are_refused_and_counted() -> Result<(), String> {
    let mut nodes = start_cluster(&["ka", "kb", "kc"], SECRET)?;
    wait_for("leader election", || converged_leader(&nodes).is_some())?;
    let target = nodes.first().ok_or("node missing")?.local_addr();
    // An intruder speaking the wire format under another key.
    let intruder = ClusterKey::derive(b"intruder-secret-of-at-least-32-bytes").map_err(dbg)?;
    let mut stream = std::net::TcpStream::connect(target).map_err(dbg)?;
    let envelope: super::wire::WireEnvelope = serde_json::from_value(serde_json::json!({
        "group_binding_ref": "blake3:00",
        "service_generation": 1,
        "from": "kb",
        "to": "ka",
        "message": { "kind": "vote_response", "term": 99, "voter_id": "kb",
                     "granted": true, "config_epoch": 1, "fencing_epoch": 1 },
    }))
    .map_err(dbg)?;
    let frame = super::wire::PeerFrame {
        envelope,
        records: Vec::new(),
        snapshot_image: None,
        genesis_seed: None,
        bootstrap_seed: false,
        sender_seeded: false,
    };
    super::wire::write_frame(&mut stream, &intruder, &frame).map_err(dbg)?;
    let first = nodes.first().ok_or("node missing")?;
    wait_for("unauthenticated frame counted", || {
        first
            .telemetry()
            .is_ok_and(|status| status.frames_unauthenticated >= 1 && status.term < 99)
    })?;
    for node in nodes.drain(..) {
        node.shutdown().map_err(dbg)?;
    }
    Ok(())
}

#[test]
fn restarted_voter_recovers_durable_state_and_replays_unapplied_commits() -> Result<(), String> {
    let ids = ["da", "db", "dc"];
    let state_dirs: Vec<tempfile::TempDir> = ids
        .iter()
        .map(|_| tempfile::tempdir().map_err(dbg))
        .collect::<Result<_, _>>()?;
    let listeners = ids
        .iter()
        .map(|_| TcpListener::bind("127.0.0.1:0"))
        .collect::<Result<Vec<_>, _>>()
        .map_err(dbg)?;
    let addresses: Vec<SocketAddr> = listeners
        .iter()
        .map(TcpListener::local_addr)
        .collect::<Result<_, _>>()
        .map_err(dbg)?;

    let make_peers = |index: usize| -> BTreeMap<String, SocketAddr> {
        let id = ids.get(index).copied().unwrap_or_default();
        ids.iter()
            .zip(&addresses)
            .filter(|(peer, _)| **peer != id)
            .map(|(peer, address)| ((*peer).to_owned(), *address))
            .collect()
    };

    let mut nodes = Vec::new();
    for (index, listener) in listeners.into_iter().enumerate() {
        let id = *ids.get(index).ok_or("node id missing")?;
        let listen = *addresses.get(index).ok_or("address missing")?;
        let state_dir = state_dirs
            .get(index)
            .ok_or("state dir missing")?
            .path()
            .to_path_buf();
        let settings = ClusterSettings::new(id, listen, make_peers(index), key()?)
            .with_state_dir(state_dir)
            .with_bootstrap(index == 0)
            .with_listener(listener);
        nodes.push(Arc::new(
            ClusterCoordinator::start(settings, acknowledging_applier()).map_err(dbg)?,
        ));
    }

    wait_for("initial leader election", || converged_leader(&nodes).is_some())?;
    let leader_idx = converged_leader(&nodes).ok_or("no leader")?;
    let follower_idx = (0..nodes.len())
        .find(|idx| *idx != leader_idx)
        .ok_or("no follower")?;
    let leader = nodes.get(leader_idx).ok_or("leader missing")?;

    // Commit 3 entries and wait for all 3 voters to apply them.
    for step in 1_u64..=3 {
        let commit = replicated(
            authorize_commit(Some(leader.as_ref()), intent(&format!("/v1/claims/s{step}")), step * 10)
                .map_err(dbg)?,
        )?;
        assert_eq!(commit.response.status, 200);
    }
    wait_for("all 3 voters apply 3 commits", || {
        nodes
            .iter()
            .all(|node| node.telemetry().is_ok_and(|t| t.applied_commits == 3))
    })?;

    let follower_before = nodes
        .get(follower_idx)
        .ok_or("follower missing")?
        .telemetry()
        .map_err(dbg)?;
    let saved_term = follower_before.term;
    let saved_commit_index = follower_before.commit_index;
    let saved_fence = follower_before.highest_fencing_token;

    // Stop the follower cleanly and drop it so its peer TCP port is released.
    let stopped = nodes.remove(follower_idx);
    stopped.shutdown().map_err(dbg)?;
    drop(stopped);

    // Commit 2 more entries on the remaining 2-voter quorum while the follower is down.
    let leader_after_idx = if leader_idx > follower_idx {
        leader_idx - 1
    } else {
        leader_idx
    };
    let leader_after = nodes.get(leader_after_idx).ok_or("leader missing")?;
    for step in 4_u64..=5 {
        let commit = replicated(
            authorize_commit(
                Some(leader_after.as_ref()),
                intent(&format!("/v1/claims/s{step}")),
                step * 10,
            )
            .map_err(dbg)?,
        )?;
        assert_eq!(commit.response.status, 200);
    }

    // Simulate a crash that persisted Raft commit_index before SQLite finished
    // applying the last committed entry: rewind `store_applied_index` by 1 in
    // `hard-state.json` and verify startup replays it synchronously before traffic.
    let follower_state_dir = state_dirs
        .get(follower_idx)
        .ok_or("follower state dir missing")?
        .path();
    let hard_state_path = follower_state_dir.join("hard-state.json");
    let mut hard_json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&hard_state_path).map_err(dbg)?).map_err(dbg)?;
    if let Some(obj) = hard_json.as_object_mut() {
        obj.insert(
            "store_applied_index".to_owned(),
            serde_json::json!(saved_commit_index.saturating_sub(1)),
        );
        obj.insert("applied_total".to_owned(), serde_json::json!(2));
    }
    std::fs::write(
        &hard_state_path,
        serde_json::to_vec(&hard_json).map_err(dbg)?,
    )
    .map_err(dbg)?;

    let replayed = Arc::new(std::sync::Mutex::new(Vec::<u64>::new()));
    let replayed_clone = Arc::clone(&replayed);
    let tracking_applier = ReplicaApplier::new(move |authority, _record| {
        if let Some(entry) = authority.committed_entry()
            && let Ok(mut guard) = replayed_clone.lock()
        {
            guard.push(entry.log_index);
        }
        crate::http::Response::new(
            200,
            serde_json::json!({ "applied": authority.committed_entry() }),
        )
    });

    let restarted_id = *ids.get(follower_idx).ok_or("follower id missing")?;
    let restarted_addr = *addresses.get(follower_idx).ok_or("follower addr missing")?;
    let restarted_settings =
        ClusterSettings::new(restarted_id, restarted_addr, make_peers(follower_idx), key()?)
            .with_state_dir(follower_state_dir.to_path_buf());
    let restarted = Arc::new(
        ClusterCoordinator::start(restarted_settings, tracking_applier).map_err(dbg)?,
    );

    // Startup must have synchronously replayed the committed-but-unapplied entry
    // and preserved the persisted term and fencing ceiling.
    let immediate = restarted.telemetry().map_err(dbg)?;
    assert!(immediate.term >= saved_term, "{immediate:?}");
    assert!(immediate.highest_fencing_token >= saved_fence, "{immediate:?}");
    assert!(
        replayed
            .lock()
            .map_err(dbg)?
            .contains(&saved_commit_index),
        "startup did not synchronously replay committed-but-unapplied index {saved_commit_index}"
    );

    nodes.insert(follower_idx, restarted);
    wait_for("restarted voter catches up to all 5 commits", || {
        nodes.iter().all(|node| {
            node.telemetry()
                .is_ok_and(|t| t.applied_commits == 5 && t.apply_halted.is_none())
        })
    })?;

    for node in &nodes {
        node.shutdown().map_err(dbg)?;
    }
    Ok(())
}

#[test]
fn isolated_follower_catches_up_via_install_snapshot_without_halting() -> Result<(), String> {
    let ids = ["sa", "sb", "sc"];
    let state_dirs: Vec<tempfile::TempDir> = ids
        .iter()
        .map(|_| tempfile::tempdir().map_err(dbg))
        .collect::<Result<_, _>>()?;
    let listeners = ids
        .iter()
        .map(|_| TcpListener::bind("127.0.0.1:0"))
        .collect::<Result<Vec<_>, _>>()
        .map_err(dbg)?;
    let addresses: Vec<SocketAddr> = listeners
        .iter()
        .map(TcpListener::local_addr)
        .collect::<Result<_, _>>()
        .map_err(dbg)?;

    let mut nodes = Vec::new();
    for (index, listener) in listeners.into_iter().enumerate() {
        let id = *ids.get(index).ok_or("node id missing")?;
        let listen = *addresses.get(index).ok_or("address missing")?;
        let peers: BTreeMap<String, SocketAddr> = ids
            .iter()
            .zip(&addresses)
            .filter(|(peer, _)| **peer != id)
            .map(|(peer, address)| ((*peer).to_owned(), *address))
            .collect();
        let state_dir = state_dirs
            .get(index)
            .ok_or("state dir missing")?
            .path()
            .to_path_buf();
        let settings = ClusterSettings::new(id, listen, peers, key()?)
            .with_state_dir(state_dir)
            .with_snapshot_threshold_entries(4)
            .with_bootstrap(index == 0)
            .with_listener(listener);
        nodes.push(Arc::new(
            ClusterCoordinator::start(settings, acknowledging_applier()).map_err(dbg)?,
        ));
    }

    wait_for("leader election", || converged_leader(&nodes).is_some())?;
    let leader_idx = converged_leader(&nodes).ok_or("no leader")?;
    let follower_idx = (0..nodes.len())
        .find(|idx| *idx != leader_idx)
        .ok_or("no follower")?;
    let leader = nodes.get(leader_idx).ok_or("leader missing")?;
    let follower = nodes.get(follower_idx).ok_or("follower missing")?;

    let commit_on_active_leader =
        |excluded: Option<usize>, path: &str, observed_ms: u64| -> Result<(), String> {
            for _ in 0..40 {
                let mut ready_idx = None;
                wait_for("active ready leader", || {
                    ready_idx = nodes.iter().enumerate().find_map(|(idx, node)| {
                        (excluded != Some(idx) && node.verify_leader().is_ok()).then_some(idx)
                    });
                    ready_idx.is_some()
                })?;
                let active_idx = ready_idx.ok_or("active leader missing")?;
                let active = nodes.get(active_idx).ok_or("active leader missing")?;
                match authorize_commit(Some(active.as_ref()), intent(path), observed_ms) {
                    Ok(admitted) => {
                        let _ = replicated(admitted)?;
                        return Ok(());
                    }
                    Err(
                        CommitRefusal::NotLeader { .. }
                        | CommitRefusal::LeaderNotReady { .. }
                        | CommitRefusal::QuorumUnavailable { .. }
                        | CommitRefusal::LeadershipLost { .. },
                    ) => {
                        std::thread::sleep(Duration::from_millis(25));
                    }
                    Err(other) => return Err(dbg(other)),
                }
            }
            Err(format!("unable to commit {path} on active leader"))
        };

    // Commit 1 entry before isolating the follower.
    commit_on_active_leader(None, "/v1/claims/pre", 10)?;
    wait_for("all apply pre-isolation entry", || {
        nodes
            .iter()
            .all(|node| node.telemetry().is_ok_and(|t| t.applied_commits == 1))
    })?;

    // Isolate the follower and commit 6 more entries so the leader crosses
    // snapshot_threshold_entries (4) and compacts the log.
    follower.set_isolated(true);
    for step in 2_u64..=7 {
        commit_on_active_leader(
            Some(follower_idx),
            &format!("/v1/claims/snap-{step}"),
            step * 10,
        )?;
    }
    let _ = leader;
    wait_for("leader creates and persists snapshot", || {
        state_dirs
            .iter()
            .enumerate()
            .any(|(idx, dir)| idx != follower_idx && dir.path().join("snapshot-image.bin").exists())
    })?;

    // Heal the follower: it must install the leader's snapshot without halting
    // its apply path and then resume normal log apply.
    follower.set_isolated(false);
    wait_for("follower installs snapshot cleanly", || {
        follower.telemetry().is_ok_and(|t| {
            t.snapshots_installed >= 1 && t.apply_halted.is_none() && t.applied_commits == 7
        })
    })?;

    // Commit one more entry after snapshot catch-up to prove normal log apply resumed.
    wait_for("post-heal leader ready", || converged_leader(&nodes).is_some())?;
    commit_on_active_leader(None, "/v1/claims/post-snap", 80)?;
    wait_for("all 3 voters apply post-snapshot entry", || {
        nodes.iter().all(|node| {
            node.telemetry()
                .is_ok_and(|t| t.applied_commits == 8 && t.apply_halted.is_none())
        })
    })?;

    for node in &nodes {
        node.shutdown().map_err(dbg)?;
    }
    Ok(())
}

#[test]
fn restarted_seeded_follower_preserves_genesis_seed_meta_and_replays_all_entries_to_third_voter()
-> Result<(), String> {
    let ids = ["ra", "rb", "rc"];
    let state_dirs: Vec<tempfile::TempDir> = ids
        .iter()
        .map(|_| tempfile::tempdir().map_err(dbg))
        .collect::<Result<_, _>>()?;
    let listeners = ids
        .iter()
        .map(|_| TcpListener::bind("127.0.0.1:0"))
        .collect::<Result<Vec<_>, _>>()
        .map_err(dbg)?;
    let addresses: Vec<SocketAddr> = listeners
        .iter()
        .map(TcpListener::local_addr)
        .collect::<Result<_, _>>()
        .map_err(dbg)?;
    let mut listeners_iter = listeners.into_iter();
    let listener_a = listeners_iter.next().ok_or("listener a missing")?;
    let listener_b = listeners_iter.next().ok_or("listener b missing")?;
    // Drop `listener_c` so `rc` is genuinely unreachable (`ECONNREFUSED`) while `ra`
    // is running, preventing `ra` from queueing frames into `rc`'s OS accept backlog.
    drop(listeners_iter.next());

    let make_peers = |skip_idx: usize| -> BTreeMap<String, SocketAddr> {
        let skip_id = ids.get(skip_idx).copied().unwrap_or_default();
        ids.iter()
            .zip(&addresses)
            .filter(|(peer, _)| **peer != skip_id)
            .map(|(peer, addr)| ((*peer).to_owned(), *addr))
            .collect()
    };

    // Start bootstrap node `ra` and follower `rb`; keep `rc` offline so `rc` remains unseeded.
    let node_a = Arc::new(
        ClusterCoordinator::start(
            ClusterSettings::new(
                "ra",
                *addresses.first().ok_or("addr a missing")?,
                make_peers(0),
                key()?,
            )
            .with_state_dir(
                state_dirs
                    .first()
                    .ok_or("dir a missing")?
                    .path()
                    .to_path_buf(),
            )
            .with_bootstrap(true)
            .with_listener(listener_a),
            acknowledging_applier(),
        )
        .map_err(dbg)?,
    );
    let node_b = Arc::new(
        ClusterCoordinator::start(
            ClusterSettings::new(
                "rb",
                *addresses.get(1).ok_or("addr b missing")?,
                make_peers(1),
                key()?,
            )
            .with_state_dir(
                state_dirs
                    .get(1)
                    .ok_or("dir b missing")?
                    .path()
                    .to_path_buf(),
            )
            .with_bootstrap(false)
            .with_listener(listener_b),
            acknowledging_applier(),
        )
        .map_err(dbg)?,
    );

    wait_for("ra becomes ready leader and seeds rb", || {
        node_a.verify_leader().is_ok()
            && node_b
                .telemetry()
                .is_ok_and(|t| t.snapshots_installed >= 1 && t.apply_halted.is_none())
    })?;

    // Commit 3 entries (indices 2, 3, 4) after genesis index 1 so `rb` advances
    // `store_applied_index` past genesis while `rb.state.snapshot` remains `None`.
    for step in 1_u64..=3 {
        replicated(
            authorize_commit(
                Some(node_a.as_ref()),
                intent(&format!("/v1/claims/seed-replay-{step}")),
                step * 100,
            )
            .map_err(dbg)?,
        )?;
    }
    wait_for("rb applies all 3 post-genesis entries", || {
        node_b
            .telemetry()
            .is_ok_and(|t| t.applied_commits == 3 && t.apply_halted.is_none())
    })?;

    // Stop `rb` and verify `hard-state.json` persisted exact genesis_seed_meta
    // bound to index=1, term=1, and the genesis image's application_state_ref
    // (NOT store_applied_index = 4!).
    node_b.shutdown().map_err(dbg)?;
    let rb_hard_path = state_dirs
        .get(1)
        .ok_or("dir b missing")?
        .path()
        .join("hard-state.json");
    let rb_hard: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&rb_hard_path).map_err(dbg)?).map_err(dbg)?;
    let rb_meta = rb_hard
        .get("genesis_seed_meta")
        .ok_or("rb missing genesis_seed_meta")?;
    assert_eq!(
        rb_meta.get("snapshot_index"),
        Some(&serde_json::json!(1)),
        "rb must persist exact genesis snapshot_index=1, not store_applied_index: {rb_hard}"
    );
    assert_eq!(
        rb_meta.get("snapshot_term"),
        Some(&serde_json::json!(1)),
        "rb must persist exact genesis snapshot_term=1: {rb_hard}"
    );
    let rb_meta_ref = rb_meta
        .get("application_state_ref")
        .and_then(serde_json::Value::as_str)
        .ok_or("rb genesis_seed_meta.application_state_ref missing")?;
    assert!(
        rb_meta_ref.starts_with("blake3:"),
        "rb genesis_seed_meta must bind image application_state_ref: {rb_hard}"
    );
    assert!(
        rb_hard
            .get("store_applied_index")
            .and_then(serde_json::Value::as_u64)
            .is_some_and(|idx| idx >= 4),
        "rb store_applied_index must have advanced past genesis: {rb_hard}"
    );

    // Shut down bootstrap node `ra`, restart `rb` from disk, and start unseeded `rc`.
    node_a.shutdown().map_err(dbg)?;
    let node_b_restarted = Arc::new(
        ClusterCoordinator::start(
            ClusterSettings::new(
                "rb",
                *addresses.get(1).ok_or("addr b missing")?,
                make_peers(1),
                key()?,
            )
            .with_state_dir(
                state_dirs
                    .get(1)
                    .ok_or("dir b missing")?
                    .path()
                    .to_path_buf(),
            )
            .with_bootstrap(false),
            acknowledging_applier(),
        )
        .map_err(dbg)?,
    );
    let node_c = Arc::new(
        ClusterCoordinator::start(
            ClusterSettings::new(
                "rc",
                *addresses.get(2).ok_or("addr c missing")?,
                make_peers(2),
                key()?,
            )
            .with_state_dir(
                state_dirs
                    .get(2)
                    .ok_or("dir c missing")?
                    .path()
                    .to_path_buf(),
            )
            .with_bootstrap(false),
            acknowledging_applier(),
        )
        .map_err(dbg)?,
    );

    // `rb` (restarted from disk) wins election with `rc`, seeds `rc` at genesis index 1
    // (NOT index 4!), and replicates ALL 3 post-genesis entries so `rc` applies all 3
    // with zero divergence!
    wait_for("rc seeded by restarted rb and replays all 3 entries", || {
        node_b_restarted.verify_leader().is_ok()
            && node_c.telemetry().is_ok_and(|t| {
                t.snapshots_installed >= 1 && t.applied_commits == 3 && t.apply_halted.is_none()
            })
    })?;

    let c_applied = node_c.applied().map_err(dbg)?;
    let c_paths: Vec<&str> = c_applied
        .iter()
        .map(|entry| entry.intent.path.as_str())
        .collect();
    assert_eq!(
        c_paths,
        vec![
            "/v1/claims/seed-replay-1",
            "/v1/claims/seed-replay-2",
            "/v1/claims/seed-replay-3",
        ],
        "rc must replay all entries g+1..=S without skipping any: {c_applied:?}"
    );

    node_b_restarted.shutdown().map_err(dbg)?;
    node_c.shutdown().map_err(dbg)?;
    Ok(())
}

#[test]
fn mismatched_snapshot_image_and_genesis_seed_meta_refuses_seeding_after_crash()
-> Result<(), String> {
    let ids = ["ma", "mb", "mc"];
    let state_dirs: Vec<tempfile::TempDir> = ids
        .iter()
        .map(|_| tempfile::tempdir().map_err(dbg))
        .collect::<Result<_, _>>()?;
    let listeners = ids
        .iter()
        .map(|_| TcpListener::bind("127.0.0.1:0"))
        .collect::<Result<Vec<_>, _>>()
        .map_err(dbg)?;
    let addresses: Vec<SocketAddr> = listeners
        .iter()
        .map(TcpListener::local_addr)
        .collect::<Result<_, _>>()
        .map_err(dbg)?;
    let mut listeners_iter = listeners.into_iter();
    let listener_a = listeners_iter.next().ok_or("listener a missing")?;
    let listener_b = listeners_iter.next().ok_or("listener b missing")?;
    // Drop `listener_c` so `rc` is genuinely unreachable (`ECONNREFUSED`) while `ra`
    // is running, preventing `ra` from queueing frames into `rc`'s OS accept backlog.
    drop(listeners_iter.next());

    let make_peers = |skip_idx: usize| -> BTreeMap<String, SocketAddr> {
        let skip_id = ids.get(skip_idx).copied().unwrap_or_default();
        ids.iter()
            .zip(&addresses)
            .filter(|(peer, _)| **peer != skip_id)
            .map(|(peer, addr)| ((*peer).to_owned(), *addr))
            .collect()
    };

    // Start bootstrap node `ma` and follower `mb`; leave `mc` offline (unseeded).
    let node_a = Arc::new(
        ClusterCoordinator::start(
            ClusterSettings::new(
                "ma",
                *addresses.first().ok_or("addr a missing")?,
                make_peers(0),
                key()?,
            )
            .with_state_dir(
                state_dirs
                    .first()
                    .ok_or("dir a missing")?
                    .path()
                    .to_path_buf(),
            )
            .with_bootstrap(true)
            .with_listener(listener_a),
            acknowledging_applier(),
        )
        .map_err(dbg)?,
    );
    let node_b = Arc::new(
        ClusterCoordinator::start(
            ClusterSettings::new(
                "mb",
                *addresses.get(1).ok_or("addr b missing")?,
                make_peers(1),
                key()?,
            )
            .with_state_dir(
                state_dirs
                    .get(1)
                    .ok_or("dir b missing")?
                    .path()
                    .to_path_buf(),
            )
            .with_bootstrap(false)
            .with_listener(listener_b),
            acknowledging_applier(),
        )
        .map_err(dbg)?,
    );

    wait_for("ma becomes ready leader and seeds mb", || {
        node_a.verify_leader().is_ok()
            && node_b
                .telemetry()
                .is_ok_and(|t| t.snapshots_installed >= 1 && t.apply_halted.is_none())
    })?;

    for step in 1_u64..=2 {
        replicated(
            authorize_commit(
                Some(node_a.as_ref()),
                intent(&format!("/v1/claims/crash-mismatch-{step}")),
                step * 100,
            )
            .map_err(dbg)?,
        )?;
    }
    wait_for("mb applies entries before simulated crash", || {
        node_b
            .telemetry()
            .is_ok_and(|t| t.applied_commits == 2 && t.apply_halted.is_none())
    })?;

    node_b.shutdown().map_err(dbg)?;
    node_a.shutdown().map_err(dbg)?;

    // Simulate a crash between `persist_snapshot_image_to_disk()` (which wrote a newer
    // image@T with digest B) and `persist_hard_state_to_disk()` (which still holds old
    // `genesis_seed_meta` bound to digest A at index 1).
    let dir_b = state_dirs.get(1).ok_or("dir b missing")?.path();
    let store_b = super::storage::RaftStateStore::open(dir_b.to_path_buf()).map_err(dbg)?;
    let newer_image = super::storage::SnapshotImage::seal_with_limit(
        super::storage::SnapshotPayloads {
            sqlite_bytes: b"newer-snapshot-image-written-before-crash-at-T".to_vec(),
            ..Default::default()
        },
        200,
        2,
        None,
        super::storage::MAX_SNAPSHOT_IMAGE_BYTES,
    )
    .map_err(dbg)?;
    let newer_ref = newer_image.application_state_ref();
    store_b
        .save_snapshot_image(&newer_ref, &newer_image)
        .map_err(dbg)?;

    // Restart `mb` from disk and bring up unseeded `mc`. `mb` MUST discard the mismatched
    // `genesis_seed_meta` on restore and MUST NOT seed `(index 1, image@T)` to `mc`.
    let node_b_restarted = Arc::new(
        ClusterCoordinator::start(
            ClusterSettings::new(
                "mb",
                *addresses.get(1).ok_or("addr b missing")?,
                make_peers(1),
                key()?,
            )
            .with_state_dir(dir_b.to_path_buf())
            .with_bootstrap(false),
            acknowledging_applier(),
        )
        .map_err(dbg)?,
    );
    let node_c = Arc::new(
        ClusterCoordinator::start(
            ClusterSettings::new(
                "mc",
                *addresses.get(2).ok_or("addr c missing")?,
                make_peers(2),
                key()?,
            )
            .with_state_dir(
                state_dirs
                    .get(2)
                    .ok_or("dir c missing")?
                    .path()
                    .to_path_buf(),
            )
            .with_bootstrap(false),
            acknowledging_applier(),
        )
        .map_err(dbg)?,
    );

    wait_for("restarted mb wins election with mc", || {
        node_b_restarted
            .telemetry()
            .is_ok_and(|t| t.role == "leader")
    })?;

    // Verify restore cleared the mismatched genesis_seed_meta on disk.
    let mb_hard_after: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir_b.join("hard-state.json")).map_err(dbg)?)
            .map_err(dbg)?;
    assert_eq!(
        mb_hard_after.get("genesis_seed_meta"),
        Some(&serde_json::Value::Null),
        "mismatched image digest must clear genesis_seed_meta on restore: {mb_hard_after}"
    );

    // Let several leader heartbeat ticks elapse and verify `mb` actually reached `mc`
    // over the wire, yet NEVER seeded the mismatched `(index 1, image@T)` pair.
    std::thread::sleep(Duration::from_millis(600));
    let c_telemetry = node_c.telemetry().map_err(dbg)?;
    assert!(
        c_telemetry.peer_frames_received >= 2,
        "mc must have received frames from restarted mb: {c_telemetry:?}"
    );
    assert_eq!(
        c_telemetry.snapshots_installed, 0,
        "mc must not be seeded when snapshot_image digest mismatches genesis_seed_meta: {c_telemetry:?}"
    );
    assert_eq!(
        c_telemetry.applied_commits, 0,
        "unseeded mc must not apply entries when seed was refused: {c_telemetry:?}"
    );
    assert!(
        node_b_restarted.verify_leader().is_err(),
        "mb must not establish commit quorum with unseeded mc"
    );

    node_b_restarted.shutdown().map_err(dbg)?;
    node_c.shutdown().map_err(dbg)?;
    Ok(())
}
