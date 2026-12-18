mod conns;

const MERGE_TRAIN_ALLOWED: &[(&str, &str, &str)] = &[
    (
        "GET",
        "/api/fleet/merge-train/status",
        "/v1/merge-train/status",
    ),
    (
        "POST",
        "/api/fleet/merge-train/enqueue",
        "/v1/merge-train/enqueue",
    ),
    (
        "POST",
        "/api/fleet/merge-train/dequeue",
        "/v1/merge-train/dequeue",
    ),
    (
        "POST",
        "/api/fleet/merge-train/pause",
        "/v1/merge-train/pause",
    ),
    (
        "POST",
        "/api/fleet/merge-train/resume",
        "/v1/merge-train/resume",
    ),
    (
        "POST",
        "/api/fleet/merge-train/reorder",
        "/v1/merge-train/reorder",
    ),
    (
        "POST",
        "/api/fleet/merge-train/flush",
        "/v1/merge-train/flush",
    ),
    (
        "POST",
        "/api/fleet/merge-train/derivation",
        "/v1/merge-train/derivation",
    ),
    (
        "POST",
        "/api/fleet/merge-train/proof",
        "/v1/merge-train/proof",
    ),
];

const MERGE_TRAIN_REJECTED: &[(&str, &str)] = &[
    ("GET", "/api/fleet/merge-train/flush"),
    ("GET", "/api/fleet/merge-train/derivation"),
    ("GET", "/api/fleet/merge-train/proof"),
    ("POST", "/api/fleet/merge-train/derivation?extra=1"),
    ("POST", "/api/fleet/merge-train/derivation/extra"),
    ("POST", "/api/fleet/merge-train/proof?extra=1"),
    ("POST", "/api/fleet/merge-train/proof/extra"),
    ("PUT", "/api/fleet/merge-train/flush"),
    ("DELETE", "/api/fleet/merge-train/flush"),
    ("POST", "/api/fleet/merge-train/flush?"),
    ("POST", "/api/fleet/merge-train/flush?force=true"),
    ("POST", "/api/fleet/merge-train/flush?actor=operator"),
    ("POST", "/api/fleet/merge-train/flush/"),
    ("POST", "/api/fleet/merge-train/flush/extra"),
    ("POST", "/api/fleet/merge-train/flush#frag"),
    ("POST", "/api/fleet/merge-train/flush\r\n"),
    ("POST", "/api/fleet/merge-train/../claims"),
    ("POST", "/api/fleet/merge-train/..%2fflush"),
];

const CAIRN_DAG_ALLOWED: &[(&str, &str, &str)] = &[
    (
        "POST",
        "/api/fleet/projects/sync-cairns",
        "/v1/projects/sync-cairns",
    ),
    (
        "POST",
        "/api/fleet/slurm/cairn-dag/launch",
        "/v1/slurm/cairn-dag/launch",
    ),
];

const CAIRN_DAG_REJECTED: &[(&str, &str)] = &[
    ("GET", "/api/fleet/projects/sync-cairns"),
    ("PUT", "/api/fleet/projects/sync-cairns"),
    ("DELETE", "/api/fleet/projects/sync-cairns"),
    ("PATCH", "/api/fleet/projects/sync-cairns"),
    ("GET", "/api/fleet/slurm/cairn-dag/launch"),
    ("PUT", "/api/fleet/slurm/cairn-dag/launch"),
    ("DELETE", "/api/fleet/slurm/cairn-dag/launch"),
    ("PATCH", "/api/fleet/slurm/cairn-dag/launch"),
    ("POST", "/api/fleet/projects/sync-cairns?"),
    (
        "POST",
        "/api/fleet/projects/sync-cairns?repository=onixresearch/kiln",
    ),
    (
        "POST",
        "/api/fleet/projects/sync-cairns?include_incomplete=true",
    ),
    ("POST", "/api/fleet/slurm/cairn-dag/launch?"),
    (
        "POST",
        "/api/fleet/slurm/cairn-dag/launch?repository=onixresearch/kiln",
    ),
    ("POST", "/api/fleet/slurm/cairn-dag/launch?dry_run=true"),
    ("POST", "/api/fleet/slurm/cairn-dag/launch?agent_kind=omp"),
    ("POST", "/api/fleet/projects/sync-cairns/"),
    ("POST", "/api/fleet/projects/sync-cairns/extra"),
    ("POST", "/api/fleet/projects/sync-cairns#frag"),
    ("POST", "/api/fleet/projects/sync-cairns\r\n"),
    ("POST", "/api/fleet/projects/sync-cairns\n"),
    ("POST", "/api/fleet/slurm/cairn-dag/launch/"),
    ("POST", "/api/fleet/slurm/cairn-dag/launch/extra"),
    ("POST", "/api/fleet/slurm/cairn-dag/launch#frag"),
    ("POST", "/api/fleet/slurm/cairn-dag/launch\r\n"),
    ("POST", "/api/fleet/slurm/cairn-dag/launch\n"),
    ("POST", "/api/fleet/projects/../claims"),
    ("POST", "/api/fleet/projects/..%2fsync-cairns"),
    ("POST", "/api/fleet/projects/sync-cairns/../enroll"),
    ("POST", "/api/fleet/slurm/cairn-dag/../status"),
    ("POST", "/api/fleet/slurm/cairn-dag/..%2flaunch"),
    ("POST", "/api/fleet/slurm/cairn-dag/launch/../submit"),
    ("POST", "/api/fleet/slurm/../projects/sync-cairns"),
];

#[test]
fn merge_train_flush_route_is_strictly_allowlisted() {
    assert_eq!(kiln_fleet_core::routes::FLEET_RPC_SPECS.len(), 125);
    assert_eq!(kiln_fleet_core::rpc_registry::FLEET_RPC_REGISTRY.len(), 125);
    let flush_spec = kiln_fleet_core::routes::FleetRpcId::MergeTrainFlush.spec();
    assert_eq!(flush_spec.path, "/v1/merge-train/flush");
    assert_eq!(
        flush_spec.web_proxy,
        kiln_fleet_core::rpc_registry::WebProxyPolicy::ExactPath
    );
    assert_eq!(
        kiln_fleet_core::routes::FleetRpcId::MergeTrainFlush.id_param_kind(),
        kiln_fleet_core::routes::IdParamKind::None
    );
    assert_eq!(
        kiln_fleet_core::routes::FleetRpcId::MergeTrainFlush.query_kind(),
        kiln_fleet_core::routes::QueryKind::None
    );
    super::assert_allowed(MERGE_TRAIN_ALLOWED);
    super::assert_rejected(MERGE_TRAIN_REJECTED);
}

#[test]
fn cairn_sync_and_slurm_dag_launch_routes_are_strictly_allowlisted() {
    for (route, expected_path) in [
        (
            kiln_fleet_core::routes::FleetRpcId::ProjectsSyncCairns,
            "/v1/projects/sync-cairns",
        ),
        (
            kiln_fleet_core::routes::FleetRpcId::SlurmCairnDagLaunch,
            "/v1/slurm/cairn-dag/launch",
        ),
    ] {
        let spec = route.spec();
        assert_eq!(spec.path, expected_path);
        assert_eq!(
            spec.web_proxy,
            kiln_fleet_core::rpc_registry::WebProxyPolicy::ExactPath
        );
        assert_eq!(
            route.id_param_kind(),
            kiln_fleet_core::routes::IdParamKind::None
        );
        assert_eq!(route.query_kind(), kiln_fleet_core::routes::QueryKind::None);
    }
    super::assert_allowed(CAIRN_DAG_ALLOWED);
    super::assert_rejected(CAIRN_DAG_REJECTED);
}
