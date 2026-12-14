//! Unit tests for remediation conflicts, apply, run options, and config reload.

#[test]
fn rejects_remediate_plan_source_conflicts() {
    assert!(
        super::super::decode::review::parse_remediate_request(
            &super::args(&[
                "--repo",
                "OnixResearch/kiln",
                "--branch",
                "main",
                "--rev",
                "abc123",
                "--candidate",
                "cand-12",
                "--summary",
                "conflict",
                "--attr",
                "pkgs.foo",
                "--host",
                "aspen1",
                "--failed-check",
                "health",
            ]),
            "/v1/remediate/plan",
        )
        .is_err()
    );
    assert!(
        super::super::decode::review::parse_remediate_request(
            &super::args(&[
                "--repo",
                "OnixResearch/kiln",
                "--branch",
                "main",
                "--rev",
                "abc123",
                "--candidate",
                "cand-13",
                "--summary",
                "missing check",
                "--host",
                "aspen1",
            ]),
            "/v1/remediate/plan",
        )
        .is_err()
    );
}

#[test]
fn parses_remediate_apply_with_same_flags_as_plan() {
    let applied = super::super::decode::review::parse_remediate_request(
        &super::args(&[
            "--repo",
            "OnixResearch/kiln",
            "--branch",
            "main",
            "--rev",
            "abc123",
            "--candidate",
            "cand-apply-1",
            "--summary",
            "cargo clippy failed",
            "--gate",
            "clippy",
            "--log-tail",
            "warning: unused",
            "--server",
            "http://127.0.0.1:8095",
        ]),
        "/v1/remediate/apply",
    );
    assert_eq!(
        applied,
        Ok(super::super::args::ParsedRequest {
            server: Some("http://127.0.0.1:8095".to_owned()),
            method: "POST",
            path: "/v1/remediate/apply".to_owned(),
            body: Some(serde_json::json!({
                "report": {
                    "repository": "OnixResearch/kiln",
                    "branch": "main",
                    "revision": "abc123",
                    "candidate_id": "cand-apply-1",
                    "source": {
                        "kind": "check_gate",
                        "gate_name": "clippy",
                    },
                    "error_summary": "cargo clippy failed",
                    "log_tail": "warning: unused",
                }
            })),
        })
    );
    assert!(
        super::super::decode::review::parse_remediate_request(
            &super::args(&["--repo", "OnixResearch/kiln"]),
            "/v1/remediate/apply",
        )
        .is_err()
    );
}

#[test]
fn parses_run_options_and_wal_precedence() {
    assert_eq!(
        super::super::decode::options::parse_run(&super::args(&[
            "--config",
            "/etc/kiln/fleet.json",
        ])),
        Ok(super::super::args::RunOptions {
            config: std::path::PathBuf::from("/etc/kiln/fleet.json"),
            console_url: None,
            is_legacy_sync: false,
            is_unified: false,
            is_wal_allowed: true,
            cluster: None,
        })
    );
    assert_eq!(
        super::super::decode::options::parse_run(&super::args(&[
            "--config",
            "/etc/kiln/fleet.json",
            "--console-url",
            "https://kiln.example",
            "--legacy-sync",
            "--no-wal",
        ])),
        Ok(super::super::args::RunOptions {
            config: std::path::PathBuf::from("/etc/kiln/fleet.json"),
            console_url: Some("https://kiln.example".to_owned()),
            is_legacy_sync: true,
            is_unified: false,
            is_wal_allowed: false,
            cluster: None,
        })
    );
    assert!(super::super::args::resolve_wal_mode(None, true));
    assert!(!super::super::args::resolve_wal_mode(None, false));
    assert!(super::super::args::resolve_wal_mode(Some(true), true));
    assert!(!super::super::args::resolve_wal_mode(Some(false), true));
    assert!(!super::super::args::resolve_wal_mode(Some(true), false));
}

#[test]
fn rejects_invalid_run_options() {
    assert!(super::super::decode::options::parse_run(&super::args(&[])).is_err());
    for bad in [
        &[
            "--config",
            "/etc/kiln/fleet.json",
            "--legacy-sync",
            "--legacy-sync",
        ][..],
        &["--config", "/etc/kiln/fleet.json", "--no-wal", "--no-wal"],
        &["--config", "/etc/kiln/fleet.json", "--bogus"],
        &["--config", "/etc/kiln/fleet.json", "--unified", "--unified"],
        &[
            "--config",
            "/etc/kiln/fleet.json",
            "--unified",
            "--legacy-sync",
        ],
        // Cluster flags are all-or-none, need two peers, and need --unified.
        &[
            "--config",
            "/etc/kiln/fleet.json",
            "--unified",
            "--cluster-node-id",
            "a",
        ],
        &[
            "--config",
            "/etc/kiln/fleet.json",
            "--unified",
            "--cluster-node-id",
            "a",
            "--cluster-listen",
            "127.0.0.1:7101",
            "--cluster-key-file",
            "/run/kiln/cluster.key",
            "--cluster-peer",
            "b=127.0.0.1:7102",
        ],
        &[
            "--config",
            "/etc/kiln/fleet.json",
            "--cluster-node-id",
            "a",
            "--cluster-listen",
            "127.0.0.1:7101",
            "--cluster-key-file",
            "/run/kiln/cluster.key",
            "--cluster-peer",
            "b=127.0.0.1:7102",
            "--cluster-peer",
            "c=127.0.0.1:7103",
        ],
        &[
            "--config",
            "/etc/kiln/fleet.json",
            "--unified",
            "--cluster-key-file",
            "/a",
            "--cluster-key-file",
            "/b",
        ],
        &[
            "--config",
            "/etc/kiln/fleet.json",
            "--unified",
            "--cluster-state-dir",
            "/var/lib/kiln/raft-state",
        ],
        &[
            "--config",
            "/etc/kiln/fleet.json",
            "--unified",
            "--cluster-bootstrap",
        ],
        &[
            "--config",
            "/etc/kiln/fleet.json",
            "--unified",
            "--cluster-peer-api",
            "b=http://127.0.0.1:8095",
        ],
        &[
            "--config",
            "/etc/kiln/fleet.json",
            "--unified",
            "--cluster-tick-ms",
            "150",
        ],
        &[
            "--config",
            "/etc/kiln/fleet.json",
            "--unified",
            "--cluster-preferred-leader",
            "a",
        ],
        &[
            "--config",
            "/etc/kiln/fleet.json",
            "--unified",
            "--cluster-node-id",
            "a",
            "--cluster-listen",
            "127.0.0.1:7101",
            "--cluster-key-file",
            "/run/kiln/cluster.key",
            "--cluster-peer",
            "b=127.0.0.1:7102",
            "--cluster-peer",
            "c=127.0.0.1:7103",
            "--cluster-tick-ms",
            "0",
        ],
        &[
            "--config",
            "/etc/kiln/fleet.json",
            "--unified",
            "--cluster-node-id",
            "a",
            "--cluster-listen",
            "127.0.0.1:7101",
            "--cluster-key-file",
            "/run/kiln/cluster.key",
            "--cluster-peer",
            "b=127.0.0.1:7102",
            "--cluster-peer",
            "c=127.0.0.1:7103",
            "--cluster-tick-ms",
            "9",
        ],
        &[
            "--config",
            "/etc/kiln/fleet.json",
            "--unified",
            "--cluster-node-id",
            "a",
            "--cluster-listen",
            "127.0.0.1:7101",
            "--cluster-key-file",
            "/run/kiln/cluster.key",
            "--cluster-peer",
            "b=127.0.0.1:7102",
            "--cluster-peer",
            "c=127.0.0.1:7103",
            "--cluster-tick-ms",
            "2001",
        ],
        &[
            "--config",
            "/etc/kiln/fleet.json",
            "--unified",
            "--cluster-node-id",
            "a",
            "--cluster-listen",
            "127.0.0.1:7101",
            "--cluster-key-file",
            "/run/kiln/cluster.key",
            "--cluster-peer",
            "b=127.0.0.1:7102",
            "--cluster-peer",
            "c=127.0.0.1:7103",
            "--cluster-tick-ms",
            "not-a-number",
        ],
        &[
            "--config",
            "/etc/kiln/fleet.json",
            "--unified",
            "--cluster-node-id",
            "a",
            "--cluster-listen",
            "127.0.0.1:7101",
            "--cluster-key-file",
            "/run/kiln/cluster.key",
            "--cluster-peer",
            "b=127.0.0.1:7102",
            "--cluster-peer",
            "c=127.0.0.1:7103",
            "--cluster-tick-ms",
            "100",
            "--cluster-tick-ms",
            "200",
        ],
        &[
            "--config",
            "/etc/kiln/fleet.json",
            "--unified",
            "--cluster-node-id",
            "a",
            "--cluster-listen",
            "127.0.0.1:7101",
            "--cluster-key-file",
            "/run/kiln/cluster.key",
            "--cluster-peer",
            "b=127.0.0.1:7102",
            "--cluster-peer",
            "c=127.0.0.1:7103",
            "--cluster-preferred-leader",
            "a",
            "--cluster-preferred-leader",
            "b",
        ],
        &[
            "--config",
            "/etc/kiln/fleet.json",
            "--unified",
            "--cluster-node-id",
            "a",
            "--cluster-listen",
            "127.0.0.1:7101",
            "--cluster-key-file",
            "/run/kiln/cluster.key",
            "--cluster-peer",
            "b=127.0.0.1:7102",
            "--cluster-peer",
            "c=127.0.0.1:7103",
            "--cluster-preferred-leader",
            "",
        ],
    ] {
        assert!(super::super::decode::options::parse_run(&super::args(bad)).is_err());
    }
}

#[test]
fn parses_unified_run_option() {
    assert_eq!(
        super::super::decode::options::parse_run(&super::args(&[
            "--config",
            "/etc/kiln/fleet.json",
            "--unified",
            "--no-wal",
        ])),
        Ok(super::super::args::RunOptions {
            config: std::path::PathBuf::from("/etc/kiln/fleet.json"),
            console_url: None,
            is_legacy_sync: false,
            is_unified: true,
            is_wal_allowed: false,
            cluster: None,
        })
    );
    assert_eq!(
        super::super::decode::options::parse_run(&super::args(&[
            "--config",
            "/etc/kiln/fleet.json",
            "--unified",
            "--cluster-node-id",
            "a",
            "--cluster-listen",
            "127.0.0.1:7101",
            "--cluster-peer",
            "b=127.0.0.1:7102",
            "--cluster-peer",
            "c=127.0.0.1:7103",
            "--cluster-key-file",
            "/run/kiln/cluster.key",
        ])),
        Ok(super::super::args::RunOptions {
            config: std::path::PathBuf::from("/etc/kiln/fleet.json"),
            console_url: None,
            is_legacy_sync: false,
            is_unified: true,
            is_wal_allowed: true,
            cluster: Some(super::super::args::ClusterFlags {
                node_id: "a".to_owned(),
                listen: "127.0.0.1:7101".to_owned(),
                peers: vec!["b=127.0.0.1:7102".to_owned(), "c=127.0.0.1:7103".to_owned()],
                peer_apis: Vec::new(),
                key_file: std::path::PathBuf::from("/run/kiln/cluster.key"),
                state_dir: None,
                is_bootstrap: false,
                tick_ms: None,
                preferred_leader: None,
            }),
        })
    );
    assert_eq!(
        super::super::decode::options::parse_run(&super::args(&[
            "--config",
            "/etc/kiln/fleet.json",
            "--unified",
            "--cluster-node-id",
            "a",
            "--cluster-listen",
            "127.0.0.1:7101",
            "--cluster-peer",
            "b=127.0.0.1:7102",
            "--cluster-peer",
            "c=127.0.0.1:7103",
            "--cluster-peer-api",
            "b=http://127.0.0.1:8096",
            "--cluster-peer-api",
            "c=http://127.0.0.1:8097",
            "--cluster-key-file",
            "/run/kiln/cluster.key",
            "--cluster-state-dir",
            "/var/lib/kiln/raft-state",
            "--cluster-bootstrap",
            "--cluster-tick-ms",
            "150",
            "--cluster-preferred-leader",
            "a",
        ])),
        Ok(super::super::args::RunOptions {
            config: std::path::PathBuf::from("/etc/kiln/fleet.json"),
            console_url: None,
            is_legacy_sync: false,
            is_unified: true,
            is_wal_allowed: true,
            cluster: Some(super::super::args::ClusterFlags {
                node_id: "a".to_owned(),
                listen: "127.0.0.1:7101".to_owned(),
                peers: vec!["b=127.0.0.1:7102".to_owned(), "c=127.0.0.1:7103".to_owned()],
                peer_apis: vec![
                    "b=http://127.0.0.1:8096".to_owned(),
                    "c=http://127.0.0.1:8097".to_owned(),
                ],
                key_file: std::path::PathBuf::from("/run/kiln/cluster.key"),
                state_dir: Some(std::path::PathBuf::from("/var/lib/kiln/raft-state")),
                is_bootstrap: true,
                tick_ms: Some(150),
                preferred_leader: Some("a".to_owned()),
            }),
        })
    );
    // Boundary values 10ms and 2000ms are both admitted.
    for edge in ["10", "2000"] {
        let parsed = super::super::decode::options::parse_run(&super::args(&[
            "--config",
            "/etc/kiln/fleet.json",
            "--unified",
            "--cluster-node-id",
            "a",
            "--cluster-listen",
            "127.0.0.1:7101",
            "--cluster-peer",
            "b=127.0.0.1:7102",
            "--cluster-peer",
            "c=127.0.0.1:7103",
            "--cluster-key-file",
            "/run/kiln/cluster.key",
            "--cluster-tick-ms",
            edge,
        ]));
        assert!(parsed.is_ok(), "--cluster-tick-ms {edge} must be accepted");
    }
}

#[test]
fn parses_config_reload_valid_requests() {
    assert_eq!(
        super::super::decode::policy::parse_config_reload(&super::args(&[])),
        Ok(super::super::args::ParsedRequest {
            server: None,
            method: "POST",
            path: "/v1/config/reload".to_owned(),
            body: Some(serde_json::json!({})),
        })
    );

    let full = super::super::decode::policy::parse_config_reload(&super::args(&[
        "--from-disk",
        "--slot",
        "aspen1=4",
        "--slot",
        "aspen2=8",
        "--autonomous-reconcile",
        "true",
        "--auto-remediate",
        "false",
        "--autonomous-rollout",
        "true",
        "--autonomous-rollout-checkout",
        "/var/lib/kiln/onix-core",
        "--speculative-admission-mode",
        "admit_to_fleet_work",
        "--tick-ms",
        "5000",
        "--audience",
        "kiln-deploy",
        "--server",
        "http://127.0.0.1:8095",
    ]));
    assert_eq!(
        full,
        Ok(super::super::args::ParsedRequest {
            server: Some("http://127.0.0.1:8095".to_owned()),
            method: "POST",
            path: "/v1/config/reload".to_owned(),
            body: Some(serde_json::json!({
                "reload_from_disk": true,
                "machine_slots": [
                    { "machine": "aspen1", "max_slots": 4 },
                    { "machine": "aspen2", "max_slots": 8 },
                ],
                "autonomous_reconcile": true,
                "auto_remediate": false,
                "autonomous_rollout_enabled": true,
                "autonomous_rollout_checkout": "/var/lib/kiln/onix-core",
                "speculative_admission_mode": "admit_to_fleet_work",
                "tick_ms": 5000,
                "workload_identity_audiences": ["kiln-deploy"],
            })),
        })
    );
}

#[test]
fn rejects_invalid_config_reload_inputs() {
    for bad_args in [
        &["--from-disk", "--from-disk"][..],
        &["--slot", "missing-eq"],
        &["--slot", "aspen1=999"],
        &["--slot", "aspen1=2", "--slot", "aspen1=4"],
        &["--autonomous-reconcile", "yes"],
        &["--auto-remediate", "1"],
        &["--autonomous-rollout", "yes"],
        &["--autonomous-rollout-checkout", ""],
        &["--autonomous-rollout-checkout", "relative/path"],
        &["--autonomous-rollout-checkout", "/tmp/../etc"],
        &["--autonomous-rollout-checkout", "/tmp/bad\0path"],
        &["--speculative-admission-mode", ""],
        &["--speculative-admission-mode", "live"],
        &["--speculative-admission-mode", "AdmitToFleetWork"],
        &["--speculative-admission-mode", "true"],
        &["--tick-ms", "100"],
        &["--tick-ms", "999999"],
        &["--unknown", "x"],
    ] {
        assert!(super::super::decode::policy::parse_config_reload(&super::args(bad_args)).is_err());
    }
}
