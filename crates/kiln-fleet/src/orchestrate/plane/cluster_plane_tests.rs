//! Multi-node integration tests of `--unified` cluster mode: three unified
//! planes elect one Molten Raft leader, only the leader admits fenced claim
//! commits (followers refuse them), every voter's state machine applies the
//! same command to its own store, `/v1/health` reports role, term, peer count,
//! and fencing token, and a claim committed by a leader that then dies is
//! enforced by the leader elected after it.

use std::collections::BTreeMap;
use std::net::{SocketAddr, TcpListener};
use std::sync::Arc;

use super::cluster::{ClusterKey, ClusterSettings, DEFAULT_SNAPSHOT_THRESHOLD};
use super::tests::{
    at, dbg, http_get_json, http_post, http_post_with_headers, limits, test_service,
    test_service_with_authority, wait_for,
};
use super::{UnifiedPlan, run_with_shutdown};

const NODES: [&str; 3] = ["plane-a", "plane-b", "plane-c"];
const SECRET: &[u8] = b"unified-plane-cluster-secret-0123456789";

struct PlaneNode {
    node_id: String,
    peer_addr: SocketAddr,
    peers: BTreeMap<String, SocketAddr>,
    snapshot_threshold: usize,
    service: Arc<crate::api::Service>,
    shutdown: tokio::sync::watch::Sender<bool>,
    supervisor: std::thread::JoinHandle<Result<(), String>>,
    address: String,
    dir: tempfile::TempDir,
}

fn start_planes() -> Result<Vec<PlaneNode>, String> {
    start_planes_with_threshold(super::cluster::DEFAULT_SNAPSHOT_THRESHOLD)
}

fn start_planes_with_threshold(snapshot_threshold: usize) -> Result<Vec<PlaneNode>, String> {
    let listeners = NODES
        .iter()
        .map(|_| TcpListener::bind("127.0.0.1:0"))
        .collect::<Result<Vec<_>, _>>()
        .map_err(dbg)?;
    let peer_addresses: Vec<SocketAddr> = listeners
        .iter()
        .map(TcpListener::local_addr)
        .collect::<Result<_, _>>()
        .map_err(dbg)?;
    let mut planes = Vec::new();
    for (index, listener) in listeners.into_iter().enumerate() {
        let node_id = *NODES.get(index).ok_or("node id missing")?;
        let listen = *peer_addresses.get(index).ok_or("address missing")?;
        let peers: BTreeMap<String, SocketAddr> = NODES
            .iter()
            .zip(&peer_addresses)
            .filter(|(peer, _)| **peer != node_id)
            .map(|(peer, address)| ((*peer).to_owned(), *address))
            .collect();
        let dir = tempfile::tempdir().map_err(dbg)?;
        planes.push(spawn_plane_in_dir(
            node_id,
            listen,
            peers,
            snapshot_threshold,
            index == 0,
            Some(listener),
            dir,
        )?);
    }
    Ok(planes)
}

fn spawn_plane_in_dir(
    node_id: &str,
    listen: SocketAddr,
    peers: BTreeMap<String, SocketAddr>,
    snapshot_threshold: usize,
    is_bootstrap: bool,
    listener: Option<TcpListener>,
    dir: tempfile::TempDir,
) -> Result<PlaneNode, String> {
    let mut settings = ClusterSettings::new(
        node_id,
        listen,
        peers.clone(),
        ClusterKey::derive(SECRET).map_err(dbg)?,
    )
    .with_state_dir(dir.path().join("raft-state"))
    .with_snapshot_threshold_entries(snapshot_threshold)
    .with_bootstrap(is_bootstrap);
    if let Some(bound) = listener {
        settings = settings.with_listener(bound);
    }
    let service = test_service(dir.path())?;
    let (shutdown, shutdown_rx) = tokio::sync::watch::channel(false);
    let plan = UnifiedPlan {
        service: Arc::clone(&service),
        addresses: vec![SocketAddr::from(([127, 0, 0, 1], 0))],
        limits: limits(),
        has_wal: true,
        cluster: Some(settings),
    };
    let supervisor = std::thread::spawn(move || run_with_shutdown(plan, shutdown_rx));
    wait_for("plane readiness", || {
        service
            .control_plane_snapshot()
            .is_some_and(|snapshot| at(&snapshot, "/ready") == true)
    })?;
    let snapshot = service
        .control_plane_snapshot()
        .ok_or("control plane status missing")?;
    let address = at(&snapshot, "/bound/0")
        .as_str()
        .ok_or("bound address missing")?
        .to_owned();
    Ok(PlaneNode {
        node_id: node_id.to_owned(),
        peer_addr: listen,
        peers,
        snapshot_threshold,
        service,
        shutdown,
        supervisor,
        address,
        dir,
    })
}

struct StoppedPlane {
    node_id: String,
    peer_addr: SocketAddr,
    peers: BTreeMap<String, SocketAddr>,
    snapshot_threshold: usize,
    dir: tempfile::TempDir,
}

fn stop_plane_keep_dir(plane: PlaneNode) -> Result<StoppedPlane, String> {
    let PlaneNode {
        node_id,
        peer_addr,
        peers,
        snapshot_threshold,
        shutdown,
        supervisor,
        dir,
        ..
    } = plane;
    if shutdown.send(true).is_err() {
        return Err("supervisor exited before shutdown".to_owned());
    }
    supervisor
        .join()
        .map_err(|_| "supervisor panicked".to_owned())??;
    Ok(StoppedPlane {
        node_id,
        peer_addr,
        peers,
        snapshot_threshold,
        dir,
    })
}

/// `/v1/health` `control_plane.cluster` of every plane.
fn cluster_health(planes: &[PlaneNode]) -> Result<Vec<serde_json::Value>, String> {
    planes
        .iter()
        .map(|plane| {
            let (status, body) = http_get_json(&plane.address, "/v1/health")?;
            if status != 200 {
                return Err(format!("health answered {status}: {body}"));
            }
            Ok(at(&body, "/control_plane/cluster"))
        })
        .collect()
}

/// Index of the leader once every plane agrees on it, its term, and its fence,
/// AND the leader reports `leader_ready == true` and `has_quorum == true`.
fn agreed_leader(health: &[serde_json::Value]) -> Option<usize> {
    let leaders: Vec<usize> = health
        .iter()
        .enumerate()
        .filter(|(_, cluster)| {
            at(cluster, "/role") == "leader"
                && at(cluster, "/leader_ready") == true
                && at(cluster, "/has_quorum") == true
        })
        .map(|(index, _)| index)
        .collect();
    let [leader] = leaders.as_slice() else {
        return None;
    };
    let leader_health = health.get(*leader)?;
    let token = at(leader_health, "/fencing_token");
    let agreed = token.is_u64()
        && health.iter().all(|cluster| {
            at(cluster, "/term") == at(leader_health, "/term")
                && at(cluster, "/leader_id") == at(leader_health, "/node_id")
                && at(cluster, "/fencing_token") == token
        });
    agreed.then_some(*leader)
}

/// Wait until all `planes` agree on a ready leader (`verify_leader().is_ok()`).
fn wait_for_ready_leader(planes: &[PlaneNode]) -> Result<(usize, Vec<serde_json::Value>), String> {
    let mut health = Vec::new();
    let mut ready_idx = None;
    let waited = wait_for("cluster ready leader agreed", || {
        health = cluster_health(planes).unwrap_or_default();
        if let Some(idx) = agreed_leader(&health)
            && planes
                .get(idx)
                .and_then(|plane| plane.service.cluster())
                .is_some_and(|cluster| cluster.verify_leader().is_ok())
        {
            ready_idx = Some(idx);
            true
        } else {
            false
        }
    });
    if let Err(err) = waited {
        return Err(format!("{err}; last health={health:?}"));
    }
    let idx = ready_idx.ok_or("no ready leader")?;
    Ok((idx, health))
}

fn claim_body(path: &str) -> serde_json::Value {
    scoped_claim_body("onix/kiln", path, &format!("cluster-{path}"))
}

fn scoped_claim_body(repo: &str, path: &str, session: &str) -> serde_json::Value {
    serde_json::json!({
        "scope": format!("{repo} {path}"),
        "tool": "omp",
        "session": session,
        "purpose": "fenced cluster commit",
        "lease_minutes": 5,
    })
}

fn stop_plane(plane: PlaneNode) -> Result<(), String> {
    if plane.shutdown.send(true).is_err() {
        return Err("supervisor exited before shutdown".to_owned());
    }
    plane
        .supervisor
        .join()
        .map_err(|_| "supervisor panicked".to_owned())?
}

/// Live claims in `plane`'s own store held by `session`.
fn claims_of(plane: &PlaneNode, session: &str) -> Result<Vec<serde_json::Value>, String> {
    let (status, body) = http_get_json(&plane.address, "/v1/claims")?;
    if status != 200 {
        return Err(format!("claims answered {status}: {body}"));
    }
    Ok(at(&body, "/claims")
        .as_array()
        .map(|claims| {
            claims
                .iter()
                .filter(|claim| at(claim, "/holder/session") == session)
                .cloned()
                .collect()
        })
        .unwrap_or_default())
}

#[test]
// r[verify kiln.aspen_molten.consensus_coordination]
fn unified_planes_elect_a_leader_fence_commits_and_report_cluster_health() -> Result<(), String> {
    let planes = start_planes()?;
    let mut health = Vec::new();
    wait_for("cluster leader agreed through /v1/health", || {
        health = cluster_health(&planes).unwrap_or_default();
        agreed_leader(&health).is_some()
    })?;
    let leader = agreed_leader(&health).ok_or("no agreed leader")?;
    let leader_health = health.get(leader).ok_or("leader health missing")?.clone();
    let term = at(&leader_health, "/term").as_u64().ok_or("term missing")?;
    let token = at(&leader_health, "/fencing_token")
        .as_u64()
        .ok_or("fencing token missing")?;
    assert!(term >= 1);
    assert_eq!(token >> 32, term, "the fence packs the leader term");
    for (index, cluster) in health.iter().enumerate() {
        assert_eq!(at(cluster, "/enabled"), true, "{cluster}");
        assert_eq!(at(cluster, "/peer_count"), 2, "{cluster}");
        assert_eq!(at(cluster, "/quorum_size"), 2, "{cluster}");
        assert_eq!(at(cluster, "/has_quorum"), true, "{cluster}");
        let expected_role = if index == leader {
            "leader"
        } else {
            "follower"
        };
        assert_eq!(at(cluster, "/role"), expected_role, "{cluster}");
    }
    for plane in &planes {
        let snapshot = plane
            .service
            .control_plane_snapshot()
            .ok_or("control plane missing")?;
        assert_eq!(at(&snapshot, "/components/cluster/state"), "running");
        assert_eq!(at(&snapshot, "/healthy"), true);
    }

    // Followers refuse every replicated command and name the leader.
    let leader_id = at(&leader_health, "/node_id");
    let replicated_routes = [
        "/v1/claims",
        "/v1/work/admit",
        "/v1/cairn/promote",
        "/v1/cairn/archive",
        "/v1/projects/enroll",
        "/v1/projects/remove",
        "/v1/projects/sync-cairns",
    ];
    for (index, plane) in planes.iter().enumerate() {
        if index == leader {
            continue;
        }
        for route in replicated_routes {
            let (status, body) = http_post(&plane.address, route, &claim_body("crates/x"))?;
            assert_eq!(status, 503, "{route}: {body}");
            assert_eq!(
                at(&body, "/code"),
                "fleet_cluster_not_leader",
                "{route}: {body}"
            );
            assert_eq!(
                at(&body, "/cluster/leader_hint"),
                leader_id,
                "{route}: {body}"
            );
        }
    }

    // The leader commits the claim through a quorum under its fence.
    let leader_plane = planes.get(leader).ok_or("leader plane missing")?;
    let (status, body) = http_post(
        &leader_plane.address,
        "/v1/claims",
        &claim_body("crates/kiln-fleet"),
    )?;
    assert_eq!(status, 201, "{body}");
    assert_eq!(at(&body, "/cluster_commit/fencing_token"), token, "{body}");
    assert_eq!(at(&body, "/cluster_commit/term"), term, "{body}");
    let record_ref = at(&body, "/cluster_commit/record_ref");
    assert!(record_ref.is_string(), "{body}");

    // Every voter's state machine applies the same fenced command to its own
    // store, visible in /v1/health.
    wait_for("fenced record applied on every voter", || {
        cluster_health(&planes).is_ok_and(|all| {
            all.iter().all(|cluster| {
                at(cluster, "/applied_commits") == 1
                    && at(cluster, "/last_applied_fencing_token") == token
                    && at(cluster, "/recent_commits/0/record_ref") == record_ref
                    && at(cluster, "/recent_commits/0/intent/path") == "/v1/claims"
                    && at(cluster, "/recent_commits/0/status") == 201
            })
        })
    })?;

    for plane in planes {
        if plane.shutdown.send(true).is_err() {
            return Err("supervisor exited before shutdown".to_owned());
        }
        plane
            .supervisor
            .join()
            .map_err(|_| "supervisor panicked".to_owned())??;
        let stopped = plane
            .service
            .control_plane_snapshot()
            .ok_or("control plane missing after drain")?;
        assert_eq!(at(&stopped, "/components/cluster/state"), "stopped");
        assert_eq!(at(&stopped, "/cluster/lifecycle"), "stopped");
    }
    Ok(())
}

#[test]
// r[verify kiln.aspen_molten.consensus_coordination]
fn claims_committed_by_a_dead_leader_are_enforced_by_its_successor() -> Result<(), String> {
    const SCOPE_REPO: &str = "onixresearch/kiln";
    let mut planes = start_planes()?;
    let mut health = Vec::new();
    wait_for("cluster leader agreed", || {
        health = cluster_health(&planes).unwrap_or_default();
        agreed_leader(&health).is_some()
    })?;
    let leader = agreed_leader(&health).ok_or("no agreed leader")?;
    let leader_health = health.get(leader).ok_or("leader health missing")?.clone();
    let old_term = at(&leader_health, "/term").as_u64().ok_or("term missing")?;
    let old_token = at(&leader_health, "/fencing_token")
        .as_u64()
        .ok_or("fencing token missing")?;

    // The leader commits a claim; its own state machine grants it.
    let leader_plane = planes.get(leader).ok_or("leader plane missing")?;
    let (status, granted) = http_post(
        &leader_plane.address,
        "/v1/claims",
        &scoped_claim_body(SCOPE_REPO, "crates/kiln-fleet", "failover-holder"),
    )?;
    assert_eq!(status, 201, "{granted}");
    let identity = at(&granted, "/claim/identity");
    assert!(identity.is_string(), "{granted}");

    // Every follower's state machine applied the same command to its own
    // store: the claim, with the same identity, is live there.
    wait_for("claim applied to every replica store", || {
        cluster_health(&planes).is_ok_and(|all| {
            all.iter().all(|cluster| {
                at(cluster, "/applied_commits") == 1
                    && at(cluster, "/recent_commits/0/status") == 201
            })
        })
    })
    .map_err(|err| format!("{err}; health={:?}", cluster_health(&planes)))?;
    for plane in &planes {
        let held = claims_of(plane, "failover-holder")?;
        assert_eq!(held.len(), 1, "{held:?}");
        assert_eq!(
            held.first().map(|claim| at(claim, "/identity")),
            Some(identity.clone())
        );
    }

    // Kill the leader.
    stop_plane(planes.remove(leader))?;

    // The survivors elect a new leader under a strictly higher term and fence.
    let mut survivors_health = Vec::new();
    wait_for("survivors elect a new leader", || {
        survivors_health = cluster_health(&planes).unwrap_or_default();
        agreed_leader(&survivors_health).is_some_and(|index| {
            survivors_health.get(index).is_some_and(|cluster| {
                at(cluster, "/term")
                    .as_u64()
                    .is_some_and(|term| term > old_term)
            })
        })
    })?;
    let new_leader = agreed_leader(&survivors_health).ok_or("no new leader")?;
    let new_health = survivors_health
        .get(new_leader)
        .ok_or("new leader health missing")?;
    let new_term = at(new_health, "/term").as_u64().ok_or("term missing")?;
    let new_token = at(new_health, "/fencing_token")
        .as_u64()
        .ok_or("fencing token missing")?;
    assert!(new_term > old_term, "{new_health}");
    assert!(new_token > old_token, "{new_health}");
    let new_plane = planes.get(new_leader).ok_or("new leader plane missing")?;

    // The dead leader's claim is present in the new leader's store.
    let inherited = claims_of(new_plane, "failover-holder")?;
    assert_eq!(inherited.len(), 1, "{inherited:?}");
    assert_eq!(
        inherited.first().map(|claim| at(claim, "/identity")),
        Some(identity)
    );

    // An overlapping claim from another session conflicts: no split-brain.
    let (status, conflict) = http_post(
        &new_plane.address,
        "/v1/claims",
        &scoped_claim_body(SCOPE_REPO, "crates/kiln-fleet", "failover-intruder"),
    )?;
    assert_eq!(status, 409, "{conflict}");
    assert_eq!(
        at(&conflict, "/cluster_commit/fencing_token"),
        new_token,
        "{conflict}"
    );
    assert!(claims_of(new_plane, "failover-intruder")?.is_empty());

    // A disjoint claim is granted under the new leader's fence.
    let (status, disjoint) = http_post(
        &new_plane.address,
        "/v1/claims",
        &scoped_claim_body(SCOPE_REPO, "crates/kiln-cli", "failover-intruder"),
    )?;
    assert_eq!(status, 201, "{disjoint}");
    assert_eq!(
        at(&disjoint, "/cluster_commit/fencing_token"),
        new_token,
        "{disjoint}"
    );
    assert_eq!(
        at(&disjoint, "/cluster_commit/term"),
        new_term,
        "{disjoint}"
    );

    // The surviving follower applied both commands in the same order.
    wait_for("survivor state machines converge", || {
        planes.iter().all(|plane| {
            claims_of(plane, "failover-intruder").is_ok_and(|held| held.len() == 1)
                && claims_of(plane, "failover-holder").is_ok_and(|held| held.len() == 1)
        })
    })?;
    for plane in planes {
        stop_plane(plane)?;
    }
    Ok(())
}

#[test]
fn single_node_unified_plane_reports_cluster_disabled() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(dbg)?;
    let service = test_service(dir.path())?;
    let (shutdown, shutdown_rx) = tokio::sync::watch::channel(false);
    let plan = UnifiedPlan {
        service: Arc::clone(&service),
        addresses: vec![SocketAddr::from(([127, 0, 0, 1], 0))],
        limits: limits(),
        has_wal: true,
        cluster: None,
    };
    let supervisor = std::thread::spawn(move || run_with_shutdown(plan, shutdown_rx));
    wait_for("readiness", || {
        service
            .control_plane_snapshot()
            .is_some_and(|snapshot| at(&snapshot, "/ready") == true)
    })?;
    let snapshot = service
        .control_plane_snapshot()
        .ok_or("control plane missing")?;
    assert_eq!(at(&snapshot, "/cluster/enabled"), false);
    assert_eq!(at(&snapshot, "/components/cluster/state"), "disabled");
    let address = at(&snapshot, "/bound/0")
        .as_str()
        .ok_or("bound address missing")?
        .to_owned();
    // Single-node commits need no fence and carry no quorum receipt.
    let (status, body) = http_post(&address, "/v1/claims", &claim_body("crates/solo"))?;
    assert_eq!(status, 201, "{body}");
    assert!(at(&body, "/cluster_commit").is_null(), "{body}");
    if shutdown.send(true).is_err() {
        return Err("supervisor exited before shutdown".to_owned());
    }
    supervisor
        .join()
        .map_err(|_| "supervisor panicked".to_owned())??;
    Ok(())
}

#[test]
fn restarted_unified_plane_recovers_durable_raft_state_and_claims() -> Result<(), String> {
    let mut planes = start_planes()?;
    let (leader_idx, _health) = wait_for_ready_leader(&planes)?;
    let follower_idx = (0..planes.len())
        .find(|idx| *idx != leader_idx)
        .ok_or("no follower")?;
    let leader = planes.get(leader_idx).ok_or("leader missing")?;

    // Commit a claim and a work item on the leader.
    let (status, claim_res) = http_post(
        &leader.address,
        "/v1/claims",
        &scoped_claim_body("onix/kiln", "crates/restart-a", "restart-holder-a"),
    )?;
    assert_eq!(status, 201, "{claim_res}");
    let (status, work_res) = http_post(
        &leader.address,
        "/v1/work/admit",
        &serde_json::json!({
            "repository": "onix/kiln",
            "title": "Restart recovery work item",
            "requested_outcome": "Survives voter restart",
            "permitted_paths": ["crates/restart-a"],
        }),
    )?;
    assert_eq!(status, 201, "{work_res}");

    wait_for("all 3 planes apply initial claim and work", || {
        cluster_health(&planes).is_ok_and(|all| {
            all.iter()
                .all(|c| at(c, "/applied_commits") == 2 && at(c, "/apply_halted").is_null())
        })
    })?;

    // Stop one follower while retaining its SQLite + raft-state directory.
    let stopped = stop_plane_keep_dir(planes.remove(follower_idx))?;

    // Commit a second claim while that voter is down.
    let survivor_leader = planes
        .get(if leader_idx > follower_idx {
            leader_idx - 1
        } else {
            leader_idx
        })
        .ok_or("surviving leader missing")?;
    let (status, claim2) = http_post(
        &survivor_leader.address,
        "/v1/claims",
        &scoped_claim_body("onix/kiln", "crates/restart-b", "restart-holder-b"),
    )?;
    assert_eq!(status, 201, "{claim2}");

    // Restart the stopped plane with the exact same dir (SQLite + raft-state).
    let restarted = spawn_plane_in_dir(
        &stopped.node_id,
        stopped.peer_addr,
        stopped.peers,
        stopped.snapshot_threshold,
        false,
        None,
        stopped.dir,
    )?;
    planes.insert(follower_idx, restarted);

    wait_for("restarted plane rejoins and catches up", || {
        cluster_health(&planes).is_ok_and(|all| {
            all.iter()
                .all(|c| at(c, "/applied_commits") == 3 && at(c, "/apply_halted").is_null())
        })
    })?;

    let restarted_plane = planes.get(follower_idx).ok_or("restarted plane missing")?;
    assert_eq!(claims_of(restarted_plane, "restart-holder-a")?.len(), 1);
    assert_eq!(claims_of(restarted_plane, "restart-holder-b")?.len(), 1);
    let (status, work_list) = http_get_json(&restarted_plane.address, "/v1/work")?;
    assert_eq!(status, 200, "{work_list}");
    assert_eq!(
        at(&work_list, "/ranked").as_array().map_or(0, Vec::len),
        1,
        "{work_list}"
    );

    for plane in planes {
        stop_plane(plane)?;
    }
    Ok(())
}

#[test]
fn lagging_follower_installs_sqlite_snapshot_and_enforces_pre_compaction_claims_as_leader()
-> Result<(), String> {
    const SCOPE_REPO: &str = "onixresearch/kiln";
    let mut planes = start_planes_with_threshold(4)?;
    let mut health = Vec::new();
    wait_for("initial cluster leader agreed", || {
        health = cluster_health(&planes).unwrap_or_default();
        agreed_leader(&health).is_some()
    })?;
    let leader_idx = agreed_leader(&health).ok_or("no leader")?;
    let follower_idx = (0..planes.len())
        .find(|idx| *idx != leader_idx)
        .ok_or("no follower")?;
    let target_follower_id = planes
        .get(follower_idx)
        .ok_or("follower missing")?
        .node_id
        .clone();

    // Commit the pre-compaction claim on Leader 1.
    let leader = planes.get(leader_idx).ok_or("leader missing")?;
    let (status, granted) = http_post(
        &leader.address,
        "/v1/claims",
        &scoped_claim_body(SCOPE_REPO, "crates/kiln-fleet", "pre-compaction-holder"),
    )?;
    assert_eq!(status, 201, "{granted}");
    let pre_claim_id = at(&granted, "/claim/identity");

    wait_for("pre-compaction claim applied on all 3 planes", || {
        cluster_health(&planes).is_ok_and(|all| {
            all.iter()
                .all(|c| at(c, "/applied_commits") == 1 && at(c, "/apply_halted").is_null())
        })
    })?;

    // Isolate the target follower so it misses subsequent commits and log compaction.
    planes
        .get(follower_idx)
        .ok_or("follower missing")?
        .service
        .cluster()
        .ok_or("follower cluster missing")?
        .set_isolated(true);

    // Commit 6 more disjoint claims so the leader crosses snapshot_threshold (4)
    // and compacts its Raft log into a consistent SQLite snapshot.
    for step in 1..=6 {
        let (status, resp) = http_post(
            &leader.address,
            "/v1/claims",
            &scoped_claim_body(
                SCOPE_REPO,
                &format!("crates/snap-unit-{step}"),
                &format!("snap-holder-{step}"),
            ),
        )?;
        assert_eq!(status, 201, "claim {step}: {resp}");
    }
    let leader_redb_file = leader.dir.path().join("raft-state").join("raft.redb");
    wait_for("leader persists SQLite snapshot in Redb", || {
        leader_redb_file.exists()
            && cluster_health(&planes).is_ok_and(|all| {
                all.get(leader_idx)
                    .is_some_and(|c| at(c, "/applied_commits").as_u64().is_some_and(|n| n >= 7))
            })
    })?;

    // Heal the isolated follower and verify snapshot catch-up succeeds without halting.
    planes
        .get(follower_idx)
        .ok_or("follower missing")?
        .service
        .cluster()
        .ok_or("follower cluster missing")?
        .set_isolated(false);

    wait_for("follower installs SQLite snapshot and catches up", || {
        cluster_health(&planes).is_ok_and(|all| {
            all.get(follower_idx).is_some_and(|c| {
                at(c, "/snapshots_installed")
                    .as_u64()
                    .is_some_and(|n| n >= 1)
                    && at(c, "/apply_halted").is_null()
                    && at(c, "/applied_commits").as_u64().is_some_and(|n| n >= 7)
            })
        })
    })?;

    let healed = planes.get(follower_idx).ok_or("healed follower missing")?;
    let pre_claims = claims_of(healed, "pre-compaction-holder")?;
    assert_eq!(pre_claims.len(), 1, "{pre_claims:?}");
    assert_eq!(
        pre_claims.first().map(|c| at(c, "/identity")),
        Some(pre_claim_id)
    );
    assert_eq!(claims_of(healed, "snap-holder-6")?.len(), 1);

    // Force elections until the healed follower itself is elected leader,
    // proving it enforces the pre-compaction claim from its installed SQLite snapshot.
    let mut elected_target_idx = None;
    for _round in 0..10 {
        let mut cur_health = Vec::new();
        wait_for("converged leader before step-down", || {
            cur_health = cluster_health(&planes).unwrap_or_default();
            agreed_leader(&cur_health).is_some()
        })?;
        let cur_leader = agreed_leader(&cur_health).ok_or("no converged leader")?;
        if planes
            .get(cur_leader)
            .is_some_and(|p| p.node_id == target_follower_id)
        {
            elected_target_idx = Some(cur_leader);
            break;
        }
        let stopped = stop_plane_keep_dir(planes.remove(cur_leader))?;
        let mut next_health = Vec::new();
        wait_for("survivors elect successor leader", || {
            next_health = cluster_health(&planes).unwrap_or_default();
            agreed_leader(&next_health).is_some()
        })?;
        let next_leader = agreed_leader(&next_health).ok_or("no successor leader")?;
        if planes
            .get(next_leader)
            .is_some_and(|p| p.node_id == target_follower_id)
        {
            elected_target_idx = Some(next_leader);
            // Keep the stopped node down so 2 voters remain with target as leader.
            drop(stopped);
            break;
        }
        // Restart the stopped node so we have 3 nodes again, then depose the other leader.
        let restarted = spawn_plane_in_dir(
            &stopped.node_id,
            stopped.peer_addr,
            stopped.peers,
            stopped.snapshot_threshold,
            false,
            None,
            stopped.dir,
        )?;
        planes.push(restarted);
        wait_for("3-node convergence before next step-down", || {
            cluster_health(&planes).is_ok_and(|all| agreed_leader(&all).is_some())
        })?;
    }

    let healed_leader_idx =
        elected_target_idx.ok_or("healed follower was not elected leader within 10 failovers")?;
    let healed_leader = planes
        .get(healed_leader_idx)
        .ok_or("healed leader missing")?;
    assert_eq!(healed_leader.node_id, target_follower_id);

    // Pre-compaction claim MUST be enforced with 409 Conflict by the healed leader.
    let (status, conflict) = http_post(
        &healed_leader.address,
        "/v1/claims",
        &scoped_claim_body(SCOPE_REPO, "crates/kiln-fleet", "post-snapshot-intruder"),
    )?;
    assert_eq!(status, 409, "{conflict}");

    // New disjoint claim succeeds under the healed leader's fence.
    let (status, fresh) = http_post(
        &healed_leader.address,
        "/v1/claims",
        &scoped_claim_body(SCOPE_REPO, "crates/post-snap-ok", "post-snapshot-holder"),
    )?;
    assert_eq!(status, 201, "{fresh}");

    for plane in planes {
        stop_plane(plane)?;
    }
    Ok(())
}

#[test]
fn swarm_merge_train_decision_and_token_mutations_replicate_across_failover() -> Result<(), String>
{
    let mut planes = start_planes()?;
    let (leader_idx, health) = wait_for_ready_leader(&planes)?;
    let leader_health = health.get(leader_idx).ok_or("leader health missing")?;
    let old_term = at(leader_health, "/term").as_u64().ok_or("term missing")?;
    let old_token = at(leader_health, "/fencing_token")
        .as_u64()
        .ok_or("fencing token missing")?;

    // Verify followers refuse all newly replicated control-plane routes with 503.
    let follower_idx = (0..planes.len())
        .find(|idx| *idx != leader_idx)
        .ok_or("no follower")?;
    let follower = planes.get(follower_idx).ok_or("follower missing")?;
    let dummy_id = "a".repeat(64);
    for route in [
        "/v1/swarms".to_owned(),
        "/v1/merge-train/enqueue".to_owned(),
        "/v1/merge-train/pause".to_owned(),
        "/v1/merge-train/derivation".to_owned(),
        "/v1/merge-train/proof".to_owned(),
        "/v1/disruption-budgets".to_owned(),
        "/v1/tokens".to_owned(),
        "/v1/machines/britton-desktop/spec".to_owned(),
        format!("/v1/decisions/{dummy_id}/answer"),
        "/v1/approvals/apr-1/approve".to_owned(),
        "/v1/dispatch/pause".to_owned(),
    ] {
        let (status, body) = http_post(&follower.address, &route, &serde_json::json!({}))?;
        assert_eq!(status, 503, "{route}: {body}");
        assert_eq!(
            at(&body, "/code"),
            "fleet_cluster_not_leader",
            "{route}: {body}"
        );
    }

    let leader = planes.get(leader_idx).ok_or("leader missing")?;

    // 1. Swarm creation + member spawn + board post.
    let (status, swarm_created) = http_post(
        &leader.address,
        "/v1/swarms",
        &serde_json::json!({
            "title": "HA failover swarm",
            "allowed_scopes": ["onix/kiln crates/kiln-fleet"],
        }),
    )?;
    assert_eq!(status, 201, "{swarm_created}");
    assert_eq!(
        at(&swarm_created, "/cluster_commit/fencing_token"),
        old_token
    );
    let swarm_id = at(&swarm_created, "/swarm/identity")
        .as_str()
        .ok_or("swarm identity missing")?
        .to_owned();
    let (status, member_spawned) = http_post(
        &leader.address,
        &format!("/v1/swarms/{swarm_id}/members"),
        &serde_json::json!({
            "name": "worker-ha",
            "role": "author",
            "scope": "onix/kiln crates/kiln-fleet",
            "harness": "omp",
            "model": "claude-sonnet-4-6",
            "brief": "verify replication",
        }),
    )?;
    assert_eq!(status, 201, "{member_spawned}");
    let (status, board_posted) = http_post(
        &leader.address,
        &format!("/v1/swarms/{swarm_id}/board"),
        &serde_json::json!({
            "sender": "worker-ha",
            "kind": "status",
            "body": "replicated board entry #1",
        }),
    )?;
    assert_eq!(status, 201, "{board_posted}");

    // 2. Merge-train enqueue + derivation attach + proof commit + pause.
    let now_ms = (leader.service.clock)();
    let (status, enqueued) = http_post(
        &leader.address,
        "/v1/merge-train/enqueue",
        &serde_json::json!({
            "actor": "brittonr",
            "pr_number": 42,
            "repository": "onix/kiln",
            "head_sha": "a".repeat(40),
            "author": "brittonr",
            "reviewed": true,
            "last_green_ms": now_ms,
        }),
    )?;
    assert_eq!(status, 200, "{enqueued}");
    assert_eq!(at(&enqueued, "/cluster_commit/fencing_token"), old_token);
    let derivation_digest = format!("blake3:{}", "c".repeat(64));
    let (status, attached) = http_post(
        &leader.address,
        "/v1/merge-train/derivation",
        &serde_json::json!({
            "pr_number": 42,
            "actor": "brittonr",
            "derivation": {
                "derivation_blake3": derivation_digest,
                "parent_tree_blake3": format!("blake3:{}", "1".repeat(64)),
                "output_tree_blake3": format!("blake3:{}", "2".repeat(64)),
                "op_kind": "rename_symbol",
                "early_cutoff_hit": true,
            }
        }),
    )?;
    assert_eq!(status, 200, "{attached}");
    assert_eq!(at(&attached, "/cluster_commit/fencing_token"), old_token);
    // Deterministic 400 (target_base_sha not yet known) still commits through Raft with receipt.
    let (status, proof_resp) = http_post(
        &leader.address,
        "/v1/merge-train/proof",
        &serde_json::json!({
            "actor": "brittonr",
            "pr_a": 42,
            "pr_b": 43,
            "base_sha": "a".repeat(40),
            "base_tree_blake3": format!("blake3:{}", "1".repeat(64)),
            "ab_tree_blake3": format!("blake3:{}", "9".repeat(64)),
            "ba_tree_blake3": format!("blake3:{}", "9".repeat(64)),
            "proof_blake3": format!("blake3:{}", "f".repeat(64)),
            "disjoint_paths": true,
        }),
    )?;
    assert_eq!(status, 400, "{proof_resp}");
    assert_eq!(at(&proof_resp, "/code"), "merge_train_invalid_input");
    assert_eq!(at(&proof_resp, "/cluster_commit/fencing_token"), old_token);
    let (status, paused) = http_post(
        &leader.address,
        "/v1/merge-train/pause",
        &serde_json::json!({ "actor": "brittonr", "reason": "ha failover check" }),
    )?;
    assert_eq!(status, 200, "{paused}");

    // 3. Disruption budget + machine spec.
    let (status, budget_resp) = http_post(
        &leader.address,
        "/v1/disruption-budgets",
        &serde_json::json!({
            "disruption_budgets": [{
                "name": "control-plane",
                "hosts": ["britton-desktop"],
                "max_unavailable": 0
            }]
        }),
    )?;
    assert_eq!(status, 200, "{budget_resp}");
    let (status, spec_resp) = http_post(
        &leader.address,
        "/v1/machines/britton-desktop/spec",
        &serde_json::json!({
            "target_rev": "b".repeat(40),
            "target_flake_ref": "github:OnixComputer/onix-core/main",
        }),
    )?;
    assert_eq!(status, 200, "{spec_resp}");

    // 4. API token creation: plaintext must be returned on leader and NEVER written to raft-log.json.
    let (status, token_resp) = http_post(
        &leader.address,
        "/v1/tokens",
        &serde_json::json!({
            "label": "ha-failover-token",
            "owner": "brittonr",
            "role": "read_only",
        }),
    )?;
    assert_eq!(status, 201, "{token_resp}");
    let plaintext_token = at(&token_resp, "/token")
        .as_str()
        .ok_or("plaintext token missing")?
        .to_owned();
    let token_id = at(&token_resp, "/record/token_id")
        .as_str()
        .ok_or("token_id missing")?
        .to_owned();
    assert_eq!(at(&token_resp, "/cluster_commit/fencing_token"), old_token);

    // 5. Replicated decision answer (deterministic 404 still commits through Raft with receipt).
    let (status, decision_resp) = http_post(
        &leader.address,
        &format!("/v1/decisions/{dummy_id}/answer"),
        &serde_json::json!({ "text": "approved" }),
    )?;
    assert_eq!(status, 404, "{decision_resp}");
    assert_eq!(
        at(&decision_resp, "/cluster_commit/fencing_token"),
        old_token
    );

    // 6. Replicated live-policy reload (`POST /v1/config/reload`) survives failover.
    let (status, reload_resp) = http_post(
        &leader.address,
        "/v1/config/reload",
        &serde_json::json!({
            "autonomous_reconcile": true,
            "auto_remediate": true,
        }),
    )?;
    assert_eq!(status, 200, "{reload_resp}");
    assert_eq!(at(&reload_resp, "/cluster_commit/fencing_token"), old_token);
    assert_eq!(at(&reload_resp, "/policy/autonomous_reconcile"), true);
    assert_eq!(at(&reload_resp, "/policy/auto_remediate"), true);

    // Verify plaintext token secret never entered the persisted Redb Raft log on disk.
    let log_bytes =
        std::fs::read(leader.dir.path().join("raft-state").join("raft.redb")).map_err(dbg)?;
    let log_text = String::from_utf8_lossy(&log_bytes);
    assert!(
        !log_text.contains(&plaintext_token),
        "plaintext API token leaked into raft.redb!"
    );

    // Wait for all 3 planes to apply all 12 commits.
    wait_for("all 3 planes apply all replicated mutations", || {
        cluster_health(&planes).is_ok_and(|all| {
            all.iter()
                .all(|c| at(c, "/applied_commits") == 12 && at(c, "/apply_halted").is_null())
        })
    })?;

    // Kill Leader 1!
    stop_plane(planes.remove(leader_idx))?;

    // Survivors elect Leader 2 under a strictly higher term and fencing token.
    let mut survivors_health = Vec::new();
    wait_for("survivors elect new leader after failover", || {
        survivors_health = cluster_health(&planes).unwrap_or_default();
        agreed_leader(&survivors_health).is_some_and(|idx| {
            survivors_health
                .get(idx)
                .is_some_and(|c| at(c, "/term").as_u64().is_some_and(|t| t > old_term))
        })
    })?;
    let new_leader_idx = agreed_leader(&survivors_health).ok_or("no new leader")?;
    let new_token = at(
        survivors_health
            .get(new_leader_idx)
            .ok_or("new leader health missing")?,
        "/fencing_token",
    )
    .as_u64()
    .ok_or("new fencing token missing")?;
    assert!(new_token > old_token);
    let new_leader = planes.get(new_leader_idx).ok_or("new leader missing")?;

    // Verify every replicated store survived failover on Leader 2!
    let new_policy = new_leader.service.live_policy_snapshot();
    assert!(
        new_policy.autonomous_reconcile && new_policy.auto_remediate,
        "live_policy toggles must survive leader failover: {new_policy:?}"
    );

    let (status, swarms) = http_get_json(&new_leader.address, "/v1/swarms")?;
    assert_eq!(status, 200, "{swarms}");
    assert_eq!(at(&swarms, "/swarms/0/identity"), swarm_id, "{swarms}");

    let (status, board) =
        http_get_json(&new_leader.address, &format!("/v1/swarms/{swarm_id}/board"))?;
    assert_eq!(status, 200, "{board}");
    assert!(
        board.to_string().contains("replicated board entry #1"),
        "{board}"
    );

    let (status, mt_status) = http_get_json(&new_leader.address, "/v1/merge-train/status")?;
    assert_eq!(status, 200, "{mt_status}");
    assert_eq!(at(&mt_status, "/paused"), true, "{mt_status}");
    assert_eq!(
        at(&mt_status, "/queue/0/entry/pr_number"),
        42,
        "{mt_status}"
    );
    assert_eq!(
        at(&mt_status, "/queue/0/entry/derivation/derivation_blake3"),
        derivation_digest,
        "{mt_status}"
    );
    assert_eq!(
        at(&mt_status, "/queue/0/entry/derivation/op_kind"),
        "rename_symbol",
        "{mt_status}"
    );
    assert_eq!(
        at(&mt_status, "/queue/0/entry/derivation/early_cutoff_hit"),
        true,
        "{mt_status}"
    );

    let (status, budgets) = http_get_json(&new_leader.address, "/v1/disruption-budgets")?;
    assert_eq!(status, 200, "{budgets}");
    assert_eq!(
        at(&budgets, "/disruption_budgets/0/name"),
        "control-plane",
        "{budgets}"
    );

    let (status, tokens) = http_get_json(&new_leader.address, "/v1/tokens")?;
    assert_eq!(status, 200, "{tokens}");
    assert_eq!(at(&tokens, "/tokens/0/token_id"), token_id, "{tokens}");

    // Follow-up mutations on Leader 2 replicate under the strictly higher fence!
    let (status, resumed) = http_post(
        &new_leader.address,
        "/v1/merge-train/resume",
        &serde_json::json!({ "actor": "brittonr" }),
    )?;
    assert_eq!(status, 200, "{resumed}");
    assert_eq!(at(&resumed, "/cluster_commit/fencing_token"), new_token);

    let (status, revoked) = http_post(
        &new_leader.address,
        &format!("/v1/tokens/{token_id}/revoke"),
        &serde_json::json!({}),
    )?;
    assert_eq!(status, 200, "{revoked}");
    assert_eq!(at(&revoked, "/cluster_commit/fencing_token"), new_token);

    wait_for(
        "surviving follower converges on post-failover mutations",
        || {
            planes.iter().all(|plane| {
                http_get_json(&plane.address, "/v1/merge-train/status")
                    .is_ok_and(|(st, body)| st == 200 && at(&body, "/paused") == false)
            })
        },
    )?;

    for plane in planes {
        stop_plane(plane)?;
    }
    Ok(())
}

#[test]
fn genesis_bootstrap_seeding_and_unseeded_quorum_fencing() -> Result<(), String> {
    const SCOPE_REPO: &str = "onixresearch/kiln";
    let ids = ["seed-a", "follower-b", "follower-c"];
    let listeners: Vec<TcpListener> = (0..3)
        .map(|_| TcpListener::bind("127.0.0.1:0"))
        .collect::<Result<_, _>>()
        .map_err(dbg)?;
    let addresses: Vec<SocketAddr> = listeners
        .iter()
        .map(TcpListener::local_addr)
        .collect::<Result<_, _>>()
        .map_err(dbg)?;
    let peers_for = |index: usize| -> BTreeMap<String, SocketAddr> {
        let self_id = ids.get(index).copied().unwrap_or_default();
        ids.iter()
            .zip(&addresses)
            .filter(|(peer, _)| **peer != self_id)
            .map(|(peer, address)| ((*peer).to_owned(), *address))
            .collect()
    };

    // Prepare Node A's directory with a pre-existing claim in SQLite (simulating
    // single-node -> 3-node HA cutover on britton-desktop) and empty raft-state.
    let dir_a = tempfile::tempdir().map_err(dbg)?;
    {
        let pre_service = test_service(dir_a.path())?;
        let req = crate::http::Request {
            method: "POST".to_owned(),
            path: "/v1/claims".to_owned(),
            query: None,
            headers: Vec::new(),
            authorization: None,
            if_none_match: None,
            body: serde_json::to_vec(&scoped_claim_body(
                SCOPE_REPO,
                "crates/kiln-fleet",
                "pre-existing-holder",
            ))
            .map_err(dbg)?,
        };
        let resp = pre_service.route("britton-desktop", &req, crate::log::now_ms());
        assert_eq!(resp.status, 201, "{}", resp.body);
        assert!(
            pre_service.store.has_existing_state()?,
            "pre-existing SQLite DB must report has_existing_state == true"
        );
    }

    // 1. Refusal check: starting Node A at Raft genesis on a non-empty SQLite DB
    //    WITHOUT `--cluster-bootstrap` MUST fail immediately.
    let bad_settings = ClusterSettings::new(
        "seed-a",
        *addresses.first().ok_or("addr a missing")?,
        peers_for(0),
        ClusterKey::derive(SECRET).map_err(dbg)?,
    )
    .with_state_dir(dir_a.path().join("raft-state"))
    .with_bootstrap(false);
    let probe_service = test_service(dir_a.path())?;
    let refused = crate::orchestrate::plane::cluster::ClusterCoordinator::start_with_snapshotter(
        bad_settings,
        probe_service.replica_applier(),
        probe_service.replica_snapshotter(),
    );
    assert!(
        refused.is_err(),
        "genesis node with existing SQLite state and bootstrap=false must refuse startup"
    );

    let mut listener_iter = listeners.into_iter();
    let listener_a = listener_iter.next().ok_or("listener a missing")?;
    let listener_b = listener_iter.next().ok_or("listener b missing")?;
    let listener_c = listener_iter.next().ok_or("listener c missing")?;

    // 2. Out-of-order cutover check (#23): start empty Nodes B & C FIRST without
    //    `--cluster-bootstrap`. Even though 2/3 nodes are online, unseeded nodes
    //    must NOT campaign or elect a leader over empty state!
    let dir_b = tempfile::tempdir().map_err(dbg)?;
    let dir_c = tempfile::tempdir().map_err(dbg)?;
    let plane_b = spawn_plane_in_dir(
        "follower-b",
        *addresses.get(1).ok_or("addr b missing")?,
        peers_for(1),
        DEFAULT_SNAPSHOT_THRESHOLD,
        false,
        Some(listener_b),
        dir_b,
    )?;
    let plane_c = spawn_plane_in_dir(
        "follower-c",
        *addresses.get(2).ok_or("addr c missing")?,
        peers_for(2),
        DEFAULT_SNAPSHOT_THRESHOLD,
        false,
        Some(listener_c),
        dir_c,
    )?;
    let mut planes = vec![plane_b, plane_c];

    // Wait across > 20 ticks (well beyond election_max_ticks = 12 * 25ms = 300ms).
    std::thread::sleep(std::time::Duration::from_millis(650));
    let unseeded_health = cluster_health(&planes)?;
    assert_eq!(
        agreed_leader(&unseeded_health),
        None,
        "unseeded followers B & C must NOT form a leader before bootstrap seed arrives: {unseeded_health:?}"
    );
    for c in &unseeded_health {
        assert_eq!(
            at(c, "/term"),
            0,
            "unseeded follower must stay at term 0 before bootstrap seed arrives: {c}"
        );
    }
    let (status, refused_claim) = http_post(
        &planes.first().ok_or("plane b missing")?.address,
        "/v1/claims",
        &scoped_claim_body(SCOPE_REPO, "crates/kiln-fleet", "premature-caller"),
    )?;
    assert_eq!(
        status, 503,
        "unseeded follower must refuse writes: {refused_claim}"
    );

    // 3. Now start Node A with pre-existing claims + `--cluster-bootstrap`!
    let plane_a = spawn_plane_in_dir(
        "seed-a",
        *addresses.first().ok_or("addr a missing")?,
        peers_for(0),
        DEFAULT_SNAPSHOT_THRESHOLD,
        true,
        Some(listener_a),
        dir_a,
    )?;
    planes.insert(0, plane_a);

    // Node A must win leadership, capture genesis snapshot, and seed B & C!
    let mut health = Vec::new();
    wait_for(
        "bootstrap seed A elected and followers B & C seeded",
        || {
            health = cluster_health(&planes).unwrap_or_default();
            agreed_leader(&health) == Some(0)
                && health.get(1).is_some_and(|c| {
                    at(c, "/snapshots_installed")
                        .as_u64()
                        .is_some_and(|n| n >= 1)
                })
                && health.get(2).is_some_and(|c| {
                    at(c, "/snapshots_installed")
                        .as_u64()
                        .is_some_and(|n| n >= 1)
                })
        },
    )?;

    // Followers B and C must now hold Node A's pre-existing claim!
    for idx in [0usize, 1, 2] {
        let plane = planes.get(idx).ok_or("plane missing")?;
        assert_eq!(
            claims_of(plane, "pre-existing-holder")?.len(),
            1,
            "node {} must hold bootstrap seed's pre-existing claim",
            plane.node_id
        );
    }

    // Kill bootstrap Node A; B or C must become leader and ENFORCE A's pre-existing claim!
    stop_plane(planes.remove(0))?;
    let mut survivor_health = Vec::new();
    wait_for("seeded follower becomes leader after A stops", || {
        survivor_health = cluster_health(&planes).unwrap_or_default();
        agreed_leader(&survivor_health).is_some()
    })?;
    let new_leader_idx = agreed_leader(&survivor_health).ok_or("no survivor leader")?;
    let new_leader = planes
        .get(new_leader_idx)
        .ok_or("survivor leader missing")?;
    let (status, conflict) = http_post(
        &new_leader.address,
        "/v1/claims",
        &scoped_claim_body(SCOPE_REPO, "crates/kiln-fleet", "challenger-after-cutover"),
    )?;
    assert_eq!(
        status, 409,
        "seeded survivor leader must reject overlapping claim with 409: {conflict}"
    );

    for plane in planes {
        stop_plane(plane)?;
    }
    Ok(())
}

#[test]
fn crash_window_sqlite_cursor_prevents_double_apply() -> Result<(), String> {
    let mut planes = start_planes_with_threshold(DEFAULT_SNAPSHOT_THRESHOLD)?;
    let mut health = Vec::new();
    wait_for("cluster leader ready", || {
        health = cluster_health(&planes).unwrap_or_default();
        agreed_leader(&health).is_some()
    })?;
    let leader_idx = agreed_leader(&health).ok_or("no leader")?;
    let follower_idx = (0..planes.len())
        .find(|idx| *idx != leader_idx)
        .ok_or("no follower")?;
    let leader = planes.get(leader_idx).ok_or("leader missing")?;

    let (status, created) = http_post(
        &leader.address,
        "/v1/claims",
        &scoped_claim_body("onix/kiln", "crates/cursor-test", "cursor-holder"),
    )?;
    assert_eq!(status, 201, "{created}");

    wait_for(
        "all 3 planes apply commit and advance SQLite cursor",
        || {
            cluster_health(&planes).is_ok_and(|all| {
                all.iter()
                    .all(|c| at(c, "/applied_commits") == 1 && at(c, "/apply_halted").is_null())
            })
        },
    )?;

    // Verify SQLite cursor was persisted on the follower before stopping it.
    let follower_plane = planes.get(follower_idx).ok_or("follower missing")?;
    let (cursor_idx, cursor_tok) = follower_plane.service.store.read_raft_applied_cursor()?;
    assert!(
        cursor_idx >= 2 && cursor_tok > 0,
        "SQLite raft_applied_cursor must advance on apply: ({cursor_idx}, {cursor_tok})"
    );

    // Stop follower and simulate a crash AFTER SQLite apply+cursor write and
    // BEFORE Redb updated `last_applied` (rewind `last_applied` in raft.redb to 0).
    let stopped = stop_plane_keep_dir(planes.remove(follower_idx))?;
    {
        let raft_dir = stopped.dir.path().join("raft-state");
        let store = molten_raft_runtime::RedbRaftStore::open(&raft_dir).map_err(dbg)?;
        let loaded = store.load().map_err(dbg)?;
        let mut hard = loaded.hard_state.ok_or("missing persisted hard state")?;
        hard.last_applied = 0;
        store.save_hard_state(&hard).map_err(dbg)?;
    }

    // Restart the follower: recovery MUST reconcile from SQLite's raft_applied_cursor
    // without double-applying the already-applied entry!
    let restarted = spawn_plane_in_dir(
        &stopped.node_id,
        stopped.peer_addr,
        stopped.peers,
        stopped.snapshot_threshold,
        false,
        None,
        stopped.dir,
    )?;
    let restarted_health = http_get_json(&restarted.address, "/v1/health")?.1;
    // applied_commits must remain 1 (NOT incremented to 2 by a double-apply during replay).
    assert_eq!(
        at(&restarted_health, "/control_plane/cluster/applied_commits"),
        1,
        "SQLite cursor must prevent double-apply during crash recovery: {restarted_health}"
    );
    assert!(
        at(&restarted_health, "/control_plane/cluster/apply_halted").is_null(),
        "{restarted_health}"
    );
    assert_eq!(claims_of(&restarted, "cursor-holder")?.len(), 1);
    planes.insert(follower_idx, restarted);

    for plane in planes {
        stop_plane(plane)?;
    }
    Ok(())
}

#[test]
fn admin_bearer_token_from_non_operator_peer_cannot_escalate_in_cluster_mode() -> Result<(), String>
{
    let planes = start_planes_with_threshold(DEFAULT_SNAPSHOT_THRESHOLD)?;
    let mut health = Vec::new();
    wait_for("cluster leader ready", || {
        health = cluster_health(&planes).unwrap_or_default();
        agreed_leader(&health).is_some()
    })?;
    let leader_idx = agreed_leader(&health).ok_or("no leader")?;
    let leader = planes.get(leader_idx).ok_or("leader missing")?;

    // Acquire a claim held by `claim-owner-host` (operator `desktop` in config).
    let owner_principal = kiln_fleet_core::multi_user::PrincipalIdentity {
        machine: "claim-owner-host".to_owned(),
        user_login: None,
        token_id: None,
        role: kiln_fleet_core::tokens::TokenRole::ReadOnly,
        allowed_repos: Vec::new(),
    };
    let acquire_req = crate::http::Request {
        method: "POST".to_owned(),
        path: "/v1/claims".to_owned(),
        query: None,
        headers: Vec::new(),
        authorization: None,
        if_none_match: None,
        body: scoped_claim_body("onix/kiln", "crates/auth-parity", "owner-session")
            .to_string()
            .into_bytes(),
    };
    let created = leader
        .service
        .route_with_principal(&owner_principal, &acquire_req, 1_000_000);
    assert_eq!(created.status, 201, "owner acquire: {}", created.body);
    let claim_id = at(&created.body, "/claim/identity")
        .as_str()
        .ok_or("claim identity missing")?
        .to_owned();

    // An Admin bearer token presented from a NON-operator machine (`worker-host`)
    // must NOT be promoted to `is_operator = true` during Raft apply (exact
    // single-node parity: holder_check checks `config.is_operator(machine)`).
    let non_op_admin_token = kiln_fleet_core::multi_user::PrincipalIdentity {
        machine: "worker-host".to_owned(),
        user_login: Some("ci-bot".to_owned()),
        token_id: Some("tok_admin_1".to_owned()),
        role: kiln_fleet_core::tokens::TokenRole::Admin,
        allowed_repos: vec!["*".to_owned()],
    };
    let release_req = crate::http::Request {
        method: "POST".to_owned(),
        path: format!("/v1/claims/{claim_id}/release"),
        query: None,
        headers: Vec::new(),
        authorization: None,
        if_none_match: None,
        body: serde_json::json!({ "fence": 1, "note": "unauthorized release attempt" })
            .to_string()
            .into_bytes(),
    };
    let refused = leader
        .service
        .route_with_principal(&non_op_admin_token, &release_req, 1_001_000);
    assert_eq!(
        refused.status, 403,
        "admin bearer token from non-operator peer must not bypass holder_check in cluster mode: {}",
        refused.body
    );

    // An actual configured operator machine (`britton-desktop`) succeeds and replicates.
    let operator_principal = kiln_fleet_core::multi_user::PrincipalIdentity {
        machine: "britton-desktop".to_owned(),
        user_login: None,
        token_id: None,
        role: kiln_fleet_core::tokens::TokenRole::Admin,
        allowed_repos: vec!["*".to_owned()],
    };
    let released =
        leader
            .service
            .route_with_principal(&operator_principal, &release_req, 1_002_000);
    assert_eq!(
        released.status, 200,
        "configured operator machine must succeed releasing claim: {}",
        released.body
    );

    for plane in planes {
        stop_plane(plane)?;
    }
    Ok(())
}

#[test]
fn stale_sqlite_cursor_at_genesis_refused_without_bootstrap_and_reset_with_bootstrap()
-> Result<(), String> {
    let dir_stale = tempfile::tempdir().map_err(dbg)?;
    let svc_seed = test_service(dir_stale.path())?;
    // Pre-populate a stale high Raft apply cursor with empty `raft-state`.
    svc_seed.store.write_raft_applied_cursor(500, 100)?;
    assert_eq!(svc_seed.store.read_raft_applied_cursor()?, (500, 100));

    let listener_a = TcpListener::bind("127.0.0.1:0").map_err(dbg)?;
    let listener_b = TcpListener::bind("127.0.0.1:0").map_err(dbg)?;
    let listener_c = TcpListener::bind("127.0.0.1:0").map_err(dbg)?;
    let addr_a = listener_a.local_addr().map_err(dbg)?;
    let addr_b = listener_b.local_addr().map_err(dbg)?;
    let addr_c = listener_c.local_addr().map_err(dbg)?;
    let peers_a = BTreeMap::from([
        ("stale-b".to_owned(), addr_b),
        ("stale-c".to_owned(), addr_c),
    ]);

    // 1. Without `--cluster-bootstrap`, a non-zero SQLite cursor at genesis MUST fail fast.
    let settings = ClusterSettings::new(
        "stale-a",
        addr_a,
        peers_a.clone(),
        ClusterKey::derive(SECRET).map_err(dbg)?,
    )
    .with_state_dir(dir_stale.path().join("raft-state"))
    .with_bootstrap(false)
    .with_listener(listener_a.try_clone().map_err(dbg)?);
    let start_err = super::cluster::ClusterCoordinator::start_with_snapshotter(
        settings,
        svc_seed.replica_applier(),
        svc_seed.replica_snapshotter(),
    );
    assert!(
        start_err.is_err(),
        "starting non-bootstrap node with stale SQLite cursor (500, 100) at genesis must fail"
    );

    // 2. With `--cluster-bootstrap`, genesis resets the stale SQLite cursor to (0, 0)
    // so new commits at low log indices apply cleanly instead of silently no-oping!
    let dir_b = tempfile::tempdir().map_err(dbg)?;
    let dir_c = tempfile::tempdir().map_err(dbg)?;
    let peers_b = BTreeMap::from([
        ("stale-a".to_owned(), addr_a),
        ("stale-c".to_owned(), addr_c),
    ]);
    let peers_c = BTreeMap::from([
        ("stale-a".to_owned(), addr_a),
        ("stale-b".to_owned(), addr_b),
    ]);
    let plane_a = spawn_plane_in_dir(
        "stale-a",
        addr_a,
        peers_a,
        DEFAULT_SNAPSHOT_THRESHOLD,
        true,
        Some(listener_a),
        dir_stale,
    )?;
    let plane_b = spawn_plane_in_dir(
        "stale-b",
        addr_b,
        peers_b,
        DEFAULT_SNAPSHOT_THRESHOLD,
        false,
        Some(listener_b),
        dir_b,
    )?;
    let plane_c = spawn_plane_in_dir(
        "stale-c",
        addr_c,
        peers_c,
        DEFAULT_SNAPSHOT_THRESHOLD,
        false,
        Some(listener_c),
        dir_c,
    )?;
    let planes = vec![plane_a, plane_b, plane_c];
    let mut health = Vec::new();
    wait_for(
        "bootstrapped cluster elects leader after cursor reset",
        || {
            health = cluster_health(&planes).unwrap_or_default();
            agreed_leader(&health) == Some(0)
                && health
                    .get(1)
                    .is_some_and(|c| at(c, "/snapshots_installed").as_u64().unwrap_or(0) >= 1)
        },
    )?;

    let leader = planes.first().ok_or("leader missing")?;
    let (status, created) = http_post(
        &leader.address,
        "/v1/claims",
        &scoped_claim_body("onix/kiln", "crates/post-reset", "post-reset-holder"),
    )?;
    assert_eq!(
        status, 201,
        "commit at low log index after bootstrap cursor reset must apply (not silently already_applied): {created}"
    );
    assert_eq!(claims_of(leader, "post-reset-holder")?.len(), 1);

    for plane in planes {
        stop_plane(plane)?;
    }
    Ok(())
}

#[test]
fn two_phase_crash_intent_cursor_reconciles_unfinalized_sqlite_commit() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(dbg)?;
    let svc = test_service(dir.path())?;
    let store = &svc.store;

    // Record apply intent for entry (7, 42) BEFORE mutating SQLite.
    store.begin_raft_apply_cursor(7, 42)?;
    // If process crashed BEFORE SQLite mutation, state signature matches -> cursor stays (0, 0).
    assert_eq!(
        store.read_raft_applied_cursor()?,
        (0, 0),
        "crash before SQLite commit must leave cursor at (0, 0) so recovery replays entry 7"
    );

    // Now simulate SQLite mutation committing, followed by crash BEFORE write_raft_applied_cursor.
    let mut coordinator = store.open_coordinator()?;
    let scope = kiln_fleet_core::parse_scope_text("onix/kiln crates/crash-intent")
        .map_err(|err| err.message)?;
    let _ = coordinator.fleet_claim(
        kiln_fleet_core::ClaimCommand::Acquire {
            scope,
            holder: kiln_fleet_core::FleetAgent {
                tool: "codex".to_owned(),
                host: "desktop".to_owned(),
                session: "crash-intent-session".to_owned(),
            },
            purpose: "verify crash intent reconciliation".to_owned(),
            lease_ms: 600_000,
            attempt: None,
        },
        1_000_000,
        "desktop",
        &[],
    )?;
    drop(coordinator);

    // Recovery reads the cursor: state signature diverged from pending_state_sig,
    // so the committed mutation is recognized and promoted to (7, 42)!
    assert_eq!(
        store.read_raft_applied_cursor()?,
        (7, 42),
        "crash after SQLite commit and before cursor finalize must promote pending cursor (7, 42)"
    );
    Ok(())
}

fn start_planes_configured(
    with_peer_api_urls: bool,
    authority_operator: Option<&str>,
) -> Result<Vec<PlaneNode>, String> {
    let raft_listeners = NODES
        .iter()
        .map(|_| TcpListener::bind("127.0.0.1:0"))
        .collect::<Result<Vec<_>, _>>()
        .map_err(dbg)?;
    let peer_addresses: Vec<SocketAddr> = raft_listeners
        .iter()
        .map(TcpListener::local_addr)
        .collect::<Result<_, _>>()
        .map_err(dbg)?;
    let api_addresses: Vec<SocketAddr> = if with_peer_api_urls {
        let reservations = NODES
            .iter()
            .map(|_| TcpListener::bind("127.0.0.1:0"))
            .collect::<Result<Vec<_>, _>>()
            .map_err(dbg)?;
        reservations
            .iter()
            .map(TcpListener::local_addr)
            .collect::<Result<_, _>>()
            .map_err(dbg)?
    } else {
        vec![SocketAddr::from(([127, 0, 0, 1], 0)); NODES.len()]
    };
    let peer_api_urls: BTreeMap<String, String> = if with_peer_api_urls {
        NODES
            .iter()
            .zip(&api_addresses)
            .map(|(node, addr)| ((*node).to_owned(), format!("http://{addr}")))
            .collect()
    } else {
        BTreeMap::new()
    };

    let mut planes = Vec::new();
    for (index, listener) in raft_listeners.into_iter().enumerate() {
        let node_id = *NODES.get(index).ok_or("node id missing")?;
        let listen = *peer_addresses.get(index).ok_or("address missing")?;
        let api_addr = *api_addresses.get(index).ok_or("api address missing")?;
        let peers: BTreeMap<String, SocketAddr> = NODES
            .iter()
            .zip(&peer_addresses)
            .filter(|(peer, _)| **peer != node_id)
            .map(|(peer, address)| ((*peer).to_owned(), *address))
            .collect();
        let dir = tempfile::tempdir().map_err(dbg)?;
        let settings = ClusterSettings::new(
            node_id,
            listen,
            peers.clone(),
            ClusterKey::derive(SECRET).map_err(dbg)?,
        )
        .with_peer_api_urls(peer_api_urls.clone())
        .with_state_dir(dir.path().join("raft-state"))
        .with_snapshot_threshold_entries(DEFAULT_SNAPSHOT_THRESHOLD)
        .with_bootstrap(index == 0)
        .with_listener(listener);
        let service = test_service_with_authority(dir.path(), authority_operator)?;
        let (shutdown, shutdown_rx) = tokio::sync::watch::channel(false);
        let plan = UnifiedPlan {
            service: Arc::clone(&service),
            addresses: vec![api_addr],
            limits: limits(),
            has_wal: true,
            cluster: Some(settings),
        };
        let supervisor = std::thread::spawn(move || run_with_shutdown(plan, shutdown_rx));
        wait_for("plane readiness", || {
            service
                .control_plane_snapshot()
                .is_some_and(|snapshot| at(&snapshot, "/ready") == true)
        })?;
        let snapshot = service
            .control_plane_snapshot()
            .ok_or("control plane status missing")?;
        let address = at(&snapshot, "/bound/0")
            .as_str()
            .ok_or("bound address missing")?
            .to_owned();
        planes.push(PlaneNode {
            node_id: node_id.to_owned(),
            peer_addr: listen,
            peers,
            snapshot_threshold: DEFAULT_SNAPSHOT_THRESHOLD,
            service,
            shutdown,
            supervisor,
            address,
            dir,
        });
    }
    Ok(planes)
}

#[test]
fn follower_forwards_claims_and_machine_status_transparently_to_leader() -> Result<(), String> {
    let planes = start_planes_configured(true, Some("britton-desktop"))?;
    let (leader_idx, _health) = wait_for_ready_leader(&planes)?;
    let follower_idx = (0..planes.len())
        .find(|idx| *idx != leader_idx)
        .ok_or("no follower")?;
    let leader = planes.get(leader_idx).ok_or("leader missing")?;
    let follower = planes.get(follower_idx).ok_or("follower missing")?;

    // 1. POST /v1/claims sent to FOLLOWER succeeds (201) via transparent forwarding to leader.
    let (status, created) = http_post(
        &follower.address,
        "/v1/claims",
        &scoped_claim_body("onix/kiln", "crates/forward-e2e", "forward-session"),
    )?;
    assert_eq!(status, 201, "forwarded claim acquire: {created}");
    assert_eq!(
        at(&created, "/cluster_commit/leader_node"),
        leader.node_id,
        "claim must commit on leader: {created}"
    );
    let claim_id = at(&created, "/claim/identity")
        .as_str()
        .ok_or("claim identity missing")?
        .to_owned();
    let fence = at(&created, "/claim/fence")
        .as_u64()
        .ok_or("claim fence missing")?;

    wait_for("forwarded claim replicates to all 3 voters", || {
        planes
            .iter()
            .all(|plane| claims_of(plane, "forward-session").is_ok_and(|list| list.len() == 1))
    })?;

    // 2. POST /v1/claims/{id}/renew sent to FOLLOWER succeeds (200).
    let (renew_status, renewed) = http_post(
        &follower.address,
        &format!("/v1/claims/{claim_id}/renew"),
        &serde_json::json!({ "fence": fence, "lease_minutes": 10 }),
    )?;
    assert_eq!(renew_status, 200, "forwarded claim renew: {renewed}");

    // 3. POST /v1/claims/{id}/release sent to FOLLOWER succeeds (200) and replicates.
    let (release_status, released) = http_post(
        &follower.address,
        &format!("/v1/claims/{claim_id}/release"),
        &serde_json::json!({ "fence": fence, "note": "released via follower" }),
    )?;
    assert_eq!(release_status, 200, "forwarded claim release: {released}");
    wait_for("forwarded release replicates to all 3 voters", || {
        planes
            .iter()
            .all(|plane| claims_of(plane, "forward-session").is_ok_and(|list| list.is_empty()))
    })?;

    // 4. POST /v1/machines/{name}/status sent to FOLLOWER succeeds (200) and replicates.
    let status_body = serde_json::json!({
        "observed_rev": "abc123def456",
        "observed_generation": 9,
        "system_path": "/nix/store/fake-system-9",
        "conditions": [],
    });
    let (machine_status_code, machine_resp) = http_post(
        &follower.address,
        "/v1/machines/britton-desktop/status",
        &status_body,
    )?;
    assert_eq!(
        machine_status_code, 200,
        "forwarded machine status: {machine_resp}"
    );
    assert_eq!(
        at(&machine_resp, "/report/status/observed_rev"),
        "abc123def456"
    );
    wait_for(
        "forwarded machine status replicates to all 3 voters",
        || {
            planes.iter().all(|plane| {
                http_get_json(&plane.address, "/v1/machines/drift")
                    .ok()
                    .is_some_and(|(code, doc)| {
                        code == 200
                            && at(&doc, "/machines/britton-desktop/status/observed_rev")
                                == "abc123def456"
                    })
            })
        },
    )?;

    for plane in planes {
        stop_plane(plane)?;
    }
    Ok(())
}

#[test]
fn non_operator_forwarded_through_follower_cannot_escalate_on_leader() -> Result<(), String> {
    let planes = start_planes_configured(true, Some("britton-desktop"))?;
    let (leader_idx, _health) = wait_for_ready_leader(&planes)?;
    let follower_idx = (0..planes.len())
        .find(|idx| *idx != leader_idx)
        .ok_or("no follower")?;
    let follower = planes.get(follower_idx).ok_or("follower missing")?;

    // First prove that `worker-host` CAN reach the leader via follower forwarding
    // for a non-operator action on its own machine (`POST /v1/machines/worker-host/status`).
    let own_status_req = crate::http::Request {
        method: "POST".to_owned(),
        path: "/v1/machines/worker-host/status".to_owned(),
        query: None,
        body: serde_json::json!({
            "observed_rev": "worker-rev-1",
            "observed_generation": 1,
            "system_path": "/nix/store/worker-1",
            "conditions": [],
        })
        .to_string()
        .into_bytes(),
        headers: vec![("content-type".to_owned(), "application/json".to_owned())],
        authorization: None,
        if_none_match: None,
    };
    let own_resp =
        follower
            .service
            .route("worker-host", &own_status_req, (follower.service.clock)());
    assert_eq!(
        own_resp.status, 200,
        "worker-host reporting own status via follower must succeed: {}",
        own_resp.body
    );

    // Now `worker-host` (non-operator) attempts an operator-only mutation (reporting
    // status for ANOTHER host `aspen1`) via the follower. Even though the follower
    // connects to the leader over loopback `127.0.0.1` (which would otherwise map to
    // operator `britton-desktop`), the leader MUST authenticate the forwarded
    // `worker-host` identity and reject with 403!
    let foreign_status_req = crate::http::Request {
        method: "POST".to_owned(),
        path: "/v1/machines/aspen1/status".to_owned(),
        query: None,
        body: serde_json::json!({
            "observed_rev": "escalated-rev",
            "observed_generation": 99,
            "system_path": "/nix/store/escalated",
            "conditions": [],
        })
        .to_string()
        .into_bytes(),
        headers: vec![("content-type".to_owned(), "application/json".to_owned())],
        authorization: None,
        if_none_match: None,
    };
    let denied = follower.service.route(
        "worker-host",
        &foreign_status_req,
        (follower.service.clock)(),
    );
    assert_eq!(
        denied.status, 403,
        "non-operator forwarded through follower must be rejected by leader: {}",
        denied.body
    );

    // Also acquire a claim as `britton-desktop`, then verify `worker-host` forwarded
    // through the follower cannot release it (must get 403, not escalated to operator).
    let (created_code, created) = http_post(
        &follower.address,
        "/v1/claims",
        &scoped_claim_body("onix/kiln", "crates/no-escalate", "op-session"),
    )?;
    assert_eq!(created_code, 201, "{created}");
    let claim_id = at(&created, "/claim/identity")
        .as_str()
        .ok_or("claim identity missing")?
        .to_owned();
    let release_req = crate::http::Request {
        method: "POST".to_owned(),
        path: format!("/v1/claims/{claim_id}/release"),
        query: None,
        body: serde_json::json!({ "fence": 1, "note": "unauthorized forwarded release" })
            .to_string()
            .into_bytes(),
        headers: vec![("content-type".to_owned(), "application/json".to_owned())],
        authorization: None,
        if_none_match: None,
    };
    let denied_release =
        follower
            .service
            .route("worker-host", &release_req, (follower.service.clock)());
    assert_eq!(
        denied_release.status, 403,
        "non-operator forwarded claim release must be rejected by leader: {}",
        denied_release.body
    );

    for plane in planes {
        stop_plane(plane)?;
    }
    Ok(())
}

#[test]
fn spoofed_forward_headers_rejected_by_leader_even_from_operator_ip() -> Result<(), String> {
    let planes = start_planes_configured(true, Some("britton-desktop"))?;
    let (leader_idx, _health) = wait_for_ready_leader(&planes)?;
    let follower_idx = (0..planes.len())
        .find(|idx| *idx != leader_idx)
        .ok_or("no follower")?;
    let leader = planes.get(leader_idx).ok_or("leader missing")?;
    let follower = planes.get(follower_idx).ok_or("follower missing")?;

    let body = scoped_claim_body("onix/kiln", "crates/spoofed", "spoof-session");
    let now = (leader.service.clock)();
    let ts_now = now.to_string();
    let key = ClusterKey::derive(SECRET).map_err(dbg)?;

    // 1. Forged MAC sent directly to leader from loopback (operator IP).
    let (code_bad_mac, resp_bad_mac) = http_post_with_headers(
        &leader.address,
        "/v1/claims",
        &[
            ("X-Kiln-Cluster-Forward-Hop", "1"),
            ("X-Kiln-Cluster-Forward-Node", &follower.node_id),
            ("X-Kiln-Cluster-Forward-Ts", &ts_now),
            (
                "X-Kiln-Cluster-Forward-Nonce",
                "11111111111111111111111111111111",
            ),
            ("X-Kiln-Cluster-Forward-Peer", "britton-desktop"),
            (
                "X-Kiln-Cluster-Forward-Mac",
                "0000000000000000000000000000000000000000000000000000000000000000",
            ),
        ],
        &body,
    )?;
    assert_eq!(code_bad_mac, 403, "{resp_bad_mac}");
    assert_eq!(at(&resp_bad_mac, "/code"), "fleet_cluster_forward_auth");

    // 2. Partial forward header (must fail closed, NEVER fall back to loopback operator!).
    let (code_partial, resp_partial) = http_post_with_headers(
        &leader.address,
        "/v1/claims",
        &[("X-Kiln-Cluster-Forward-Peer", "britton-desktop")],
        &body,
    )?;
    assert_eq!(code_partial, 403, "{resp_partial}");
    assert_eq!(at(&resp_partial, "/code"), "fleet_cluster_forward_auth");

    // 3. Self-signed request claiming `node == leader.node_id` (must fail closed!).
    let payload_bytes = body.to_string().into_bytes();
    let self_nonce = "22222222222222222222222222222222";
    let self_mac = super::cluster::forward::compute_forward_mac(
        &key,
        &super::cluster::forward::ForwardMacInput {
            forwarding_node_id: &leader.node_id,
            target_node_id: &leader.node_id,
            ts_ms: now,
            hop: "1",
            nonce: self_nonce,
            peer_machine: "britton-desktop",
            peer_user_login: None,
            method: "POST",
            path: "/v1/claims",
            query: None,
            body: &payload_bytes,
            authorization: None,
            content_type: Some("application/json"),
        },
    )
    .to_hex()
    .to_string();
    let (code_self, resp_self) = http_post_with_headers(
        &leader.address,
        "/v1/claims",
        &[
            ("X-Kiln-Cluster-Forward-Hop", "1"),
            ("X-Kiln-Cluster-Forward-Node", &leader.node_id),
            ("X-Kiln-Cluster-Forward-Ts", &ts_now),
            ("X-Kiln-Cluster-Forward-Nonce", self_nonce),
            ("X-Kiln-Cluster-Forward-Peer", "britton-desktop"),
            ("X-Kiln-Cluster-Forward-Mac", &self_mac),
        ],
        &body,
    )?;
    assert_eq!(code_self, 403, "{resp_self}");
    assert_eq!(at(&resp_self, "/code"), "fleet_cluster_forward_auth");

    // 4. Stale timestamp (>30s old) even with valid cluster MAC.
    let stale_ts = now.saturating_sub(60_000);
    let stale_ts_str = stale_ts.to_string();
    let stale_nonce = "33333333333333333333333333333333";
    let stale_mac = super::cluster::forward::compute_forward_mac(
        &key,
        &super::cluster::forward::ForwardMacInput {
            forwarding_node_id: &follower.node_id,
            target_node_id: &leader.node_id,
            ts_ms: stale_ts,
            hop: "1",
            nonce: stale_nonce,
            peer_machine: "britton-desktop",
            peer_user_login: None,
            method: "POST",
            path: "/v1/claims",
            query: None,
            body: &payload_bytes,
            authorization: None,
            content_type: Some("application/json"),
        },
    )
    .to_hex()
    .to_string();
    let (code_stale, resp_stale) = http_post_with_headers(
        &leader.address,
        "/v1/claims",
        &[
            ("X-Kiln-Cluster-Forward-Hop", "1"),
            ("X-Kiln-Cluster-Forward-Node", &follower.node_id),
            ("X-Kiln-Cluster-Forward-Ts", &stale_ts_str),
            ("X-Kiln-Cluster-Forward-Nonce", stale_nonce),
            ("X-Kiln-Cluster-Forward-Peer", "britton-desktop"),
            ("X-Kiln-Cluster-Forward-Mac", &stale_mac),
        ],
        &body,
    )?;
    assert_eq!(code_stale, 403, "{resp_stale}");
    assert_eq!(at(&resp_stale, "/code"), "fleet_cluster_forward_auth");

    // 5. Stripping `Authorization` from a validly signed forwarded request fails MAC.
    let auth_strip_nonce = "44444444444444444444444444444444";
    let auth_strip_mac = super::cluster::forward::compute_forward_mac(
        &key,
        &super::cluster::forward::ForwardMacInput {
            forwarding_node_id: &follower.node_id,
            target_node_id: &leader.node_id,
            ts_ms: now,
            hop: "1",
            nonce: auth_strip_nonce,
            peer_machine: "britton-desktop",
            peer_user_login: None,
            method: "POST",
            path: "/v1/claims",
            query: None,
            body: &payload_bytes,
            authorization: Some("Bearer kft_stripped_token"),
            content_type: Some("application/json"),
        },
    )
    .to_hex()
    .to_string();
    let (code_auth_strip, resp_auth_strip) = http_post_with_headers(
        &leader.address,
        "/v1/claims",
        &[
            ("X-Kiln-Cluster-Forward-Hop", "1"),
            ("X-Kiln-Cluster-Forward-Node", &follower.node_id),
            ("X-Kiln-Cluster-Forward-Ts", &ts_now),
            ("X-Kiln-Cluster-Forward-Nonce", auth_strip_nonce),
            ("X-Kiln-Cluster-Forward-Peer", "britton-desktop"),
            ("X-Kiln-Cluster-Forward-Mac", &auth_strip_mac),
        ],
        &body,
    )?;
    assert_eq!(
        code_auth_strip, 403,
        "stripping Authorization must invalidate forward MAC: {resp_auth_strip}"
    );
    assert_eq!(at(&resp_auth_strip, "/code"), "fleet_cluster_forward_auth");

    // 6. Cross-target replay: MAC signed for a different target voter (`follower.node_id`)
    // sent directly to `leader.address` must fail MAC verification.
    let other_follower_id = planes
        .iter()
        .find(|p| p.node_id != leader.node_id && p.node_id != follower.node_id)
        .ok_or("second follower missing")?
        .node_id
        .clone();
    let cross_target_nonce = "55555555555555555555555555555555";
    let cross_target_mac = super::cluster::forward::compute_forward_mac(
        &key,
        &super::cluster::forward::ForwardMacInput {
            forwarding_node_id: &follower.node_id,
            target_node_id: &other_follower_id,
            ts_ms: now,
            hop: "1",
            nonce: cross_target_nonce,
            peer_machine: "britton-desktop",
            peer_user_login: None,
            method: "POST",
            path: "/v1/claims",
            query: None,
            body: &payload_bytes,
            authorization: None,
            content_type: Some("application/json"),
        },
    )
    .to_hex()
    .to_string();
    let (code_cross_target, resp_cross_target) = http_post_with_headers(
        &leader.address,
        "/v1/claims",
        &[
            ("X-Kiln-Cluster-Forward-Hop", "1"),
            ("X-Kiln-Cluster-Forward-Node", &follower.node_id),
            ("X-Kiln-Cluster-Forward-Ts", &ts_now),
            ("X-Kiln-Cluster-Forward-Nonce", cross_target_nonce),
            ("X-Kiln-Cluster-Forward-Peer", "britton-desktop"),
            ("X-Kiln-Cluster-Forward-Mac", &cross_target_mac),
        ],
        &body,
    )?;
    assert_eq!(
        code_cross_target, 403,
        "cross-target replay must fail forward MAC: {resp_cross_target}"
    );
    assert_eq!(
        at(&resp_cross_target, "/code"),
        "fleet_cluster_forward_auth"
    );

    // Confirm zero spoofed claims were created so far.
    assert!(claims_of(leader, "spoof-session")?.is_empty());

    // 7. Nonce replay protection: a validly signed forwarded request succeeds once (201),
    // and replaying the exact same request (same nonce) is rejected with 403.
    let replay_body = scoped_claim_body("onix/kiln", "crates/replay-once", "replay-session");
    let replay_bytes = replay_body.to_string().into_bytes();
    let replay_nonce = "66666666666666666666666666666666";
    let replay_mac = super::cluster::forward::compute_forward_mac(
        &key,
        &super::cluster::forward::ForwardMacInput {
            forwarding_node_id: &follower.node_id,
            target_node_id: &leader.node_id,
            ts_ms: now,
            hop: "1",
            nonce: replay_nonce,
            peer_machine: "britton-desktop",
            peer_user_login: None,
            method: "POST",
            path: "/v1/claims",
            query: None,
            body: &replay_bytes,
            authorization: None,
            content_type: Some("application/json"),
        },
    )
    .to_hex()
    .to_string();
    let replay_headers = [
        ("X-Kiln-Cluster-Forward-Hop", "1"),
        ("X-Kiln-Cluster-Forward-Node", follower.node_id.as_str()),
        ("X-Kiln-Cluster-Forward-Ts", ts_now.as_str()),
        ("X-Kiln-Cluster-Forward-Nonce", replay_nonce),
        ("X-Kiln-Cluster-Forward-Peer", "britton-desktop"),
        ("X-Kiln-Cluster-Forward-Mac", replay_mac.as_str()),
    ];
    let (code_first, resp_first) =
        http_post_with_headers(&leader.address, "/v1/claims", &replay_headers, &replay_body)?;
    assert_eq!(
        code_first, 201,
        "first validly signed forwarded request must succeed: {resp_first}"
    );
    let (code_replay, resp_replay) =
        http_post_with_headers(&leader.address, "/v1/claims", &replay_headers, &replay_body)?;
    assert_eq!(
        code_replay, 403,
        "replaying exact same forward nonce must be rejected: {resp_replay}"
    );
    assert_eq!(at(&resp_replay, "/code"), "fleet_cluster_forward_auth");

    for plane in planes {
        stop_plane(plane)?;
    }
    Ok(())
}

#[test]
fn already_forwarded_request_at_follower_returns_503_without_looping() -> Result<(), String> {
    let planes = start_planes_configured(true, Some("britton-desktop"))?;
    let (leader_idx, _health) = wait_for_ready_leader(&planes)?;
    let followers: Vec<&PlaneNode> = planes
        .iter()
        .enumerate()
        .filter(|(idx, _)| *idx != leader_idx)
        .map(|(_, plane)| plane)
        .collect();
    let follower_a = *followers.first().ok_or("follower A missing")?;
    let follower_b = *followers.get(1).ok_or("follower B missing")?;

    let body = scoped_claim_body("onix/kiln", "crates/hop-guard", "hop-session");
    let payload_bytes = body.to_string().into_bytes();
    let now = (follower_a.service.clock)();
    let ts_str = now.to_string();
    let key = ClusterKey::derive(SECRET).map_err(dbg)?;
    let hop_nonce = "77777777777777777777777777777777";
    let mac = super::cluster::forward::compute_forward_mac(
        &key,
        &super::cluster::forward::ForwardMacInput {
            forwarding_node_id: &follower_b.node_id,
            target_node_id: &follower_a.node_id,
            ts_ms: now,
            hop: "1",
            nonce: hop_nonce,
            peer_machine: "britton-desktop",
            peer_user_login: None,
            method: "POST",
            path: "/v1/claims",
            query: None,
            body: &payload_bytes,
            authorization: None,
            content_type: Some("application/json"),
        },
    )
    .to_hex()
    .to_string();

    // A legitimately signed hop-1 request arriving at a follower (e.g. during leadership
    // churn) MUST NOT forward a second time — it must return 503 fleet_cluster_not_leader.
    let (status, resp) = http_post_with_headers(
        &follower_a.address,
        "/v1/claims",
        &[
            ("X-Kiln-Cluster-Forward-Hop", "1"),
            ("X-Kiln-Cluster-Forward-Node", &follower_b.node_id),
            ("X-Kiln-Cluster-Forward-Ts", &ts_str),
            ("X-Kiln-Cluster-Forward-Nonce", hop_nonce),
            ("X-Kiln-Cluster-Forward-Peer", "britton-desktop"),
            ("X-Kiln-Cluster-Forward-Mac", &mac),
        ],
        &body,
    )?;
    assert_eq!(
        status, 503,
        "hop-1 request at follower must not forward: {resp}"
    );
    assert_eq!(at(&resp, "/code"), "fleet_cluster_not_leader");
    assert!(claims_of(follower_a, "hop-session")?.is_empty());

    for plane in planes {
        stop_plane(plane)?;
    }
    Ok(())
}

#[test]
fn dispatcher_claim_specific_work_requires_authority_operator_on_voters() -> Result<(), String> {
    // 1. Without `authority_operator`, `InternalDispatchOp::ClaimSpecificWork` fails
    // with `no authority profile selected`.
    let no_auth_planes = start_planes_configured(false, None)?;
    let mut no_auth_health = Vec::new();
    wait_for("no-authority cluster leader agreed", || {
        no_auth_health = cluster_health(&no_auth_planes).unwrap_or_default();
        agreed_leader(&no_auth_health).is_some()
    })?;
    let no_auth_leader_idx = agreed_leader(&no_auth_health).ok_or("no leader")?;
    let no_auth_leader = no_auth_planes
        .get(no_auth_leader_idx)
        .ok_or("no-auth leader missing")?;
    let (no_auth_admit_status, no_auth_admitted) = http_post(
        &no_auth_leader.address,
        "/v1/work/admit",
        &serde_json::json!({
            "repository": "onix/kiln",
            "title": "Unconfigured authority work item",
            "requested_outcome": "Prove ClaimSpecificWork fails without authority_operator",
            "priority": 100,
            "permitted_paths": ["crates/kiln-fleet"],
            "interactive": false,
            "budget_attempts": 2,
        }),
    )?;
    assert_eq!(
        no_auth_admit_status, 201,
        "no-auth work admit: {no_auth_admitted}"
    );
    let no_auth_work_id = kiln_types::ContentId::from_blake3_hex(
        at(&no_auth_admitted, "/work_id")
            .as_str()
            .ok_or("work_id missing in no-auth admit response")?,
    )
    .map_err(|err| err.message)?;
    let missing_auth_op =
        crate::gateway::core::mux::dispatch_op::InternalDispatchOp::ClaimSpecificWork {
            work_identity: no_auth_work_id,
            lease_ms: 60_000,
        };
    let err = no_auth_leader
        .service
        .replicate_dispatch_op::<Option<kiln_impl_core::ImplementationAttempt>>(
            &missing_auth_op,
            (no_auth_leader.service.clock)(),
        )
        .err()
        .ok_or("ClaimSpecificWork must fail when authority_operator is absent")?;
    assert!(
        err.contains("no authority profile selected"),
        "expected 'no authority profile selected', got: {err}"
    );
    for plane in no_auth_planes {
        stop_plane(plane)?;
    }

    // 2. With `authority_operator` configured on all 3 voters, admitting work and
    // claiming it via `InternalDispatchOp::ClaimSpecificWork` succeeds and replicates.
    let auth_planes = start_planes_configured(true, Some("britton-desktop"))?;
    let mut auth_health = Vec::new();
    wait_for("authority cluster leader agreed", || {
        auth_health = cluster_health(&auth_planes).unwrap_or_default();
        agreed_leader(&auth_health).is_some()
    })?;
    let leader_idx = agreed_leader(&auth_health).ok_or("no leader")?;
    let leader = auth_planes.get(leader_idx).ok_or("leader missing")?;

    let (admit_status, admitted) = http_post(
        &leader.address,
        "/v1/work/admit",
        &serde_json::json!({
            "repository": "onix/kiln",
            "title": "Regression test work item",
            "requested_outcome": "Verify ClaimSpecificWork with authority_operator",
            "priority": 100,
            "permitted_paths": ["crates/kiln-fleet"],
            "interactive": false,
            "budget_attempts": 2,
        }),
    )?;
    assert_eq!(admit_status, 201, "work admit: {admitted}");
    let work_id_str = at(&admitted, "/work_id")
        .as_str()
        .ok_or("work_id missing in admit response")?
        .to_owned();
    let work_identity =
        kiln_types::ContentId::from_blake3_hex(&work_id_str).map_err(|e| e.message)?;

    let claim_op = crate::gateway::core::mux::dispatch_op::InternalDispatchOp::ClaimSpecificWork {
        work_identity: work_identity.clone(),
        lease_ms: 60_000,
    };
    let claimed = leader
        .service
        .replicate_dispatch_op::<Option<kiln_impl_core::ImplementationAttempt>>(
            &claim_op,
            (leader.service.clock)(),
        )?
        .flatten()
        .ok_or("ClaimSpecificWork returned None for admitted work")?;
    assert_eq!(claimed.work_identity, work_identity);

    wait_for(
        "ClaimSpecificWork replicates to all 3 voters cleanly",
        || {
            auth_planes.iter().all(|plane| {
                http_get_json(&plane.address, "/v1/attempts")
                    .ok()
                    .is_some_and(|(code, doc)| {
                        code == 200
                            && at(&doc, "/attempts").as_array().is_some_and(|attempts| {
                                attempts.iter().any(|a| at(a, "/work") == work_id_str)
                            })
                    })
            }) && cluster_health(&auth_planes)
                .is_ok_and(|all| all.iter().all(|c| at(c, "/apply_halted").is_null()))
        },
    )?;

    for plane in auth_planes {
        stop_plane(plane)?;
    }
    Ok(())
}

#[test]
fn idle_sweeps_produce_zero_raft_commits_and_nonempty_expiry_commits_once_with_now_ms()
-> Result<(), String> {
    let planes = start_planes_configured(true, Some("britton-desktop"))?;
    let (leader_idx, _health) = wait_for_ready_leader(&planes)?;
    let leader = planes.get(leader_idx).ok_or("leader missing")?;

    let mut dispatcher = crate::dispatch::Dispatcher::new(Arc::clone(&leader.service))?;
    let base_ms = (leader.service.clock)();

    // 1. Idle `recover_expired` and `claim_expiry_pass` produce ZERO Raft commits.
    for step in 0..3_u64 {
        let tick_ms = base_ms + step * 15_000;
        dispatcher.recover_expired(tick_ms)?;
        dispatcher.claim_expiry_pass(tick_ms, "britton-desktop", &[])?;
    }
    let idle_health = cluster_health(&planes)?;
    for cluster in &idle_health {
        assert_eq!(
            at(cluster, "/applied_commits"),
            0,
            "idle sweeps must produce 0 Raft commits: {cluster}"
        );
    }

    // 2. Acquire a 1-minute claim -> 1 Raft commit.
    let (claim_status, granted) = http_post(
        &leader.address,
        "/v1/claims",
        &serde_json::json!({
            "scope": "onix/kiln crates/sweep-guard",
            "tool": "omp",
            "session": "sweep-guard-session",
            "purpose": "verify read-before-propose sweep guard",
            "lease_minutes": 1,
        }),
    )?;
    assert_eq!(claim_status, 201, "claim acquire: {granted}");
    let expires_ms = at(&granted, "/claim/expires_ms")
        .as_u64()
        .ok_or("claim expires_ms missing")?;
    wait_for("claim commit applied on all 3 planes", || {
        cluster_health(&planes).is_ok_and(|all| all.iter().all(|c| at(c, "/applied_commits") == 1))
    })?;

    // Before expiry: claim_expiry_pass produces 0 additional Raft commits.
    dispatcher.claim_expiry_pass(expires_ms.saturating_sub(1), "britton-desktop", &[])?;
    let before_expiry_health = cluster_health(&planes)?;
    for cluster in &before_expiry_health {
        assert_eq!(
            at(cluster, "/applied_commits"),
            1,
            "unexpired claim sweep must not commit to Raft: {cluster}"
        );
    }

    // At expiry: claim_expiry_pass produces exactly 1 Raft commit carrying explicit now_ms.
    let sweep_now_ms = expires_ms.saturating_add(5_000);
    dispatcher.claim_expiry_pass(sweep_now_ms, "britton-desktop", &[])?;
    wait_for("sweep-claims commit applied on all 3 planes", || {
        cluster_health(&planes).is_ok_and(|all| {
            all.iter()
                .all(|c| at(c, "/applied_commits") == 2 && at(c, "/apply_halted").is_null())
        })
    })?;
    for plane in &planes {
        assert!(
            claims_of(plane, "sweep-guard-session")?.is_empty(),
            "expired claim must be swept on replica {}",
            plane.node_id
        );
    }

    // Repeat sweep after expiry: idle again -> 0 additional Raft commits.
    dispatcher.claim_expiry_pass(sweep_now_ms + 15_000, "britton-desktop", &[])?;
    let post_sweep_health = cluster_health(&planes)?;
    for cluster in &post_sweep_health {
        assert_eq!(
            at(cluster, "/applied_commits"),
            2,
            "post-sweep idle pass must produce 0 Raft commits: {cluster}"
        );
    }

    // 3. Admit work + claim an attempt (commits 3 & 4), verify recover_expired
    // produces 0 commits before lease expiry and 1 commit once expired.
    let (admit_status, admitted) = http_post(
        &leader.address,
        "/v1/work/admit",
        &serde_json::json!({
            "repository": "onix/kiln",
            "title": "Sweep guard attempt expiry test",
            "requested_outcome": "Verify read-before-propose recover-expired guard",
            "priority": 100,
            "permitted_paths": ["crates/kiln-fleet"],
            "interactive": false,
            "budget_attempts": 2,
        }),
    )?;
    assert_eq!(admit_status, 201, "work admit: {admitted}");
    let work_id_str = at(&admitted, "/work_id")
        .as_str()
        .ok_or("work_id missing")?
        .to_owned();
    let work_identity =
        kiln_types::ContentId::from_blake3_hex(&work_id_str).map_err(|e| e.message)?;
    let claim_op = crate::gateway::core::mux::dispatch_op::InternalDispatchOp::ClaimSpecificWork {
        work_identity,
        lease_ms: 60_000,
    };
    let attempt_now_ms = (leader.service.clock)();
    let claimed = leader
        .service
        .replicate_dispatch_op::<Option<kiln_impl_core::ImplementationAttempt>>(
            &claim_op,
            attempt_now_ms,
        )?
        .flatten()
        .ok_or("ClaimSpecificWork returned None")?;
    let lease_until_ms = claimed.lease_until_ms;
    wait_for("admit and attempt claim applied on all 3 planes", || {
        cluster_health(&planes).is_ok_and(|all| all.iter().all(|c| at(c, "/applied_commits") == 4))
    })?;

    // Before attempt lease expiry: 0 additional Raft commits.
    dispatcher.recover_expired(lease_until_ms.saturating_sub(1))?;
    let pre_expire_health = cluster_health(&planes)?;
    for cluster in &pre_expire_health {
        assert_eq!(
            at(cluster, "/applied_commits"),
            4,
            "unexpired attempt recover_expired must produce 0 Raft commits: {cluster}"
        );
    }

    // At/after attempt lease expiry: exactly 1 deterministic commit with explicit now_ms.
    let expire_ms = lease_until_ms.saturating_add(1_000);
    dispatcher.recover_expired(expire_ms)?;
    wait_for("recover-expired commit applied on all 3 planes", || {
        cluster_health(&planes).is_ok_and(|all| {
            all.iter()
                .all(|c| at(c, "/applied_commits") == 5 && at(c, "/apply_halted").is_null())
        })
    })?;

    // Calling recover_expired again after recovery: 0 additional Raft commits.
    dispatcher.recover_expired(expire_ms + 15_000)?;
    let final_health = cluster_health(&planes)?;
    for cluster in &final_health {
        assert_eq!(
            at(cluster, "/applied_commits"),
            5,
            "idle recover_expired after recovery must produce 0 Raft commits: {cluster}"
        );
    }

    for plane in planes {
        stop_plane(plane)?;
    }
    Ok(())
}

#[test]
fn machine_status_deduplicates_fresh_unchanged_heartbeats_and_replicates_changes_and_refresh()
-> Result<(), String> {
    let planes = start_planes_configured(true, Some("britton-desktop"))?;
    let (leader_idx, _health) = wait_for_ready_leader(&planes)?;
    let follower_idx = (0..planes.len())
        .find(|idx| *idx != leader_idx)
        .ok_or("no follower")?;
    let leader = planes.get(leader_idx).ok_or("leader missing")?;
    let follower = planes.get(follower_idx).ok_or("follower missing")?;

    let t0 = (leader.service.clock)();
    let status_req = |body: serde_json::Value| crate::http::Request {
        method: "POST".to_owned(),
        path: "/v1/machines/aspen1/status".to_owned(),
        query: None,
        body: body.to_string().into_bytes(),
        headers: vec![("content-type".to_owned(), "application/json".to_owned())],
        authorization: None,
        if_none_match: None,
    };

    // Seed machine spec so we also verify observed_generation: 0 drift elimination end-to-end.
    let spec_req = crate::http::Request {
        method: "POST".to_owned(),
        path: "/v1/machines/aspen1/spec".to_owned(),
        query: None,
        body: serde_json::json!({
            "target_rev": "rev-alpha",
            "target_flake_ref": "github:onixcomputer/onix-core/rev-alpha",
            "expected_generation": 0,
        })
        .to_string()
        .into_bytes(),
        headers: vec![("content-type".to_owned(), "application/json".to_owned())],
        authorization: None,
        if_none_match: None,
    };
    let spec_resp = leader.service.route("britton-desktop", &spec_req, t0);
    assert_eq!(spec_resp.status, 200, "set spec: {}", spec_resp.body);
    wait_for("spec commit applied on all 3 planes", || {
        cluster_health(&planes).is_ok_and(|all| all.iter().all(|c| at(c, "/applied_commits") == 1))
    })?;

    // 1. First status observation (with legacy observed_generation: 0 + matching rev) commits!
    let initial_body = serde_json::json!({
        "observed_rev": "rev-alpha",
        "observed_generation": 0,
        "system_path": "/nix/store/fake-aspen1-alpha",
        "conditions": [{
            "kind": "ready",
            "status": "true",
            "observed_generation": 0,
            "reason": "nixos active",
            "updated_ms": t0 + 1_000,
        }],
    });
    let first = leader
        .service
        .route("aspen1", &status_req(initial_body), t0 + 1_000);
    assert_eq!(first.status, 200, "first status: {}", first.body);
    assert_eq!(
        at(&first.body, "/report/drift/state"),
        "in_sync",
        "matched rev with legacy observed_generation: 0 must classify in_sync: {}",
        first.body
    );
    assert_eq!(
        at(&first.body, "/report/status/observed_generation"),
        1,
        "resolved generation should align to spec_generation: {}",
        first.body
    );
    wait_for("first status replicated to all 3 planes", || {
        cluster_health(&planes).is_ok_and(|all| all.iter().all(|c| at(c, "/applied_commits") == 2))
    })?;

    // 2. Identical fresh heartbeat (+15s, with bumped condition updated_ms) -> 0 Raft commits!
    let dup_body = serde_json::json!({
        "observed_rev": "rev-alpha",
        "observed_generation": 0,
        "system_path": "/nix/store/fake-aspen1-alpha",
        "conditions": [{
            "kind": "ready",
            "status": "true",
            "observed_generation": 0,
            "reason": "nixos active",
            "updated_ms": t0 + 16_000,
        }],
    });
    let dup_leader = leader
        .service
        .route("aspen1", &status_req(dup_body.clone()), t0 + 16_000);
    assert_eq!(
        dup_leader.status, 200,
        "dup leader status: {}",
        dup_leader.body
    );
    assert_eq!(
        at(&dup_leader.body, "/deduplicated"),
        true,
        "{}",
        dup_leader.body
    );

    // Also send identical fresh heartbeat via FOLLOWER forwarding -> still 0 Raft commits!
    let dup_follower = follower
        .service
        .route("aspen1", &status_req(dup_body), t0 + 20_000);
    assert_eq!(
        dup_follower.status, 200,
        "dup follower status: {}",
        dup_follower.body
    );
    let after_dup_health = cluster_health(&planes)?;
    for cluster in &after_dup_health {
        assert_eq!(
            at(cluster, "/applied_commits"),
            2,
            "fresh unchanged heartbeats must not create Raft commits: {cluster}"
        );
    }

    // 3. Changed observed_rev -> DOES replicate (commit #3)!
    let changed_rev_body = serde_json::json!({
        "observed_rev": "rev-beta",
        "observed_generation": 2,
        "system_path": "/nix/store/fake-aspen1-beta",
        "conditions": [{
            "kind": "ready",
            "status": "true",
            "observed_generation": 2,
            "reason": "nixos active",
            "updated_ms": t0 + 25_000,
        }],
    });
    let rev_resp = leader
        .service
        .route("aspen1", &status_req(changed_rev_body), t0 + 25_000);
    assert_eq!(rev_resp.status, 200, "changed rev: {}", rev_resp.body);
    assert!(
        at(&rev_resp.body, "/deduplicated").is_null(),
        "{}",
        rev_resp.body
    );
    wait_for("changed rev commit replicated to all 3 planes", || {
        cluster_health(&planes).is_ok_and(|all| all.iter().all(|c| at(c, "/applied_commits") == 3))
    })?;

    // 4. Changed conditions -> DOES replicate (commit #4)!
    let changed_cond_body = serde_json::json!({
        "observed_rev": "rev-beta",
        "observed_generation": 2,
        "system_path": "/nix/store/fake-aspen1-beta",
        "conditions": [{
            "kind": "ready",
            "status": "true",
            "observed_generation": 2,
            "reason": "nixos active",
            "updated_ms": t0 + 30_000,
        }, {
            "kind": "smoke_passed",
            "status": "true",
            "observed_generation": 2,
            "reason": "smoke passed",
            "updated_ms": t0 + 30_000,
        }],
    });
    let cond_resp = leader.service.route(
        "aspen1",
        &status_req(changed_cond_body.clone()),
        t0 + 30_000,
    );
    assert_eq!(cond_resp.status, 200, "changed cond: {}", cond_resp.body);
    wait_for(
        "changed conditions commit replicated to all 3 planes",
        || {
            cluster_health(&planes)
                .is_ok_and(|all| all.iter().all(|c| at(c, "/applied_commits") == 4))
        },
    )?;

    // 5. Same payload after stale refresh window (> half of DEFAULT_STATUS_STALE_AFTER_MS = 60s)
    //    -> DOES replicate (commit #5) so reported_ms stays fresh!
    let refresh_ts =
        t0 + 30_000 + (kiln_fleet_core::drift::DEFAULT_STATUS_STALE_AFTER_MS / 2) + 1_000;
    let refresh_resp = leader
        .service
        .route("aspen1", &status_req(changed_cond_body), refresh_ts);
    assert_eq!(
        refresh_resp.status, 200,
        "stale refresh: {}",
        refresh_resp.body
    );
    assert!(
        at(&refresh_resp.body, "/deduplicated").is_null(),
        "{}",
        refresh_resp.body
    );
    wait_for("stale-window refresh replicated to all 3 planes", || {
        cluster_health(&planes).is_ok_and(|all| all.iter().all(|c| at(c, "/applied_commits") == 5))
    })?;

    for plane in planes {
        stop_plane(plane)?;
    }
    Ok(())
}

fn test_iroh_service(
    root: &std::path::Path,
    iroh_bind_addr: SocketAddr,
    iroh_secret_key_path: &std::path::Path,
    iroh_peers: &serde_json::Value,
) -> Result<Arc<crate::api::Service>, String> {
    let enrollment = kiln_impl_core::Enrollment {
        repositories: std::collections::BTreeSet::from(["onix/kiln".to_owned()]),
        actors: std::collections::BTreeSet::from(["operator".to_owned()]),
    };
    let enrollment_path = root.join("enrollment.json");
    std::fs::write(
        &enrollment_path,
        serde_json::to_vec(&enrollment).map_err(dbg)?,
    )
    .map_err(dbg)?;
    let doc = serde_json::json!({
        "schema": "kiln.fleet.v1",
        "machine": "britton-desktop",
        "listen": ["127.0.0.1:0"],
        "peers": {},
        "operators": ["britton-desktop"],
        "tailscale": root.join("tailscale"),
        "implementer": {
            "database": root.join("implementer.sqlite"),
            "enrollment": enrollment_path,
        },
        "inventory": root.join("inventory.json"),
        "swarm": null,
        "capture": null,
        "policy": {},
        "dispatch": { "enabled": false, "kinds": [] },
        "authority_operator": "britton-desktop",
        "wal_mode": true,
        "transport_policy": kiln_fleet_core::iroh_peer::TransportPolicy::IrohOnly,
        "iroh_peers": iroh_peers,
        "iroh_listen": true,
        "iroh_bind_addr": iroh_bind_addr.to_string(),
        "iroh_secret_key_path": iroh_secret_key_path,
    });
    let config = crate::config::FleetConfig::from_json(&serde_json::to_vec(&doc).map_err(dbg)?)?;
    Ok(Arc::new(crate::api::Service::new(config)?))
}

#[test]
fn follower_forwards_claims_and_machine_status_over_iroh_quic() -> Result<(), String> {
    let raft_listeners = NODES
        .iter()
        .map(|_| TcpListener::bind("127.0.0.1:0"))
        .collect::<Result<Vec<_>, _>>()
        .map_err(dbg)?;
    let peer_addresses: Vec<SocketAddr> = raft_listeners
        .iter()
        .map(TcpListener::local_addr)
        .collect::<Result<_, _>>()
        .map_err(dbg)?;

    let iroh_udp_addrs: Vec<SocketAddr> = {
        let sockets = NODES
            .iter()
            .map(|_| std::net::UdpSocket::bind("127.0.0.1:0"))
            .collect::<Result<Vec<_>, _>>()
            .map_err(dbg)?;
        sockets
            .iter()
            .map(std::net::UdpSocket::local_addr)
            .collect::<Result<_, _>>()
            .map_err(dbg)?
    };

    let node_keys: Vec<iroh::SecretKey> = [0x41_u8, 0x42, 0x43]
        .into_iter()
        .map(|seed| iroh::SecretKey::from_bytes(&[seed; 32]))
        .collect();
    let client_key = iroh::SecretKey::from_bytes(&[0x44; 32]);
    let client_id =
        kiln_fleet_core::iroh_peer::IrohEndpointId::from_bytes(*client_key.public().as_bytes());
    let wrong_key = iroh::SecretKey::from_bytes(&[0x45; 32]);
    let wrong_id =
        kiln_fleet_core::iroh_peer::IrohEndpointId::from_bytes(*wrong_key.public().as_bytes());

    let mut iroh_peers_map = serde_json::Map::new();
    iroh_peers_map.insert(client_id.to_hex(), serde_json::json!("britton-desktop"));
    let mut peer_api_urls = BTreeMap::new();
    for ((node, key), udp_addr) in NODES.iter().zip(&node_keys).zip(&iroh_udp_addrs) {
        let ep_id =
            kiln_fleet_core::iroh_peer::IrohEndpointId::from_bytes(*key.public().as_bytes());
        iroh_peers_map.insert(ep_id.to_hex(), serde_json::json!("britton-desktop"));
        peer_api_urls.insert(
            (*node).to_owned(),
            format!("iroh://{}@{udp_addr}", ep_id.to_hex()),
        );
    }
    let iroh_peers_json = serde_json::Value::Object(iroh_peers_map);

    let mut planes = Vec::new();
    for (index, listener) in raft_listeners.into_iter().enumerate() {
        let node_id = *NODES.get(index).ok_or("node id missing")?;
        let listen = *peer_addresses.get(index).ok_or("address missing")?;
        let iroh_addr = *iroh_udp_addrs.get(index).ok_or("iroh addr missing")?;
        let node_key = node_keys.get(index).ok_or("node key missing")?;
        let peers: BTreeMap<String, SocketAddr> = NODES
            .iter()
            .zip(&peer_addresses)
            .filter(|(peer, _)| **peer != node_id)
            .map(|(peer, address)| ((*peer).to_owned(), *address))
            .collect();
        let dir = tempfile::tempdir().map_err(dbg)?;
        let key_path = dir.path().join("iroh-node.key");
        std::fs::write(&key_path, node_key.to_bytes()).map_err(dbg)?;
        let settings = ClusterSettings::new(
            node_id,
            listen,
            peers.clone(),
            ClusterKey::derive(SECRET).map_err(dbg)?,
        )
        .with_peer_api_urls(peer_api_urls.clone())
        .with_state_dir(dir.path().join("raft-state"))
        .with_snapshot_threshold_entries(DEFAULT_SNAPSHOT_THRESHOLD)
        .with_bootstrap(index == 0)
        .with_listener(listener);
        let service = test_iroh_service(dir.path(), iroh_addr, &key_path, &iroh_peers_json)?;
        let (shutdown, shutdown_rx) = tokio::sync::watch::channel(false);
        let plan = UnifiedPlan {
            service: Arc::clone(&service),
            addresses: vec![SocketAddr::from(([127, 0, 0, 1], 0))],
            limits: limits(),
            has_wal: true,
            cluster: Some(settings),
        };
        let supervisor = std::thread::spawn(move || run_with_shutdown(plan, shutdown_rx));
        wait_for("iroh plane readiness", || {
            service
                .control_plane_snapshot()
                .is_some_and(|snapshot| at(&snapshot, "/ready") == true)
        })?;
        let snapshot = service
            .control_plane_snapshot()
            .ok_or("control plane status missing")?;
        let address = at(&snapshot, "/bound/0")
            .as_str()
            .ok_or("bound address missing")?
            .to_owned();
        planes.push(PlaneNode {
            node_id: node_id.to_owned(),
            peer_addr: listen,
            peers,
            snapshot_threshold: DEFAULT_SNAPSHOT_THRESHOLD,
            service,
            shutdown,
            supervisor,
            address,
            dir,
        });
    }

    let (leader_idx, _health) = wait_for_ready_leader(&planes)?;
    let follower_idx = (0..planes.len())
        .find(|idx| *idx != leader_idx)
        .ok_or("no follower")?;
    let leader = planes.get(leader_idx).ok_or("leader missing")?;
    let follower = planes.get(follower_idx).ok_or("follower missing")?;

    let client_key_dir = tempfile::tempdir().map_err(dbg)?;
    let client_key_path = client_key_dir.path().join("client.key");
    std::fs::write(&client_key_path, client_key.to_bytes()).map_err(dbg)?;

    let leader_iroh_url = peer_api_urls
        .get(&leader.node_id)
        .ok_or("leader iroh url missing")?;
    let follower_iroh_url = peer_api_urls
        .get(&follower.node_id)
        .ok_or("follower iroh url missing")?;

    // 1. Verify /metrics over real Iroh QUIC exports `kiln_fleet_cluster_voters 3`.
    let leader_client = crate::client::ApiClient::new(leader_iroh_url)?
        .with_iroh_key_path(Some(client_key_path.clone()));
    let (metrics_status, metrics_text) =
        leader_client.request_text("GET", "/metrics", None, None, 1_024 * 1_024)?;
    assert_eq!(metrics_status, 200);
    assert!(
        metrics_text.contains("kiln_fleet_cluster_voters 3\n"),
        "missing kiln_fleet_cluster_voters 3 in:\n{metrics_text}"
    );

    // 2. POST /v1/claims sent to FOLLOWER over Iroh QUIC transparently forwards
    //    over Iroh QUIC (`iroh://<leader_hex>@127.0.0.1:<port>`) to leader!
    let follower_client =
        crate::client::ApiClient::new(follower_iroh_url)?.with_iroh_key_path(Some(client_key_path));
    let (claim_status, created) = follower_client.request(
        "POST",
        "/v1/claims",
        Some(&scoped_claim_body(
            "onix/kiln",
            "crates/forward-iroh",
            "iroh-forward-session",
        )),
    )?;
    assert_eq!(claim_status, 201, "iroh-forwarded claim acquire: {created}");
    assert_eq!(
        at(&created, "/cluster_commit/leader_node"),
        leader.node_id,
        "claim must commit on leader: {created}"
    );
    wait_for("iroh-forwarded claim replicates to all 3 voters", || {
        planes
            .iter()
            .all(|plane| claims_of(plane, "iroh-forward-session").is_ok_and(|list| list.len() == 1))
    })?;

    // 3. POST /v1/machines/britton-desktop/status sent to FOLLOWER over Iroh QUIC
    //    transparently forwards over Iroh QUIC to leader and replicates!
    let status_body = serde_json::json!({
        "observed_rev": "iroh-rev-1",
        "observed_generation": 11,
        "system_path": "/nix/store/fake-iroh-system-11",
        "conditions": [],
    });
    let (status_code, status_resp) = follower_client.request(
        "POST",
        "/v1/machines/britton-desktop/status",
        Some(&status_body),
    )?;
    assert_eq!(
        status_code, 200,
        "iroh-forwarded machine status: {status_resp}"
    );
    assert_eq!(
        at(&status_resp, "/report/status/observed_rev"),
        "iroh-rev-1"
    );
    wait_for(
        "iroh-forwarded machine status replicates to all 3 voters",
        || {
            planes.iter().all(|plane| {
                http_get_json(&plane.address, "/v1/machines/drift")
                    .ok()
                    .is_some_and(|(code, doc)| {
                        code == 200
                            && at(&doc, "/machines/britton-desktop/status/observed_rev")
                                == "iroh-rev-1"
                    })
            })
        },
    )?;

    // 4. Forwarding to the leader's UDP address with a WRONG Ed25519 EndpointId
    //    fails closed before sending (QUIC TLS verifies the peer EndpointId).
    let leader_udp = *iroh_udp_addrs.get(leader_idx).ok_or("leader udp missing")?;
    let mismatched_url = format!("iroh://{}@{leader_udp}", wrong_id.to_hex());
    let follower_cluster = follower
        .service
        .cluster()
        .ok_or("follower cluster missing")?;
    let probe_req = crate::http::Request {
        method: "POST".to_owned(),
        path: "/v1/claims".to_owned(),
        query: None,
        body: b"{}".to_vec(),
        headers: vec![("content-type".to_owned(), "application/json".to_owned())],
        authorization: None,
        if_none_match: None,
    };
    let mismatch_outcome = super::cluster::forward::forward_to_leader(
        follower_cluster,
        &leader.node_id,
        &mismatched_url,
        "britton-desktop",
        None,
        &probe_req,
        (follower.service.clock)(),
    );
    assert!(
        matches!(
            mismatch_outcome,
            Err(super::cluster::forward::ForwardError::PreSend(_))
        ),
        "mismatched leader Ed25519 EndpointId must fail PreSend, got: {mismatch_outcome:?}"
    );

    for plane in planes {
        stop_plane(plane)?;
    }
    Ok(())
}

#[test]
fn machine_forget_removes_retired_host_from_drift_and_replicates_across_raft_cluster()
-> Result<(), String> {
    let planes = start_planes_configured(true, Some("britton-desktop"))?;
    let (leader_idx, _health) = wait_for_ready_leader(&planes)?;
    let follower_idx = (0..planes.len())
        .find(|idx| *idx != leader_idx)
        .ok_or("no follower")?;
    let leader = planes.get(leader_idx).ok_or("leader missing")?;
    let follower = planes.get(follower_idx).ok_or("follower missing")?;

    // 1. Record spec + observed status for a retired machine not in config.machines().
    let (spec_code, spec_body) = http_post(
        &leader.address,
        "/v1/machines/retired-box/spec",
        &serde_json::json!({
            "target_rev": "rev-old",
            "target_flake_ref": "github:onixcomputer/onix-core/rev-old",
        }),
    )?;
    assert_eq!(spec_code, 200, "set retired spec: {spec_body}");

    let (status_code, status_body) = http_post(
        &leader.address,
        "/v1/machines/retired-box/status",
        &serde_json::json!({
            "observed_rev": "rev-old",
            "observed_generation": 4,
            "system_path": "/nix/store/retired-4",
            "conditions": [],
        }),
    )?;
    assert_eq!(status_code, 200, "set retired status: {status_body}");

    // Confirm retired-box appears in GET /v1/machines/drift on ALL 3 voters.
    wait_for("retired-box visible in drift on all 3 voters", || {
        planes.iter().all(|plane| {
            http_get_json(&plane.address, "/v1/machines/drift")
                .ok()
                .is_some_and(|(code, doc)| {
                    code == 200
                        && at(&doc, "/machines/retired-box/status/observed_rev") == "rev-old"
                })
        })
    })?;

    // 2. While retired-box has an open claim (`retired-box system`), forget is refused with 409.
    let (claim_code, claim_body) = http_post(
        &leader.address,
        "/v1/claims",
        &serde_json::json!({
            "scope": "retired-box system",
            "tool": "onix-deploy",
            "session": "retired-deploy-lock",
            "purpose": "test active claim guard",
            "lease_minutes": 10,
        }),
    )?;
    assert_eq!(claim_code, 201, "acquire machine claim: {claim_body}");
    let claim_id = at(&claim_body, "/claim/identity")
        .as_str()
        .ok_or("missing claim identity")?
        .to_owned();
    let claim_fence = at(&claim_body, "/claim/fence")
        .as_u64()
        .ok_or("missing claim fence")?;

    let (blocked_code, blocked_body) = http_post(
        &leader.address,
        "/v1/machines/retired-box/forget",
        &serde_json::json!({}),
    )?;
    assert_eq!(
        blocked_code, 409,
        "forget with open claim must return 409: {blocked_body}"
    );
    assert_eq!(at(&blocked_body, "/code"), "fleet_machine_active_claim");

    // Release the claim so forget is permitted.
    let (rel_code, rel_body) = http_post(
        &leader.address,
        &format!("/v1/claims/{claim_id}/release"),
        &serde_json::json!({ "fence": claim_fence, "note": "done" }),
    )?;
    assert_eq!(rel_code, 200, "release machine claim: {rel_body}");

    // 3. Call POST /v1/machines/retired-box/forget on a FOLLOWER: transparently forwards
    //    to leader, commits through Raft, and erases retired-box on all 3 voters!
    let (forget_code, forget_body) = http_post(
        &follower.address,
        "/v1/machines/retired-box/forget",
        &serde_json::json!({}),
    )?;
    assert_eq!(
        forget_code, 200,
        "forwarded forget must succeed: {forget_body}"
    );
    assert_eq!(at(&forget_body, "/machine"), "retired-box");
    assert_eq!(at(&forget_body, "/forgotten"), true);
    assert_eq!(at(&forget_body, "/removed_spec"), true);
    assert_eq!(at(&forget_body, "/removed_status"), true);
    assert_eq!(
        at(&forget_body, "/cluster_commit/leader_node"),
        leader.node_id
    );

    wait_for("retired-box disappears from drift on all 3 voters", || {
        planes.iter().all(|plane| {
            http_get_json(&plane.address, "/v1/machines/drift")
                .ok()
                .is_some_and(|(code, doc)| {
                    code == 200 && doc.pointer("/machines/retired-box").is_none()
                })
        })
    })?;

    for plane in planes {
        stop_plane(plane)?;
    }
    Ok(())
}

#[test]
fn cluster_settings_accept_rfc1918_lan_ipv4_raft_and_iroh_peer_urls() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(dbg)?;
    let key_file = dir.path().join("cluster.key");
    std::fs::write(&key_file, "a".repeat(64)).map_err(dbg)?;

    let key1 = iroh::SecretKey::from_bytes(&[0x11; 32]);
    let key2 = iroh::SecretKey::from_bytes(&[0x22; 32]);
    let key3 = iroh::SecretKey::from_bytes(&[0x33; 32]);
    let id1 = kiln_fleet_core::iroh_peer::IrohEndpointId::from_bytes(*key1.public().as_bytes());
    let id2 = kiln_fleet_core::iroh_peer::IrohEndpointId::from_bytes(*key2.public().as_bytes());
    let id3 = kiln_fleet_core::iroh_peer::IrohEndpointId::from_bytes(*key3.public().as_bytes());

    let settings = ClusterSettings::from_flags(
        "britton-desktop",
        "192.168.1.252:9420",
        &[
            "aspen1=192.168.1.101:9420".to_owned(),
            "aspen2=192.168.1.102:9420".to_owned(),
        ],
        &key_file,
    )
    .map_err(dbg)?
    .with_peer_api_specs(&[
        format!("britton-desktop=iroh://{}@192.168.1.252:9421", id1.to_hex()),
        format!("aspen1=iroh://{}@192.168.1.101:9421", id2.to_hex()),
        format!("aspen2=iroh://{}@192.168.1.102:9421", id3.to_hex()),
    ])
    .map_err(dbg)?;

    assert_eq!(settings.listen.to_string(), "192.168.1.252:9420");
    assert_eq!(settings.peers.len(), 2);
    assert_eq!(settings.peer_api_urls.len(), 3);
    Ok(())
}

fn live_claim_pairs(plane: &PlaneNode) -> Result<Vec<(String, u64)>, String> {
    let (status, body) = http_get_json(&plane.address, "/v1/claims")?;
    if status != 200 {
        return Err(format!("GET /v1/claims on {} answered {status}: {body}", plane.node_id));
    }
    let mut pairs = Vec::new();
    for claim in at(&body, "/claims")
        .as_array()
        .ok_or_else(|| format!("claims array missing on {}: {body}", plane.node_id))?
    {
        let id = at(claim, "/identity")
            .as_str()
            .ok_or("claim identity missing")?
            .to_owned();
        let fence = at(claim, "/fence").as_u64().ok_or("claim fence missing")?;
        pairs.push((id, fence));
    }
    pairs.sort();
    Ok(pairs)
}

#[test]
fn standby_voters_match_leader_claim_identities_fences_releases_and_controlled_failover()
-> Result<(), String> {
    let planes = start_planes()?;
    let (leader_idx, initial_health) = wait_for_ready_leader(&planes)?;
    let old_term = at(
        initial_health.get(leader_idx).ok_or("leader health missing")?,
        "/term",
    )
    .as_u64()
    .ok_or("initial term missing")?;
    let leader = planes.get(leader_idx).ok_or("leader plane missing")?;
    let standby_indices: Vec<usize> = (0..planes.len()).filter(|&i| i != leader_idx).collect();
    let target_idx = *standby_indices.first().ok_or("missing standby node B")?;
    let target_node_id = planes
        .get(target_idx)
        .ok_or("missing target standby")?
        .node_id
        .clone();

    // 1. Acquire 3 whole-machine deploy claims (distinct deploy sessions, since each
    //    holder session is capped at 1 concurrent whole-machine claim) + 1 narrow repo claim.
    let requests = [
        serde_json::json!({
            "scope": "aspen3 system",
            "tool": "antigravity",
            "session": "antigravity-deploy-aspen3",
            "purpose": "deploy aspen3 generation",
            "lease_minutes": 15,
        }),
        serde_json::json!({
            "scope": "britton-desktop system",
            "tool": "antigravity",
            "session": "antigravity-deploy-britton-desktop",
            "purpose": "deploy britton-desktop generation",
            "lease_minutes": 15,
        }),
        serde_json::json!({
            "scope": "aspen2 system",
            "tool": "antigravity",
            "session": "antigravity-deploy-aspen2",
            "purpose": "deploy aspen2 generation",
            "lease_minutes": 15,
        }),
        serde_json::json!({
            "scope": "onix/kiln crates/kiln-fleet",
            "tool": "antigravity",
            "session": "antigravity-failover-check",
            "purpose": "verify claim parity",
            "lease_minutes": 15,
        }),
    ];
    let mut granted_pairs: Vec<(String, u64)> = Vec::new();
    for payload in &requests {
        let (status, body) = http_post(&leader.address, "/v1/claims", payload)?;
        assert_eq!(status, 201, "acquire failed: {body}");
        let id = at(&body, "/claim/identity")
            .as_str()
            .ok_or("missing claim identity")?
            .to_owned();
        let fence = at(&body, "/claim/fence")
            .as_u64()
            .ok_or("missing claim fence")?;
        granted_pairs.push((id, fence));
    }
    let max_pre_failover_fence = granted_pairs
        .iter()
        .map(|(_, fence)| *fence)
        .max()
        .ok_or("no granted fences")?;
    let mut expected_sorted = granted_pairs.clone();
    expected_sorted.sort();

    // 2. Verify Node B and Node C (standbys) show the EXACT SAME identity & fence for every claim.
    wait_for("all standbys converge with identical claim identities and fences", || {
        planes
            .iter()
            .all(|plane| live_claim_pairs(plane).is_ok_and(|pairs| pairs == expected_sorted))
    })?;
    for plane in &planes {
        assert_eq!(
            live_claim_pairs(plane)?,
            expected_sorted,
            "standby {} diverged from leader claim identities/fences",
            plane.node_id
        );
    }

    // 3. Release all 4 claims on Node A (leader).
    for (id, fence) in &granted_pairs {
        let (status, body) = http_post(
            &leader.address,
            &format!("/v1/claims/{id}/release"),
            &serde_json::json!({ "fence": fence, "note": "deploy complete" }),
        )?;
        assert_eq!(status, 200, "release {id} failed: {body}");
        assert_eq!(at(&body, "/outcome"), "released", "{body}");
    }

    // 4. Verify Node B and Node C immediately reflect 0 open claims in GET /v1/claims.
    wait_for("all standbys converge to 0 open claims after release", || {
        planes
            .iter()
            .all(|plane| live_claim_pairs(plane).is_ok_and(|pairs| pairs.is_empty()))
    })?;
    for plane in &planes {
        assert!(
            live_claim_pairs(plane)?.is_empty(),
            "standby {} still retained released claims",
            plane.node_id
        );
    }

    // 5. Controlled Raft §3.10 leadership transfer from Node A -> Node B (`aspen1`-style standby).
    let leader_cluster = leader.service.cluster().ok_or("leader cluster missing")?;
    leader_cluster
        .transfer_leadership(&target_node_id)
        .map_err(dbg)?;

    let mut post_transfer_health = Vec::new();
    wait_for("leadership transfers cleanly to target standby Node B", || {
        post_transfer_health = cluster_health(&planes).unwrap_or_default();
        agreed_leader(&post_transfer_health).is_some_and(|idx| {
            planes.get(idx).is_some_and(|p| p.node_id == target_node_id)
                && post_transfer_health
                    .get(idx)
                    .and_then(|c| at(c, "/term").as_u64())
                    .is_some_and(|term| term > old_term)
        })
    })?;

    let new_leader = planes.get(target_idx).ok_or("new leader plane missing")?;
    assert!(
        live_claim_pairs(new_leader)?.is_empty(),
        "new leader {} must serve 0 open claims after failover",
        new_leader.node_id
    );

    // Acquire a fresh whole-machine claim on the new leader and verify strictly monotonic fence + parity.
    let (fresh_status, fresh_body) = http_post(
        &new_leader.address,
        "/v1/claims",
        &serde_json::json!({
            "scope": "britton-desktop system",
            "tool": "antigravity",
            "session": "post-failover-session",
            "purpose": "fresh claim on new leader",
            "lease_minutes": 15,
        }),
    )?;
    assert_eq!(fresh_status, 201, "post-failover acquire failed: {fresh_body}");
    let fresh_id = at(&fresh_body, "/claim/identity")
        .as_str()
        .ok_or("missing fresh identity")?
        .to_owned();
    let fresh_fence = at(&fresh_body, "/claim/fence")
        .as_u64()
        .ok_or("missing fresh fence")?;
    assert!(
        fresh_fence > max_pre_failover_fence,
        "post-failover fence {fresh_fence} must be strictly greater than pre-failover fence {max_pre_failover_fence}"
    );

    let fresh_expected = vec![(fresh_id, fresh_fence)];
    wait_for("all voters agree on fresh post-failover claim", || {
        planes
            .iter()
            .all(|plane| live_claim_pairs(plane).is_ok_and(|pairs| pairs == fresh_expected))
    })?;

    for plane in planes {
        stop_plane(plane)?;
    }
    Ok(())
}

#[test]
fn divergent_standby_self_heals_stale_release_and_lagging_next_fence() -> Result<(), String> {
    let planes = start_planes()?;
    let (leader_idx, _) = wait_for_ready_leader(&planes)?;
    let leader = planes.get(leader_idx).ok_or("leader plane missing")?;
    let standby_idx = (0..planes.len())
        .find(|&i| i != leader_idx)
        .ok_or("missing standby")?;
    let standby = planes.get(standby_idx).ok_or("standby plane missing")?;

    // Advance leader fence counter slightly so we can simulate a lagging standby.
    for idx in 0..3_u32 {
        let (st, created) = http_post(
            &leader.address,
            "/v1/claims",
            &serde_json::json!({
                "scope": format!("onix/kiln crates/warmup-{idx}"),
                "tool": "omp",
                "session": format!("warmup-{idx}"),
                "purpose": "advance fence",
                "lease_minutes": 5,
            }),
        )?;
        assert_eq!(st, 201, "{created}");
        let id = at(&created, "/claim/identity")
            .as_str()
            .ok_or("warmup id missing")?
            .to_owned();
        let fence = at(&created, "/claim/fence")
            .as_u64()
            .ok_or("warmup fence missing")?;
        let (rel_st, rel_body) = http_post(
            &leader.address,
            &format!("/v1/claims/{id}/release"),
            &serde_json::json!({ "fence": fence, "note": "warmup done" }),
        )?;
        assert_eq!(rel_st, 200, "{rel_body}");
    }

    // Acquire a whole-machine claim on leader and wait for replication.
    let (st, created) = http_post(
        &leader.address,
        "/v1/claims",
        &serde_json::json!({
            "scope": "aspen2 system",
            "tool": "antigravity",
            "session": "drift-repro-session",
            "purpose": "simulate pre-existing aspen3 drift",
            "lease_minutes": 15,
        }),
    )?;
    assert_eq!(st, 201, "{created}");
    let leader_id = at(&created, "/claim/identity")
        .as_str()
        .ok_or("leader claim id missing")?
        .to_owned();
    let leader_fence = at(&created, "/claim/fence")
        .as_u64()
        .ok_or("leader claim fence missing")?;
    let granted_ms = at(&created, "/claim/granted_ms")
        .as_u64()
        .ok_or("leader granted_ms missing")?;
    assert!(leader_fence >= 4, "expected leader fence >= 4, got {leader_fence}");

    wait_for("standby applies initial claim before drift injection", || {
        live_claim_pairs(standby)
            .is_ok_and(|pairs| pairs == vec![(leader_id.clone(), leader_fence)])
    })?;

    // Inject the exact pre-existing `aspen3` divergent SQLite state on `standby`:
    // replace the claim row with an older standby-local fence/identity AND regress `next_fence`.
    let drifted_fence = 1_u64;
    let drifted_scope =
        kiln_fleet_core::parse_scope("aspen2", "system").map_err(|err| err.message)?;
    let drifted_holder = kiln_fleet_core::FleetAgent {
        tool: "antigravity".to_owned(),
        host: "britton-desktop".to_owned(),
        session: "drift-repro-session".to_owned(),
    };
    let drifted_id = kiln_fleet_core::claims::claim_identity(
        &drifted_scope,
        &drifted_holder,
        granted_ms,
        drifted_fence,
    )
    .map_err(|err| err.message)?;
    {
        let mut conn = rusqlite::Connection::open(&standby.service.store.database)
            .map_err(|err| format!("open standby sqlite: {err}"))?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|err| format!("begin drift inject tx: {err}"))?;
        let raw_payload: String = tx
            .query_row(
                "SELECT payload_json FROM fleet_claims WHERE claim_id = ?1",
                [leader_id.as_str()],
                |row| row.get(0),
            )
            .map_err(|err| format!("read standby claim payload: {err}"))?;
        let mut claim_doc: serde_json::Value =
            serde_json::from_str(&raw_payload).map_err(|err| err.to_string())?;
        if let Some(obj) = claim_doc.as_object_mut() {
            obj.insert("identity".to_owned(), serde_json::json!(drifted_id.as_str()));
            obj.insert("fence".to_owned(), serde_json::json!(drifted_fence));
            obj.insert("initial_fence".to_owned(), serde_json::json!(drifted_fence));
        }
        let drifted_json = serde_json::to_string(&claim_doc).map_err(|err| err.to_string())?;
        tx.execute(
            "UPDATE fleet_claims SET claim_id = ?1, fence = ?2, payload_json = ?3 WHERE claim_id = ?4",
            rusqlite::params![
                drifted_id.as_str(),
                i64::try_from(drifted_fence).unwrap_or(1),
                drifted_json,
                leader_id.as_str(),
            ],
        )
        .map_err(|err| format!("rewrite standby claim row: {err}"))?;
        tx.execute(
            "UPDATE fleet_meta SET meta_value = '2' WHERE meta_key = 'next_fence'",
            [],
        )
        .map_err(|err| format!("regress standby next_fence: {err}"))?;
        tx.execute(
            "UPDATE fleet_meta SET meta_value = CAST(CAST(meta_value AS INTEGER) + 1 AS TEXT) WHERE meta_key = 'state_version'",
            [],
        )
        .map_err(|err| format!("bump standby state_version: {err}"))?;
        tx.commit()
            .map_err(|err| format!("commit drift inject tx: {err}"))?;
    }
    standby.service.store.invalidate_pools();
    assert_eq!(
        live_claim_pairs(standby)?,
        vec![(drifted_id.as_str().to_owned(), drifted_fence)],
        "standby should now hold the injected divergent claim row"
    );

    // Release the leader's claim: standby MUST self-heal by closing its divergent local row AND
    // reconciling `next_fence` back up to the leader's floor!
    let (rel_st, rel_body) = http_post(
        &leader.address,
        &format!("/v1/claims/{leader_id}/release"),
        &serde_json::json!({ "fence": leader_fence, "note": "reconcile stale standby" }),
    )?;
    assert_eq!(rel_st, 200, "leader release failed: {rel_body}");

    wait_for("divergent standby closes stale claim row on replicated release", || {
        live_claim_pairs(standby).is_ok_and(|pairs| pairs.is_empty())
    })?;

    // Next fresh acquire on leader MUST converge to the exact same (identity, fence) on the healed standby!
    let (next_st, next_body) = http_post(
        &leader.address,
        "/v1/claims",
        &serde_json::json!({
            "scope": "aspen2 system",
            "tool": "antigravity",
            "session": "post-heal-session",
            "purpose": "verify fence parity after self-heal",
            "lease_minutes": 15,
        }),
    )?;
    assert_eq!(next_st, 201, "post-heal acquire failed: {next_body}");
    let healed_id = at(&next_body, "/claim/identity")
        .as_str()
        .ok_or("healed id missing")?
        .to_owned();
    let healed_fence = at(&next_body, "/claim/fence")
        .as_u64()
        .ok_or("healed fence missing")?;
    assert!(healed_fence > leader_fence);

    let healed_expected = vec![(healed_id, healed_fence)];
    wait_for("healed standby converges to exact leader identity and fence", || {
        planes
            .iter()
            .all(|plane| live_claim_pairs(plane).is_ok_and(|pairs| pairs == healed_expected))
    })?;

    for plane in planes {
        stop_plane(plane)?;
    }
    Ok(())
}
