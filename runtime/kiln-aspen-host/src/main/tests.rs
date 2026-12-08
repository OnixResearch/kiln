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
    assert_eq!(arguments.cluster, None);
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

const TEST_CLUSTER_SECRET: &[u8] = b"0123456789abcdef0123456789abcdef-cluster";
const OWNER_ONLY_MODE: u32 = 0o600;

fn with_cluster(flags: &[&str]) -> Vec<String> {
    let mut arguments = complete_arguments(TEST_POLL_INTERVAL_MILLISECONDS);
    arguments.extend(flags.iter().map(|flag| (*flag).to_string()));
    arguments
}

fn complete_cluster_flags() -> Vec<&'static str> {
    vec![
        "--cluster-node-id",
        "n1",
        "--cluster-listen",
        "127.0.0.1:7101",
        "--cluster-peer",
        "n2=127.0.0.1:7102",
        "--cluster-peer",
        "n3=127.0.0.1:7103",
        "--cluster-key-file",
        "/etc/kiln-aspen/cluster.key",
    ]
}

#[test]
fn cluster_flags_accept_repeated_peers() {
    let Ok(arguments) = parse_arguments(with_cluster(&complete_cluster_flags()).into_iter()) else {
        unreachable!("complete cluster flags must pass");
    };
    let Some(cluster) = arguments.cluster else {
        unreachable!("cluster flags must yield cluster arguments");
    };
    assert_eq!(cluster.node_id, "n1");
    assert_eq!(cluster.listen, "127.0.0.1:7101");
    assert_eq!(cluster.peers, ["n2=127.0.0.1:7102", "n3=127.0.0.1:7103"]);
    assert_eq!(
        cluster.key_file,
        std::path::PathBuf::from("/etc/kiln-aspen/cluster.key")
    );
}

#[test]
fn cluster_flags_are_all_or_none() {
    let partial_sets: [&[&str]; 5] = [
        &["--cluster-node-id", "n1"],
        &["--cluster-listen", "127.0.0.1:7101"],
        &["--cluster-peer", "n2=127.0.0.1:7102"],
        &["--cluster-key-file", "/etc/kiln-aspen/cluster.key"],
        &[
            "--cluster-node-id",
            "n1",
            "--cluster-listen",
            "127.0.0.1:7101",
            "--cluster-peer",
            "n2=127.0.0.1:7102",
        ],
    ];
    for partial in partial_sets {
        assert!(
            parse_arguments(with_cluster(partial).into_iter()).is_err(),
            "partial cluster flags {partial:?} must be refused",
        );
    }
}

#[test]
fn cluster_flags_reject_duplicates_malformed_and_excess_peers() {
    let mut duplicated = complete_cluster_flags();
    duplicated.extend(["--cluster-node-id", "n9"]);
    assert!(parse_arguments(with_cluster(&duplicated).into_iter()).is_err());

    let mut malformed = complete_cluster_flags();
    malformed.extend(["--cluster-peer", "n4"]);
    assert!(parse_arguments(with_cluster(&malformed).into_iter()).is_err());

    let mut excess = complete_cluster_flags();
    for peer in [
        "n4=127.0.0.1:7104",
        "n5=127.0.0.1:7105",
        "n6=127.0.0.1:7106",
    ] {
        excess.extend(["--cluster-peer", peer]);
    }
    assert!(parse_arguments(with_cluster(&excess).into_iter()).is_err());
}

fn write_key_file(directory: &tempfile::TempDir, contents: &[u8], mode: u32) -> std::path::PathBuf {
    let path = directory.path().join("cluster.key");
    let written = std::fs::write(&path, contents);
    assert!(written.is_ok(), "write key file: {written:?}");
    let changed = rustix::fs::chmod(&path, rustix::fs::Mode::from_raw_mode(mode));
    assert!(changed.is_ok(), "chmod key file: {changed:?}");
    path
}

fn temporary_directory() -> tempfile::TempDir {
    let Ok(directory) = tempfile::tempdir() else {
        unreachable!("temporary directory must be creatable");
    };
    directory
}

#[test]
fn cluster_key_file_reads_owner_only_secret_and_trims_newline() {
    let directory = temporary_directory();
    let mut contents = TEST_CLUSTER_SECRET.to_vec();
    contents.extend_from_slice(b"\r\n");
    let path = write_key_file(&directory, &contents, OWNER_ONLY_MODE);
    let Ok(secret) = cluster::read_cluster_secret(&path) else {
        unreachable!("owner-only key file must be admitted");
    };
    assert_eq!(secret, TEST_CLUSTER_SECRET);
}

#[test]
fn cluster_key_file_refuses_group_or_other_access() {
    for mode in [0o640, 0o604, 0o620, 0o602, 0o610, 0o601] {
        let directory = temporary_directory();
        let path = write_key_file(&directory, TEST_CLUSTER_SECRET, mode);
        assert!(
            cluster::read_cluster_secret(&path).is_err(),
            "key file mode {mode:o} must be refused",
        );
    }
}

#[test]
fn cluster_key_file_refuses_symlink_directory_and_oversize() {
    let directory = temporary_directory();
    let target = write_key_file(&directory, TEST_CLUSTER_SECRET, OWNER_ONLY_MODE);
    let link = directory.path().join("cluster.link");
    let linked = rustix::fs::symlink(&target, &link);
    assert!(linked.is_ok(), "create symlink: {linked:?}");
    assert!(cluster::read_cluster_secret(&link).is_err());

    let subdirectory = directory.path().join("keys");
    assert!(std::fs::create_dir(&subdirectory).is_ok());
    let changed = rustix::fs::chmod(&subdirectory, rustix::fs::Mode::from_raw_mode(0o700));
    assert!(changed.is_ok());
    assert!(cluster::read_cluster_secret(&subdirectory).is_err());

    let oversized_directory = temporary_directory();
    let Ok(oversized_length) = usize::try_from(cluster::CLUSTER_KEY_FILE_MAXIMUM_BYTES + 1) else {
        unreachable!("key file bound fits usize");
    };
    let oversized = write_key_file(
        &oversized_directory,
        &vec![b'k'; oversized_length],
        OWNER_ONLY_MODE,
    );
    assert!(cluster::read_cluster_secret(&oversized).is_err());
}

#[test]
fn cluster_config_builds_three_voters_and_refuses_short_secret() {
    let Ok(arguments) = parse_arguments(with_cluster(&complete_cluster_flags()).into_iter()) else {
        unreachable!("complete cluster flags must pass");
    };
    let Some(cluster_arguments) = arguments.cluster else {
        unreachable!("cluster flags must yield cluster arguments");
    };
    let Ok(config) = cluster::cluster_config(&cluster_arguments, TEST_CLUSTER_SECRET) else {
        unreachable!("valid cluster flags and secret must configure a peer");
    };
    assert_eq!(config.voters(), ["n1", "n2", "n3"]);
    assert!(cluster::cluster_config(&cluster_arguments, b"short").is_err());
}
