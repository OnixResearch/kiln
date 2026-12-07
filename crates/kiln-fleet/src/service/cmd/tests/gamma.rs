//! Unit tests for remediation conflicts, apply, run options, and config reload.

#[test]
fn rejects_remediate_plan_source_conflicts() {
    assert!(
        super::super::decode::review::parse_remediate_plan(&super::args(&[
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
        ]))
        .is_err()
    );
    assert!(
        super::super::decode::review::parse_remediate_plan(&super::args(&[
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
        ]))
        .is_err()
    );
}

#[test]
fn parses_remediate_apply_with_same_flags_as_plan() {
    let applied = super::super::decode::review::parse_remediate_apply(&super::args(&[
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
    ]));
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
        super::super::decode::review::parse_remediate_apply(&super::args(&[
            "--repo",
            "OnixResearch/kiln",
        ]))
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
        &["--config", "/etc/kiln/fleet.json", "--unified", "--legacy-sync"],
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
        })
    );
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
        &["--tick-ms", "100"],
        &["--tick-ms", "999999"],
        &["--unknown", "x"],
    ] {
        assert!(super::super::decode::policy::parse_config_reload(&super::args(bad_args)).is_err());
    }
}
