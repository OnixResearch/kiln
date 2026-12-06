fn sample_machine(
    name: &str,
    drift_state: Option<&str>,
    pause_reason: Option<&str>,
) -> kiln_ui_core::fleet_snapshot::MachineSnapshot {
    kiln_ui_core::fleet_snapshot::MachineSnapshot {
        name: name.to_owned(),
        health: "available".to_owned(),
        draining: false,
        cpu_pct: None,
        mem_pct: None,
        gpu_pct: None,
        overloaded: false,
        drift_state: drift_state.map(str::to_owned),
        pause_reason: pause_reason.map(str::to_owned),
        taint_count: 0,
    }
}

fn sample_snapshot(
    head_rv: u64,
    machines: Vec<kiln_ui_core::fleet_snapshot::MachineSnapshot>,
    finalizers: Vec<kiln_ui_core::fleet_snapshot::FinalizerSnapshot>,
) -> kiln_ui_core::fleet_snapshot::CockpitSnapshot {
    kiln_ui_core::fleet_snapshot::CockpitSnapshot {
        machines,
        claims: Vec::new(),
        work: Vec::new(),
        panes: Vec::new(),
        dispatch_state: String::new(),
        error: None,
        observed_at_ms: 0,
        head_rv,
        finalizers,
        work_ready_unclaimed: 0,
        work_total_ranked: 0,
        work_truncated: false,
    }
}

#[test]
fn parses_valid_flag_combinations() {
    assert_eq!(
        super::parse_args(std::iter::empty()),
        Ok(super::Action::Run {
            config: None,
            fleet_url: None,
            is_json: false,
        })
    );
    assert_eq!(
        super::parse_args(["--help"].into_iter().map(str::to_owned)),
        Ok(super::Action::Help)
    );
    assert_eq!(
        super::parse_args(["-h"].into_iter().map(str::to_owned)),
        Ok(super::Action::Help)
    );
    assert_eq!(
        super::parse_args(
            [
                "--config",
                "/tmp/ws/kiln.json",
                "--fleet-url",
                "http://127.0.0.1:8095/",
                "--json"
            ]
            .into_iter()
            .map(str::to_owned)
        ),
        Ok(super::Action::Run {
            config: Some(std::path::PathBuf::from("/tmp/ws/kiln.json")),
            fleet_url: Some("http://127.0.0.1:8095".to_owned()),
            is_json: true,
        })
    );
}

#[test]
fn rejects_unknown_duplicate_and_missing_values() {
    for bad in [
        vec!["--unknown"],
        vec!["--config"],
        vec!["--config", "--json"],
        vec!["--config", "a.json", "--config", "b.json"],
        vec!["--json", "--json"],
        vec!["--json", "--help"],
        vec!["positional"],
    ] {
        assert!(
            matches!(
                super::parse_args(bad.into_iter().map(str::to_owned)),
                Err(super::Error::Usage(_))
            ),
            "expected usage error"
        );
    }
}

#[test]
fn workspace_validation_collects_and_resolves_all_paths() -> Result<(), String> {
    let raw = r#"{
        "schema": "kiln.factory-workspace.v1",
        "profile": "service.json",
        "access": "access.json",
        "sources": "sources.json",
        "fleet": "/etc/kiln/fleet.json",
        "ci": {
            "automation": "ci/automation.json",
            "runbooks_dir": "ci/runbooks"
        },
        "review": {
            "reviews": "reviews.json"
        },
        "cairn": {
            "authoring": "cairn.json"
        },
        "observations": {
            "inventory": "obs/inventory.json"
        },
        "repository_roots": ["repos", "/srv/repos"]
    }"#;
    let validated = super::config::validate_workspace(raw, std::path::Path::new("/tmp/factory"))?;
    assert_eq!(
        validated.profile,
        std::path::PathBuf::from("/tmp/factory/service.json")
    );
    for (field, path) in [
        ("profile", "/tmp/factory/service.json"),
        ("fleet", "/etc/kiln/fleet.json"),
        ("ci.automation", "/tmp/factory/ci/automation.json"),
        ("review.reviews", "/tmp/factory/reviews.json"),
        ("cairn.authoring", "/tmp/factory/cairn.json"),
        ("observations.inventory", "/tmp/factory/obs/inventory.json"),
        ("repository_roots[0]", "/tmp/factory/repos"),
        ("repository_roots[1]", "/srv/repos"),
    ] {
        assert!(
            validated
                .referenced_paths
                .contains(&super::config::ReferencedPath {
                    field: field.to_owned(),
                    path: std::path::PathBuf::from(path),
                })
        );
    }
    Ok(())
}

#[test]
fn workspace_validation_rejects_bad_schema_missing_profile_and_invalid_paths() {
    let base = std::path::Path::new("/tmp");
    for payload in [
        r#"{"schema": "kiln.other.v1", "profile": "service.json"}"#,
        r#"{"schema": "kiln.factory-workspace.v1"}"#,
        r#"{"schema": "kiln.factory-workspace.v1", "profile": "   "}"#,
        r#"{"schema": "kiln.factory-workspace.v1", "profile": "service.json", "repository_roots": "not-an-array"}"#,
        "{broken",
    ] {
        assert!(super::config::validate_workspace(payload, base).is_err());
    }
}

#[test]
fn summary_evaluation_and_renderers_distinguish_severities() -> Result<(), String> {
    let warn_only = super::report::evaluate(vec![
        super::Check {
            name: "tool.git".to_owned(),
            severity: super::CheckSeverity::Ok,
            detail: "/usr/bin/git".to_owned(),
        },
        super::Check {
            name: "tool.nickel".to_owned(),
            severity: super::CheckSeverity::Warning,
            detail: "not found".to_owned(),
        },
    ]);
    assert!(warn_only.is_ok);
    let text = super::report::render_text(&warn_only);
    assert!(text.contains("[ok] tool.git: /usr/bin/git"), "{text}");
    assert!(text.contains("[warn] tool.nickel: not found"), "{text}");
    assert!(text.contains("status: ok"), "{text}");

    let with_error = super::report::evaluate(vec![super::Check {
        name: "config.path.profile".to_owned(),
        severity: super::CheckSeverity::Error,
        detail: "missing".to_owned(),
    }]);
    assert!(!with_error.is_ok);
    let err_text = super::report::render_text(&with_error);
    assert!(err_text.contains("[error] config.path.profile: missing"));
    assert!(err_text.contains("status: failed"));

    let json_text = super::report::render_json(&with_error)?;
    let parsed: serde_json::Value =
        serde_json::from_str(&json_text).map_err(|error| error.to_string())?;
    assert_eq!(
        parsed.get("ok").and_then(serde_json::Value::as_bool),
        Some(false)
    );
    assert_eq!(
        parsed.get("schema").and_then(serde_json::Value::as_str),
        Some(super::REPORT_SCHEMA_V1)
    );
    Ok(())
}

#[test]
fn snapshot_checks_flag_degraded_drifted_and_stuck_finalizers() {
    let healthy = sample_snapshot(
        5,
        vec![sample_machine("aspen3", Some("in_sync"), None)],
        Vec::new(),
    );
    let ok_report = super::report::evaluate(super::fleet::evaluate_snapshot_checks(&healthy));
    assert!(ok_report.is_ok);

    let unhealthy = sample_snapshot(
        9,
        vec![sample_machine("aspen1", Some("degraded"), Some("deploy"))],
        vec![kiln_ui_core::fleet_snapshot::FinalizerSnapshot {
            attempt: "att-1".to_owned(),
            phase: "finalizer_stuck".to_owned(),
            pending_count: 1,
            stuck_key: Some("worktree_pruned".to_owned()),
            last_error: Some("dirty".to_owned()),
        }],
    );
    let bad_report = super::report::evaluate(super::fleet::evaluate_snapshot_checks(&unhealthy));
    assert!(!bad_report.is_ok);
    assert!(bad_report.checks.iter().any(|check| {
        check.name == "fleet.drift.aspen1" && check.severity == super::CheckSeverity::Error
    }));
    assert!(bad_report.checks.iter().any(|check| {
        check.name == "fleet.pause.aspen1" && check.severity == super::CheckSeverity::Warning
    }));
    assert!(bad_report.checks.iter().any(|check| {
        check.name == "fleet.finalizers" && check.severity == super::CheckSeverity::Error
    }));
}

#[test]
fn tool_availability_reports_optional_mantle_and_bwrap() {
    let context = crate::runtime::ProcessContext {
        arg0: Some("kiln".to_owned()),
        current_exe: None,
        current_dir: Ok(std::path::PathBuf::from(".")),
        path_var: None,
        osc7577_token: None,
        mantle_store: None,
        mantle_state: None,
        clock: crate::runtime::Clock {
            now_instant: std::time::Instant::now,
            now_system: std::time::SystemTime::now,
        },
    };
    let checks = super::report::check_tool_availability(&context);
    for tool in ["tool.mantle", "tool.bwrap"] {
        assert!(
            checks.iter().any(|check| {
                check.name == tool && check.severity == super::CheckSeverity::Warning
            }),
            "expected optional warning for {tool}, got {checks:?}"
        );
    }
}

#[test]
fn factory_probe_evaluator_passes_when_all_host_components_are_ready() -> Result<(), String> {
    let facts = super::core::FactoryProbeFacts {
        mantle_binary: Some(std::path::PathBuf::from("/run/current-system/sw/bin/mantle")),
        mantle_store_prefix: std::path::PathBuf::from("/var/lib/kiln-mantle/store"),
        mantle_store_exists: true,
        mantle_store_writable: true,
        mantle_rust_cache_socket: Some(std::path::PathBuf::from(
            "/run/mantle-rust-cache/daemon.sock",
        )),
        mantle_rust_cache_service_active: Some(true),
        mantle_cas_http_health: Some(Ok("100.110.43.11:7780".to_owned())),
        kiln_fleet_binary: Some(std::path::PathBuf::from(
            "/run/current-system/sw/bin/kiln-fleet",
        )),
        kiln_fleet_url: Some("http://127.0.0.1:8095".to_owned()),
        kiln_fleet_reachable: Some(Ok("HTTP 200 at http://127.0.0.1:8095/v1/snapshot".to_owned())),
        branchfs_binary: Some(std::path::PathBuf::from(
            "/run/current-system/sw/bin/kiln-branchfs-fuse",
        )),
        fuse_device_present: true,
    };

    let checks = super::core::evaluate_factory_probes(&facts, super::core::FactoryProbePolicy::Strict);
    assert_eq!(checks.len(), 6);
    assert!(
        checks
            .iter()
            .all(|check| check.severity == super::CheckSeverity::Ok),
        "expected all Ok checks, got {checks:?}"
    );

    let report = super::report::evaluate(checks);
    assert!(report.is_ok);
    assert_eq!(super::core::exit_code_for(&report), 0);

    let summary = super::core::render_diagnostic_summary(&report);
    assert!(summary.contains("[ok] factory.mantle.store:"), "{summary}");
    assert!(
        summary.contains("[ok] factory.mantle_cas_http: mantle-cas-http :7780 healthy"),
        "{summary}"
    );
    assert!(summary.contains("status: ok (ok=6 warn=0 error=0)"), "{summary}");

    let json = super::report::render_json(&report)?;
    let decoded: super::Report =
        serde_json::from_str(&json).map_err(|error| error.to_string())?;
    assert_eq!(decoded, report);
    Ok(())
}

#[test]
fn factory_probe_evaluator_flags_degraded_strict_and_unreachable_fleet() -> Result<(), String> {
    let facts = super::core::FactoryProbeFacts {
        mantle_binary: Some(std::path::PathBuf::from("/usr/bin/mantle")),
        mantle_store_prefix: std::path::PathBuf::from("/mantle/store"),
        mantle_store_exists: false,
        mantle_store_writable: false,
        mantle_rust_cache_socket: None,
        mantle_rust_cache_service_active: Some(false),
        mantle_cas_http_health: Some(Err("127.0.0.1:7780: connection refused".to_owned())),
        kiln_fleet_binary: None,
        kiln_fleet_url: Some("http://127.0.0.1:8095".to_owned()),
        kiln_fleet_reachable: Some(Err("connection refused".to_owned())),
        branchfs_binary: Some(std::path::PathBuf::from("/usr/bin/kiln-branchfs-fuse")),
        fuse_device_present: false,
    };

    let checks = super::core::evaluate_factory_probes(&facts, super::core::FactoryProbePolicy::Strict);
    let report = super::report::evaluate(checks);
    assert!(!report.is_ok);
    assert_eq!(super::core::exit_code_for(&report), 1);

    for expected_error in [
        "factory.mantle.store",
        "factory.mantle_rust_cache",
        "factory.kiln_fleet",
        "factory.branchfs",
    ] {
        assert!(
            report.checks.iter().any(|check| {
                check.name == expected_error && check.severity == super::CheckSeverity::Error
            }),
            "expected Error for {expected_error}, got {:?}",
            report.checks
        );
    }
    assert!(
        report.checks.iter().any(|check| {
            check.name == "factory.mantle_cas_http"
                && check.severity == super::CheckSeverity::Warning
        }),
        "expected advisory Warning for factory.mantle_cas_http, got {:?}",
        report.checks
    );

    let summary = super::core::render_diagnostic_summary(&report);
    assert!(
        summary.contains("status: failed (ok=1 warn=1 error=4)"),
        "{summary}"
    );
    let json = super::report::render_json(&report)?;
    let parsed: serde_json::Value =
        serde_json::from_str(&json).map_err(|error| error.to_string())?;
    assert_eq!(
        parsed.get("ok").and_then(serde_json::Value::as_bool),
        Some(false)
    );
    Ok(())
}

#[test]
fn unix_socket_detection_accepts_real_socket_and_rejects_regular_files() -> Result<(), String> {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|err| err.to_string())?
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "kiln-doctor-sock-{}-{unique}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).map_err(|err| err.to_string())?;

    let regular_file = dir.join("not-a-socket.sock");
    std::fs::write(&regular_file, b"plain file").map_err(|err| err.to_string())?;
    assert!(
        !super::is_unix_socket(&regular_file),
        "regular file must not be treated as a Unix socket"
    );

    let missing_path = dir.join("missing.sock");
    assert!(!super::is_unix_socket(&missing_path));

    let sock_path = dir.join("daemon.sock");
    let _listener =
        std::os::unix::net::UnixListener::bind(&sock_path).map_err(|err| err.to_string())?;
    assert!(
        super::is_unix_socket(&sock_path),
        "real Unix domain socket must be detected"
    );

    let found = super::find_mantle_rust_cache_socket(&[
        missing_path,
        regular_file.clone(),
        sock_path.clone(),
    ]);
    assert_eq!(found, Some(sock_path.clone()));

    let not_found = super::find_mantle_rust_cache_socket(&[regular_file]);
    assert_eq!(not_found, None);

    let candidates = super::core::resolve_mantle_rust_cache_socket_candidates(
        Some(std::path::Path::new("/custom/env.sock")),
        Some(std::path::Path::new("/custom/kiln.sock")),
    );
    assert_eq!(candidates.first(), Some(&std::path::PathBuf::from("/custom/env.sock")));
    assert_eq!(candidates.get(1), Some(&std::path::PathBuf::from("/custom/kiln.sock")));
    assert_eq!(
        candidates.get(2),
        Some(&std::path::PathBuf::from("/run/mantle-rust-cache/daemon.sock"))
    );

    drop(_listener);
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

#[test]
fn mantle_store_selection_supports_var_lib_fallback_and_env_overrides() {
    let (selected, exists) = super::core::select_mantle_store_prefix(None, None, |path| {
        path == std::path::Path::new("/var/lib/kiln-mantle/store")
    });
    assert_eq!(selected, std::path::PathBuf::from("/var/lib/kiln-mantle/store"));
    assert!(exists);

    let (selected_override, override_exists) = super::core::select_mantle_store_prefix(
        Some(std::path::Path::new("/custom/store-dir")),
        Some(std::path::Path::new("/custom/store")),
        |path| path == std::path::Path::new("/custom/store-dir"),
    );
    assert_eq!(
        selected_override,
        std::path::PathBuf::from("/custom/store-dir")
    );
    assert!(override_exists);

    let (selected_missing, missing_exists) =
        super::core::select_mantle_store_prefix(None, None, |_| false);
    assert_eq!(
        selected_missing,
        std::path::PathBuf::from(super::core::DEFAULT_MANTLE_STORE_PREFIX)
    );
    assert!(!missing_exists);
}

#[test]
fn cas_http_target_resolution_and_response_parsing_cover_positive_and_negative_cases() {
    let peers_json = r#"{
        "schema": "kiln.mantle-cas-peers.v1",
        "peers": [
            {
                "host": "britton-desktop",
                "address": "100.110.43.11",
                "cache_endpoint": "http://100.110.43.11:7780"
            },
            {
                "host": "aspen3",
                "address": "100.108.13.4",
                "cache_endpoint": "http://100.108.13.4:7780"
            }
        ]
    }"#;

    let targets =
        super::core::resolve_local_cas_http_targets(Some(peers_json), Some("britton-desktop"));
    assert_eq!(
        targets,
        vec![
            "100.110.43.11:7780".to_owned(),
            "127.0.0.1:7780".to_owned()
        ]
    );

    let fallback_targets =
        super::core::resolve_local_cas_http_targets(Some(peers_json), Some("unknown-host"));
    assert_eq!(fallback_targets, vec!["127.0.0.1:7780".to_owned()]);

    let malformed_targets =
        super::core::resolve_local_cas_http_targets(Some("{broken"), Some("britton-desktop"));
    assert_eq!(malformed_targets, vec!["127.0.0.1:7780".to_owned()]);

    assert!(
        super::core::parse_cas_health_response(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"status\":\"ok\"}"
        )
        .is_ok()
    );
    assert!(
        super::core::parse_cas_health_response("HTTP/1.1 503 Service Unavailable\r\n\r\n").is_err()
    );
    assert!(super::core::parse_cas_health_response("").is_err());
}

#[test]
fn cas_http_tcp_probe_distinguishes_healthy_and_unhealthy_endpoints() -> Result<(), String> {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let ok_listener = TcpListener::bind("127.0.0.1:0").map_err(|err| err.to_string())?;
    let ok_addr = ok_listener.local_addr().map_err(|err| err.to_string())?;
    let ok_server = std::thread::spawn(move || {
        if let Ok((mut stream, _)) = ok_listener.accept() {
            let mut req = [0_u8; 256];
            let _ = stream.read(&mut req);
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"status\":\"ok\"}",
            );
        }
    });

    let ok_result = super::probe_cas_http_health_targets(
        &[ok_addr.to_string()],
        std::time::Duration::from_millis(250),
    );
    assert_eq!(ok_result, Ok(ok_addr.to_string()));
    let _ = ok_server.join();

    let err_listener = TcpListener::bind("127.0.0.1:0").map_err(|err| err.to_string())?;
    let err_addr = err_listener.local_addr().map_err(|err| err.to_string())?;
    let err_server = std::thread::spawn(move || {
        if let Ok((mut stream, _)) = err_listener.accept() {
            let mut req = [0_u8; 256];
            let _ = stream.read(&mut req);
            let _ = stream.write_all(b"HTTP/1.1 503 Service Unavailable\r\n\r\n");
        }
    });

    let err_result = super::probe_cas_http_health_targets(
        &[err_addr.to_string()],
        std::time::Duration::from_millis(250),
    );
    assert!(err_result.is_err(), "503 response must fail health probe");
    let _ = err_server.join();
    Ok(())
}
