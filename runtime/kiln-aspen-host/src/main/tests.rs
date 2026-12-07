use super::*;

const TEST_MAXIMUM_REQUESTS: &str = "8";
const TEST_TIMEOUT_MILLISECONDS: &str = "30000";
const TEST_POLL_INTERVAL_MILLISECONDS: &str = "10";
const TEST_POLL_INTERVAL_VALUE: u64 = 10;
const ZERO_BOUND: &str = "0";
const MALFORMED_BOUND: &str = "ten";

fn complete_arguments(poll_interval: &str) -> Vec<String> {
    [
        "--aspen-profile",
        "aspen.json",
        "--radicle-profile",
        "radicle.json",
        "--socket",
        "/run/kiln/aspen.sock",
        "--extension",
        "/nix/store/extension",
        "--state-root",
        "/var/lib/kiln-aspen",
        "--max-requests",
        TEST_MAXIMUM_REQUESTS,
        "--timeout-ms",
        TEST_TIMEOUT_MILLISECONDS,
        "--poll-interval-ms",
        poll_interval,
    ]
    .into_iter()
    .map(str::to_string)
    .collect()
}

#[test]
fn arguments_accept_every_path_and_positive_bound() {
    let result = parse_arguments(complete_arguments(TEST_POLL_INTERVAL_MILLISECONDS).into_iter());
    let Ok(arguments) = result else {
        unreachable!("complete positive host arguments must pass");
    };
    assert_eq!(
        arguments.poll_interval_milliseconds,
        TEST_POLL_INTERVAL_VALUE,
    );
    assert_eq!(
        arguments.maximum_requests.to_string(),
        TEST_MAXIMUM_REQUESTS
    );
}

// r[verify kiln.aspen_host.lattice_poll_pacing.rejected]
#[test]
fn poll_interval_rejects_missing_zero_malformed_and_duplicate_values() {
    let missing = parse_arguments(
        [
            "--aspen-profile",
            "aspen.json",
            "--radicle-profile",
            "radicle.json",
            "--socket",
            "/run/kiln/aspen.sock",
            "--extension",
            "/nix/store/extension",
            "--state-root",
            "/var/lib/kiln-aspen",
            "--max-requests",
            TEST_MAXIMUM_REQUESTS,
            "--timeout-ms",
            TEST_TIMEOUT_MILLISECONDS,
        ]
        .into_iter()
        .map(str::to_string),
    );
    assert!(missing.is_err());
    assert!(parse_arguments(complete_arguments(ZERO_BOUND).into_iter()).is_err());
    assert!(parse_arguments(complete_arguments(MALFORMED_BOUND).into_iter()).is_err());

    let mut duplicated = complete_arguments(TEST_POLL_INTERVAL_MILLISECONDS);
    duplicated.extend(
        ["--poll-interval-ms", TEST_POLL_INTERVAL_MILLISECONDS]
            .into_iter()
            .map(str::to_string),
    );
    assert!(parse_arguments(duplicated.into_iter()).is_err());
}

#[test]
fn request_bound_rejects_zero() {
    let arguments = complete_arguments(TEST_POLL_INTERVAL_MILLISECONDS)
        .into_iter()
        .map(|argument| {
            if argument == TEST_MAXIMUM_REQUESTS {
                ZERO_BOUND.to_string()
            } else {
                argument
            }
        });
    assert!(parse_arguments(arguments).is_err());
}

fn with_cluster_flags(flags: &[&str]) -> Vec<String> {
    let mut arguments = complete_arguments(TEST_POLL_INTERVAL_MILLISECONDS);
    arguments.extend(flags.iter().map(|flag| (*flag).to_string()));
    arguments
}

#[test]
fn single_node_host_has_no_peer_cluster() {
    let result = parse_arguments(complete_arguments(TEST_POLL_INTERVAL_MILLISECONDS).into_iter());
    let Ok(arguments) = result else {
        unreachable!("complete single-node host arguments must pass");
    };
    assert_eq!(arguments.peer_cluster, None);
}

#[test]
fn peer_cluster_flags_collect_a_five_voter_peer_set() {
    let result = parse_arguments(
        with_cluster_flags(&[
            "--cluster-node-id",
            "aspen1",
            "--cluster-listen",
            "127.0.0.1:7301",
            "--cluster-peer",
            "aspen2=127.0.0.1:7302",
            "--cluster-peer",
            "aspen3=127.0.0.1:7303",
            "--cluster-peer",
            "aspen4=127.0.0.1:7304",
            "--cluster-peer",
            "aspen5=127.0.0.1:7305",
            "--cluster-tick-ms",
            "30",
        ])
        .into_iter(),
    );
    let Ok(arguments) = result else {
        unreachable!("complete peer-cluster flags must pass");
    };
    let Some(cluster) = arguments.peer_cluster else {
        unreachable!("peer-cluster flags must produce peer-cluster arguments");
    };
    assert_eq!(cluster.node_id, "aspen1");
    assert_eq!(cluster.peers.len(), 4);
    assert_eq!(cluster.tick_milliseconds, Some(30));
    assert!(cluster.config().is_ok());
}

#[test]
fn peer_cluster_flags_reject_partial_duplicate_and_excess_values() {
    let missing_peers = with_cluster_flags(&[
        "--cluster-node-id",
        "aspen1",
        "--cluster-listen",
        "127.0.0.1:7301",
    ]);
    assert!(parse_arguments(missing_peers.into_iter()).is_err());
    let missing_listen = with_cluster_flags(&[
        "--cluster-node-id",
        "aspen1",
        "--cluster-peer",
        "aspen2=127.0.0.1:7302",
    ]);
    assert!(parse_arguments(missing_listen.into_iter()).is_err());
    let duplicated =
        with_cluster_flags(&["--cluster-node-id", "aspen1", "--cluster-node-id", "aspen2"]);
    assert!(parse_arguments(duplicated.into_iter()).is_err());
    let mut excess = vec![
        "--cluster-node-id",
        "aspen1",
        "--cluster-listen",
        "127.0.0.1:7301",
    ];
    for _peer in 0..5 {
        excess.extend(["--cluster-peer", "aspen2=127.0.0.1:7302"]);
    }
    assert!(parse_arguments(with_cluster_flags(&excess).into_iter()).is_err());
}
