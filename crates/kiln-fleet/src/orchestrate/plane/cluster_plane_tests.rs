//! Multi-node integration test of `--unified` cluster mode: three unified
//! planes elect one Molten Raft leader, only the leader admits fenced claim
//! commits (followers refuse them), every voter applies the same fenced record,
//! and `/v1/health` reports role, term, peer count, and fencing token.

use std::collections::BTreeMap;
use std::net::{SocketAddr, TcpListener};
use std::sync::Arc;

use super::cluster::{ClusterKey, ClusterSettings};
use super::tests::{at, dbg, http_get_json, http_post, limits, test_service, wait_for};
use super::{UnifiedPlan, run_with_shutdown};

const NODES: [&str; 3] = ["plane-a", "plane-b", "plane-c"];
const SECRET: &[u8] = b"unified-plane-cluster-secret-0123456789";

struct PlaneNode {
    service: Arc<crate::api::Service>,
    shutdown: tokio::sync::watch::Sender<bool>,
    supervisor: std::thread::JoinHandle<Result<(), String>>,
    address: String,
    _dir: tempfile::TempDir,
}

fn start_planes() -> Result<Vec<PlaneNode>, String> {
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
        let settings = ClusterSettings::new(
            node_id,
            listen,
            peers,
            ClusterKey::derive(SECRET).map_err(dbg)?,
        )
        .with_listener(listener);
        let dir = tempfile::tempdir().map_err(dbg)?;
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
        planes.push(PlaneNode {
            service,
            shutdown,
            supervisor,
            address,
            _dir: dir,
        });
    }
    Ok(planes)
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

/// Index of the leader once every plane agrees on it, its term, and its fence.
fn agreed_leader(health: &[serde_json::Value]) -> Option<usize> {
    let leaders: Vec<usize> = health
        .iter()
        .enumerate()
        .filter(|(_, cluster)| at(cluster, "/role") == "leader")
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

fn claim_body(path: &str) -> serde_json::Value {
    serde_json::json!({
        "scope": format!("onix/kiln {path}"),
        "tool": "omp",
        "session": format!("cluster-{path}"),
        "purpose": "fenced cluster commit",
        "lease_minutes": 5,
    })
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

    // Followers refuse replicated claim commits and name the leader.
    let leader_id = at(&leader_health, "/node_id");
    for (index, plane) in planes.iter().enumerate() {
        if index == leader {
            continue;
        }
        let (status, body) = http_post(&plane.address, "/v1/claims", &claim_body("crates/x"))?;
        assert_eq!(status, 503, "{body}");
        assert_eq!(at(&body, "/code"), "fleet_cluster_not_leader", "{body}");
        assert_eq!(at(&body, "/cluster/leader_hint"), leader_id, "{body}");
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

    // Every voter applies the same fenced record, visible in /v1/health.
    wait_for("fenced record applied on every voter", || {
        cluster_health(&planes).is_ok_and(|all| {
            all.iter().all(|cluster| {
                at(cluster, "/applied_commits") == 1
                    && at(cluster, "/last_applied_fencing_token") == token
                    && at(cluster, "/recent_commits/0/record_ref") == record_ref
                    && at(cluster, "/recent_commits/0/intent/path") == "/v1/claims"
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
