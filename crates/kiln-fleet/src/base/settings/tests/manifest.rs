fn valid_inventory_json() -> String {
    serde_json::json!({
        "schema": "kiln.fleet-inventory.v1",
        "executable": "/run/current-system/sw/bin/hc",
        "session": "kiln",
        "environment": {
            "home": "/home/brittonr",
            "path": "/run/current-system/sw/bin"
        },
        "machines": [{
            "label": "britton-desktop",
            "worktree_root": "/home/brittonr/.local/state/worktrees",
            "repositories": {
                "OnixResearch/kiln": "/home/brittonr/git/OnixResearch/kiln"
            },
            "agents": [{
                "kind": "omp",
                "slots": 2
            }]
        }]
    })
    .to_string()
}

#[test]
fn cairn_roots_and_cairn_executable_validate_strictly() -> Result<(), String> {
    let mut positive = super::document();
    super::set(
        &mut positive,
        "/cairn_roots",
        serde_json::json!({ "onixresearch/kiln": "/home/brittonr/git/OnixResearch/kiln" }),
    );
    super::set(
        &mut positive,
        "/cairn_executable",
        serde_json::json!("/run/current-system/sw/bin/cairn"),
    );
    let parsed = super::parse(&positive)?;
    assert_eq!(
        parsed.cairn_roots.get("onixresearch/kiln"),
        Some(&std::path::PathBuf::from(
            "/home/brittonr/git/OnixResearch/kiln"
        ))
    );
    assert_eq!(
        parsed.cairn_executable,
        Some(std::path::PathBuf::from("/run/current-system/sw/bin/cairn"))
    );

    assert!(super::is_refused(|value| super::set(
        value,
        "/cairn_roots",
        serde_json::json!({ "OnixResearch/kiln": "/home/brittonr/git/OnixResearch/kiln" })
    )));
    assert!(super::is_refused(|value| super::set(
        value,
        "/cairn_roots",
        serde_json::json!({ "onixresearch/kiln": "relative/kiln" })
    )));
    assert!(super::is_refused(|value| super::set(
        value,
        "/cairn_roots",
        serde_json::json!({ "../evil": "/home/brittonr/git/OnixResearch/kiln" })
    )));
    assert!(super::is_refused(|value| super::set(
        value,
        "/cairn_executable",
        serde_json::json!("cairn")
    )));
    Ok(())
}

#[test]
fn validate_bundle_accepts_full_build_time_bundle() -> Result<(), String> {
    let mut cfg = super::document();
    super::set(
        &mut cfg,
        "/herdr_core",
        serde_json::json!({
            "socket": "/run/kiln/core.sock",
            "version": "0.1.19",
            "hosts": { "britton-desktop": "", "aspen3": "aspen3" }
        }),
    );
    super::set(
        &mut cfg,
        "/cairn_roots",
        serde_json::json!({
            "onixresearch/kiln": "/home/brittonr/git/OnixResearch/kiln",
            "onixresearch/kiln-cockpit-gui": "/home/brittonr/git/OnixResearch/kiln-cockpit-gui"
        }),
    );
    let cfg_bytes = serde_json::to_vec(&cfg).map_err(|error| error.to_string())?;
    let inv_json = valid_inventory_json();
    let enr_bytes = serde_json::to_vec(&serde_json::json!({
        "repositories": ["OnixResearch/kiln", "OnixResearch/kiln-cockpit-gui"],
        "actors": ["britton-desktop", "aspen3"]
    }))
    .map_err(|error| error.to_string())?;

    let report =
        super::super::validate_config_bundle(&cfg_bytes, Some(&inv_json), Some(&enr_bytes), true)?;
    assert!(report.ok);
    assert!(report.valid);
    assert_eq!(report.machine, "britton-desktop");
    assert_eq!(report.peers, 1);
    assert_eq!(report.cairn_roots, 2);
    assert_eq!(report.herdr_core_version.as_deref(), Some("0.1.19"));
    assert_eq!(report.inventory_machines, Some(1));
    assert_eq!(report.enrollment_repositories, Some(2));
    assert_eq!(report.enrollment_actors, Some(2));
    assert!(report.skip_path_existence);
    Ok(())
}

#[test]
fn validate_bundle_rejects_bad_herdr_core_cairn_roots_inventory_and_enrollment()
-> Result<(), String> {
    let mut bad_hc = super::document();
    super::set(
        &mut bad_hc,
        "/herdr_core",
        serde_json::json!({
            "socket": "/run/kiln/core.sock",
            "version": "0.2.0",
            "hosts": { "britton-desktop": "" }
        }),
    );
    let bad_hc_bytes = serde_json::to_vec(&bad_hc).map_err(|error| error.to_string())?;
    assert!(super::super::validate_config_bundle(&bad_hc_bytes, None, None, true).is_err());

    for bad_roots in [
        serde_json::json!({ "OnixResearch/kiln": "/home/brittonr/git/OnixResearch/kiln" }),
        serde_json::json!({ "onixresearch/kiln": "relative/checkout" }),
        serde_json::json!({ "onixresearch/kiln": "/var/lib/../etc" }),
        serde_json::json!({ "bad-repo-no-slash": "/var/lib/kiln" }),
    ] {
        let mut bad_cfg = super::document();
        super::set(&mut bad_cfg, "/cairn_roots", bad_roots);
        let bytes = serde_json::to_vec(&bad_cfg).map_err(|error| error.to_string())?;
        assert!(super::super::validate_config_bundle(&bytes, None, None, true).is_err());
    }

    let valid_cfg_bytes =
        serde_json::to_vec(&super::document()).map_err(|error| error.to_string())?;
    for bad_inv in [
        "{not-json",
        r#"{"schema":"wrong.v1","executable":"/bin/hc","session":"kiln","environment":{"home":"/h","path":"/bin"},"machines":[]}"#,
        r#"{"schema":"kiln.fleet-inventory.v1","executable":"relative/hc","session":"kiln","environment":{"home":"/h","path":"/bin"},"machines":[]}"#,
    ] {
        assert!(
            super::super::validate_config_bundle(&valid_cfg_bytes, Some(bad_inv), None, true)
                .is_err(),
            "expected bad inventory refusal for {bad_inv}"
        );
    }
    for bad_enr in [
        br#"{not-json"#.as_slice(),
        br#"{"repositories":["OnixResearch/kiln"],"actors":["op"],"extra":1}"#.as_slice(),
        br#"{"repositories":["not-a-repo"],"actors":["op"]}"#.as_slice(),
        br#"{"repositories":["../evil"],"actors":["op"]}"#.as_slice(),
        br#"{"repositories":["OnixResearch/kiln"],"actors":[""]}"#.as_slice(),
        br#"{"repositories":["OnixResearch/kiln"],"actors":["bad actor"]}"#.as_slice(),
    ] {
        assert!(
            super::super::validate_config_bundle(&valid_cfg_bytes, None, Some(bad_enr), true)
                .is_err(),
            "expected bad enrollment refusal"
        );
    }
    Ok(())
}

#[test]
fn check_files_reads_bundle_without_requiring_runtime_state_dirs() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let cfg_path = dir.path().join("fleet.json");
    let inv_path = dir.path().join("inventory.json");
    let enr_path = dir.path().join("enrollment.json");

    let mut cfg = super::document();
    super::set(
        &mut cfg,
        "/cairn_roots",
        serde_json::json!({ "onixresearch/kiln": "/nonexistent/sandbox/kiln" }),
    );
    std::fs::write(
        &cfg_path,
        serde_json::to_vec(&cfg).map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())?;
    std::fs::write(&inv_path, valid_inventory_json()).map_err(|error| error.to_string())?;
    std::fs::write(
        &enr_path,
        br#"{"repositories":["OnixResearch/kiln"],"actors":["britton-desktop"]}"#,
    )
    .map_err(|error| error.to_string())?;

    let report =
        super::super::check_config_files(&cfg_path, Some(&inv_path), Some(&enr_path), true)?;
    assert!(report.ok);
    assert_eq!(report.cairn_roots, 1);
    assert_eq!(report.inventory_machines, Some(1));
    assert_eq!(report.enrollment_repositories, Some(1));

    let missing = dir.path().join("missing-inventory.json");
    assert!(super::super::check_config_files(&cfg_path, Some(&missing), None, true).is_err());
    Ok(())
}

// r[verify kiln.eco.fleet.nickel_eval.bounded_diag]
// r[verify kiln.eco.fleet.nickel_export]
// r[verify kiln.eco.fleet.nickel_export.stale_fixture]
#[test]
fn nickel_export_manifest_verifies_fleet_fixture_and_rejects_drift_and_deep_nesting()
-> Result<(), String> {
    let fleet_fixture_bytes = include_bytes!("../../../../tests/fixtures/fleet.json");
    let source_ncl = b"{ schema = \"kiln.fleet.v1\", machine = \"britton-desktop\" }\n";
    let verified = super::super::build_fleet_export_manifest(
        "config/fleet.ncl",
        source_ncl,
        "crates/kiln-fleet/tests/fixtures/fleet.json",
        fleet_fixture_bytes,
        "nickel-1.15.0",
    )?;
    let checked_in = verified.as_wire().clone();

    // Positive: exact fixture matches checked-in manifest.
    super::super::verify_fleet_export_freshness(
        checked_in.clone(),
        "config/fleet.ncl",
        source_ncl,
        "crates/kiln-fleet/tests/fixtures/fleet.json",
        fleet_fixture_bytes,
        "nickel-1.15.0",
    )?;

    // Negative: hand-edited / stale exported JSON fails closed.
    let mut drifted_fixture = fleet_fixture_bytes.to_vec();
    drifted_fixture.push(b' ');
    assert!(
        super::super::verify_fleet_export_freshness(
            checked_in.clone(),
            "config/fleet.ncl",
            source_ncl,
            "crates/kiln-fleet/tests/fixtures/fleet.json",
            &drifted_fixture,
            "nickel-1.15.0",
        )
        .is_err()
    );

    // Negative: tampered manifest identity fails closed on integrity check.
    let mut tampered = checked_in;
    tampered.manifest_identity =
        "b3:0000000000000000000000000000000000000000000000000000000000000000".to_owned();
    assert!(
        super::super::verify_fleet_export_freshness(
            tampered,
            "config/fleet.ncl",
            source_ncl,
            "crates/kiln-fleet/tests/fixtures/fleet.json",
            fleet_fixture_bytes,
            "nickel-1.15.0",
        )
        .is_err()
    );

    // Negative: deeply nested recursive JSON input fails closed before deserialization.
    let mut deeply_nested = Vec::new();
    for _ in 0..=super::super::MAX_CONFIG_JSON_DEPTH {
        deeply_nested.push(b'[');
    }
    for _ in 0..=super::super::MAX_CONFIG_JSON_DEPTH {
        deeply_nested.push(b']');
    }
    assert!(super::super::admit_bounded_config_json(&deeply_nested).is_err());

    // Negative: oversized config JSON fails closed.
    let oversized = vec![b' '; usize::try_from(super::super::MAX_CONFIG_BYTES).unwrap_or(0) + 1];
    assert!(super::super::admit_bounded_config_json(&oversized).is_err());
    Ok(())
}
