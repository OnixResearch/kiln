#[test]
fn console_url_validation_accepts_clean_http_urls_and_refuses_injection() {
    for (raw, expected) in [
        (
            "https://britton-desktop.bison-tailor.ts.net:9443",
            "https://britton-desktop.bison-tailor.ts.net:9443/cockpit/",
        ),
        (
            "https://britton-desktop.bison-tailor.ts.net:9443/",
            "https://britton-desktop.bison-tailor.ts.net:9443/cockpit/",
        ),
        (
            "http://127.0.0.1:8080/kiln/",
            "http://127.0.0.1:8080/kiln/cockpit/",
        ),
        ("http://[::1]:8080", "http://[::1]:8080/cockpit/"),
    ] {
        assert_eq!(
            super::super::fleet_console_target(raw).as_deref(),
            Ok(expected),
            "{raw}"
        );
        let mut value = super::document();
        super::set(&mut value, "/console_url", serde_json::json!(raw));
        assert!(super::parse(&value).is_ok(), "{raw}");
    }

    let oversized = format!(
        "https://example.com/{}",
        "a".repeat(super::super::MAX_CONSOLE_URL_BYTES)
    );
    for bad in [
        "",
        " ",
        "https://",
        "https:///fleet",
        "javascript:alert(1)",
        "ftp://example.com",
        "https://example.com\r\nX-Injected: 1",
        "https://example.com\n",
        "https://example.com/a b",
        "https://user@example.com",
        "https://:8080",
        "https://example.com/?x=1",
        "https://example.com/#frag",
        "https://example.com/<script>",
        &oversized,
    ] {
        assert!(super::super::validate_console_url(bad).is_err(), "{bad:?}");
        assert!(
            super::is_refused(|value| super::set(value, "/console_url", serde_json::json!(bad))),
            "{bad:?}"
        );
    }
}

#[test]
fn repository_scan_roots_are_optional_bounded_and_absolute() -> Result<(), String> {
    let mut positive = super::document();
    super::set(
        &mut positive,
        "/repository_scan_roots",
        serde_json::json!(["/home/brittonr/git", "/var/lib/kiln/repos"]),
    );
    let parsed = super::parse(&positive)?;
    assert_eq!(parsed.repository_scan_roots.len(), 2);

    assert!(super::is_refused(|value| super::set(
        value,
        "/repository_scan_roots",
        serde_json::json!(["relative/path"])
    )));
    assert!(super::is_refused(|value| super::set(
        value,
        "/repository_scan_roots",
        serde_json::json!(["/home/../etc"])
    )));
    let too_many: Vec<String> = (0..=super::super::MAX_REPOSITORY_SCAN_ROOTS)
        .map(|i| format!("/tmp/scan-{i}"))
        .collect();
    assert!(super::is_refused(|value| super::set(
        value,
        "/repository_scan_roots",
        serde_json::json!(too_many)
    )));
    Ok(())
}

#[test]
fn static_disruption_budgets_and_taints_validate_cleanly() -> Result<(), String> {
    let mut positive = super::document();
    super::set(
        &mut positive,
        "/disruption_budgets",
        serde_json::json!([{
            "name": "gpu-fleet",
            "hosts": ["aspen3"],
            "max_unavailable": 1
        }]),
    );
    super::set(
        &mut positive,
        "/taints",
        serde_json::json!({
            "aspen3": [{ "key": "gpu", "value": "nvidia", "effect": "NoSchedule" }]
        }),
    );
    let parsed = super::parse(&positive)?;
    assert_eq!(parsed.disruption_budgets.len(), 1);
    assert_eq!(parsed.taints.get("aspen3").map(Vec::len), Some(1));

    assert!(super::is_refused(|value| super::set(
        value,
        "/disruption_budgets",
        serde_json::json!([{ "name": "bad-host", "hosts": ["unknown-box"], "max_unavailable": 1 }])
    )));
    assert!(super::is_refused(|value| super::set(
        value,
        "/disruption_budgets",
        serde_json::json!([
            { "name": "dup", "hosts": ["aspen3"], "max_unavailable": 1 },
            { "name": "dup", "hosts": ["aspen3"], "max_unavailable": 1 }
        ])
    )));
    assert!(super::is_refused(|value| super::set(
        value,
        "/disruption_budgets",
        serde_json::json!([{ "name": "empty", "hosts": [], "max_unavailable": 1 }])
    )));
    assert!(super::is_refused(|value| super::set(
        value,
        "/taints",
        serde_json::json!({ "ghost": [{ "key": "gpu", "effect": "NoSchedule" }] })
    )));
    assert!(super::is_refused(|value| super::set(
        value,
        "/taints",
        serde_json::json!({ "aspen3": [{ "key": "", "effect": "NoSchedule" }] })
    )));
    Ok(())
}

#[test]
fn workload_identity_overrides_are_optional_and_validated() -> Result<(), String> {
    let mut positive = super::document();
    super::set(
        &mut positive,
        "/workload_identity_key_path",
        serde_json::json!("/var/lib/kiln/workload-identity-keys.json"),
    );
    super::set(
        &mut positive,
        "/workload_identity_issuer",
        serde_json::json!("https://kiln.internal:8095"),
    );
    super::set(
        &mut positive,
        "/workload_identity_audiences",
        serde_json::json!(["kiln-deploy", "nix-cache"]),
    );
    let parsed = super::parse(&positive)?;
    assert_eq!(
        parsed.workload_identity_key_path,
        Some(std::path::PathBuf::from(
            "/var/lib/kiln/workload-identity-keys.json"
        ))
    );
    assert_eq!(
        parsed.workload_identity_issuer.as_deref(),
        Some("https://kiln.internal:8095")
    );
    assert_eq!(
        parsed.workload_identity_audiences,
        vec!["kiln-deploy".to_owned(), "nix-cache".to_owned()]
    );

    assert!(super::is_refused(|value| super::set(
        value,
        "/workload_identity_key_path",
        serde_json::json!("relative/keys.json")
    )));
    assert!(super::is_refused(|value| super::set(
        value,
        "/workload_identity_issuer",
        serde_json::json!("not-a-url")
    )));
    assert!(super::is_refused(|value| super::set(
        value,
        "/workload_identity_audiences",
        serde_json::json!([""])
    )));
    Ok(())
}

#[test]
fn live_sdlc_control_fields_are_optional_and_validated() -> Result<(), String> {
    let base = super::parse(&super::document())?;
    assert!(!base.autonomous_reconcile);
    assert!(!base.auto_remediate);
    assert!(!base.autonomous_rollout_enabled);
    assert_eq!(base.autonomous_rollout_checkout, None);
    assert_eq!(
        base.speculative_admission_mode,
        kiln_fleet_core::live_policy::SpeculativeAdmissionMode::DryRunPlanOnly
    );
    assert_eq!(base.wal_mode, None);
    assert_eq!(base.autoscale_state_dir, None);
    assert!(base.cloud_hypervisor_endpoints.is_empty());
    assert!(base.active_move);
    assert_eq!(base.lattice_reconnect_endpoint, None);
    assert!(base.aspen_placement_voters.is_empty());
    assert_eq!(base.source_path, None);

    let mut positive = super::document();
    super::set(
        &mut positive,
        "/autonomous_reconcile",
        serde_json::json!(true),
    );
    super::set(&mut positive, "/auto_remediate", serde_json::json!(true));
    super::set(
        &mut positive,
        "/autonomous_rollout_enabled",
        serde_json::json!(true),
    );
    super::set(
        &mut positive,
        "/autonomous_rollout_checkout",
        serde_json::json!("/var/lib/kiln/onix-core"),
    );
    super::set(
        &mut positive,
        "/speculative_admission_mode",
        serde_json::json!("admit_to_fleet_work"),
    );
    super::set(&mut positive, "/wal_mode", serde_json::json!(true));
    super::set(
        &mut positive,
        "/autoscale_state_dir",
        serde_json::json!("/var/lib/kiln/autoscale"),
    );
    super::set(
        &mut positive,
        "/cloud_hypervisor_endpoints",
        serde_json::json!([{
            "machine": "aspen3",
            "api_socket": "/run/cloud-hypervisor/aspen3.sock",
            "snapshot_dir": "/var/lib/kiln/snapshots",
            "max_slots": 4
        }]),
    );
    let parsed = super::parse(&positive)?;
    assert!(parsed.autonomous_reconcile);
    assert!(parsed.auto_remediate);
    assert!(parsed.autonomous_rollout_enabled);
    assert_eq!(
        parsed.autonomous_rollout_checkout,
        Some(std::path::PathBuf::from("/var/lib/kiln/onix-core"))
    );
    assert_eq!(
        parsed.speculative_admission_mode,
        kiln_fleet_core::live_policy::SpeculativeAdmissionMode::AdmitToFleetWork
    );
    assert_eq!(parsed.wal_mode, Some(true));
    assert_eq!(
        parsed.autoscale_state_dir,
        Some(std::path::PathBuf::from("/var/lib/kiln/autoscale"))
    );
    assert_eq!(parsed.cloud_hypervisor_endpoints.len(), 1);

    let mut enabled_without_checkout = super::document();
    super::set(
        &mut enabled_without_checkout,
        "/autonomous_rollout_enabled",
        serde_json::json!(true),
    );
    let parsed_without_checkout = super::parse(&enabled_without_checkout)?;
    assert!(parsed_without_checkout.autonomous_rollout_enabled);
    assert_eq!(parsed_without_checkout.autonomous_rollout_checkout, None);

    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let cfg_path = dir.path().join("fleet.json");
    let encoded = serde_json::to_vec(&positive).map_err(|error| error.to_string())?;
    std::fs::write(&cfg_path, encoded).map_err(|error| error.to_string())?;
    let loaded = super::super::FleetConfig::load(&cfg_path)?;
    assert_eq!(loaded.source_path, Some(cfg_path));
    assert_eq!(
        loaded.speculative_admission_mode,
        kiln_fleet_core::live_policy::SpeculativeAdmissionMode::AdmitToFleetWork
    );
    verify_invalid_sdlc_controls();
    Ok(())
}

fn verify_invalid_sdlc_controls() {
    for bad_checkout in [
        "",
        "relative/path",
        "/tmp/../etc",
        "/tmp/bad\0path",
        "/tmp/bad\npath",
    ] {
        assert!(
            super::is_refused(|value| super::set(
                value,
                "/autonomous_rollout_checkout",
                serde_json::json!(bad_checkout)
            )),
            "expected invalid autonomous_rollout_checkout refusal for {bad_checkout:?}"
        );
    }
    for bad_mode in [
        serde_json::json!(""),
        serde_json::json!("live"),
        serde_json::json!("AdmitToFleetWork"),
        serde_json::json!(true),
        serde_json::json!(42),
    ] {
        assert!(
            super::is_refused(|value| super::set(
                value,
                "/speculative_admission_mode",
                bad_mode.clone()
            )),
            "expected invalid speculative_admission_mode refusal for {bad_mode:?}"
        );
    }
    assert!(super::is_refused(|value| super::set(
        value,
        "/autoscale_state_dir",
        serde_json::json!("relative/autoscale")
    )));
    assert!(super::is_refused(|value| super::set(
        value,
        "/cloud_hypervisor_endpoints",
        serde_json::json!([{
            "machine": "aspen3",
            "api_socket": "relative.sock",
            "snapshot_dir": "/var/lib/kiln/snapshots",
            "max_slots": 4
        }])
    )));
    assert!(super::is_refused(|value| super::set(
        value,
        "/cloud_hypervisor_endpoints",
        serde_json::json!([
            {
                "machine": "aspen3",
                "api_socket": "/run/ch/a.sock",
                "snapshot_dir": "/var/lib/kiln/snapshots",
                "max_slots": 4
            },
            {
                "machine": "aspen3",
                "api_socket": "/run/ch/b.sock",
                "snapshot_dir": "/var/lib/kiln/snapshots",
                "max_slots": 4
            }
        ])
    )));
    for allowed_lattice in [
        "http://192.168.1.252:9436",
        "http://10.10.10.2:18080",
        "http://[fd6b:696c:6e00::1]:18080",
        "http://127.0.0.1:18080",
    ] {
        let mut doc = super::document();
        super::set(
            &mut doc,
            "/lattice_reconnect_endpoint",
            serde_json::json!(allowed_lattice),
        );
        assert!(
            super::parse(&doc).is_ok(),
            "expected Aspen-native lattice_reconnect_endpoint admission: {allowed_lattice}"
        );
    }
    #[cfg(unix)]
    {
        let mut doc = super::document();
        super::set(
            &mut doc,
            "/lattice_reconnect_endpoint",
            serde_json::json!("unix:///run/lattice/guest-reconnect.sock"),
        );
        assert!(super::parse(&doc).is_ok());
    }
    for bad_lattice in [
        "http://100.110.43.11:18080",
        "http://[fd7a:115c:a1e0::1]:18080",
        "http://aspen3.bison-tailor.ts.net:18080",
        "http://8.8.8.8:8099",
    ] {
        assert!(
            super::is_refused(|value| super::set(
                value,
                "/lattice_reconnect_endpoint",
                serde_json::json!(bad_lattice)
            )),
            "expected fail-closed lattice_reconnect_endpoint refusal for {bad_lattice}"
        );
    }
    assert!(super::is_refused(|value| super::set(
        value,
        "/aspen_placement_voters",
        serde_json::json!(["coord", "aspen3"])
    )));
}
