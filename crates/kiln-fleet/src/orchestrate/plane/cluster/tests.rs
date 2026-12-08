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
    for _ in 0..1_000 {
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
        .filter(|(_, status)| status.role == "leader" && status.fencing_token.is_some())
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
    let frame: super::wire::PeerFrame = serde_json::from_value(serde_json::json!({
        "envelope": {
            "group_binding_ref": "blake3:00",
            "service_generation": 1,
            "from": "kb",
            "to": "ka",
            "message": { "kind": "vote_response", "term": 99, "voter_id": "kb",
                         "granted": true, "config_epoch": 1, "fencing_epoch": 1 },
        },
        "records": [],
    }))
    .map_err(dbg)?;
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
