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
        mantle_store_prefix: std::path::PathBuf::from("/mantle/store"),
        mantle_store_exists: true,
        mantle_store_writable: true,
        mantle_rust_cache_socket: Some(std::path::PathBuf::from(
            "/run/mantle-rust-cache/cache.sock",
        )),
        mantle_rust_cache_service_active: Some(true),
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
    assert_eq!(checks.len(), 5);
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
    assert!(summary.contains("status: ok (ok=5 warn=0 error=0)"), "{summary}");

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

    let summary = super::core::render_diagnostic_summary(&report);
    assert!(
        summary.contains("status: failed (ok=1 warn=0 error=4)"),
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
