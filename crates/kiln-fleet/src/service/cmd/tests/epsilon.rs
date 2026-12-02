//! Unit tests for `check-config` parsing and end-to-end exit codes.

#[test]
fn parses_check_config_options_and_rejects_invalid() {
    let parsed = super::super::decode::options::parse_check_config(&super::args(&[
        "--config",
        "/etc/kiln/fleet.json",
        "--inventory",
        "/etc/kiln/inventory.json",
        "--enrollment",
        "/etc/kiln/enrollment.json",
        "--skip-path-existence",
    ]));
    assert_eq!(
        parsed,
        Ok(super::super::args::CheckConfigOptions {
            config: std::path::PathBuf::from("/etc/kiln/fleet.json"),
            inventory: Some(std::path::PathBuf::from("/etc/kiln/inventory.json")),
            enrollment: Some(std::path::PathBuf::from("/etc/kiln/enrollment.json")),
            should_skip_path_existence: true,
        })
    );

    let minimal = super::super::decode::options::parse_check_config(&super::args(&[
        "--config",
        "/etc/kiln/fleet.json",
    ]));
    assert_eq!(
        minimal,
        Ok(super::super::args::CheckConfigOptions {
            config: std::path::PathBuf::from("/etc/kiln/fleet.json"),
            inventory: None,
            enrollment: None,
            should_skip_path_existence: false,
        })
    );

    assert!(super::super::decode::options::parse_check_config(&super::args(&[])).is_err());
    assert!(
        super::super::decode::options::parse_check_config(&super::args(&["--config"])).is_err()
    );
    assert!(
        super::super::decode::options::parse_check_config(&super::args(&[
            "--config",
            "/a.json",
            "--skip-path-existence",
            "--skip-path-existence",
        ]))
        .is_err()
    );
    assert!(
        super::super::decode::options::parse_check_config(&super::args(&[
            "--config", "/a.json", "--bogus",
        ]))
        .is_err()
    );
}

fn write_check_config_fixtures(dir: &std::path::Path) -> (String, String, String) {
    let cfg_path = dir.join("fleet.json");
    let inv_path = dir.join("inventory.json");
    let enr_path = dir.join("enrollment.json");

    let mut cfg = crate::config::tests_fixture_for_cli();
    if let Some(obj) = cfg.as_object_mut() {
        obj.insert(
            "cairn_roots".into(),
            serde_json::json!({ "onixresearch/kiln": "/nonexistent/sandbox/kiln" }),
        );
    }
    std::fs::write(
        &cfg_path,
        serde_json::to_vec(&cfg).unwrap_or_else(|error| unreachable!("{error}")),
    )
    .unwrap_or_else(|error| unreachable!("{error}"));
    std::fs::write(
        &inv_path,
        serde_json::json!({
            "schema": "kiln.fleet-inventory.v1",
            "executable": "/run/current-system/sw/bin/hc",
            "session": "kiln",
            "environment": { "home": "/home/kiln", "path": "/run/current-system/sw/bin" },
            "machines": [{
                "label": "britton-desktop",
                "worktree_root": "/home/kiln/worktrees",
                "repositories": { "OnixResearch/kiln": "/home/kiln/kiln" },
                "agents": [{ "kind": "omp", "slots": 1 }]
            }]
        })
        .to_string(),
    )
    .unwrap_or_else(|error| unreachable!("{error}"));
    std::fs::write(
        &enr_path,
        br#"{"repositories":["OnixResearch/kiln"],"actors":["britton-desktop"]}"#,
    )
    .unwrap_or_else(|error| unreachable!("{error}"));

    (
        cfg_path.to_string_lossy().into_owned(),
        inv_path.to_string_lossy().into_owned(),
        enr_path.to_string_lossy().into_owned(),
    )
}

#[test]
fn validates_check_config_end_to_end_exit_codes() {
    let dir = tempfile::tempdir().unwrap_or_else(|error| unreachable!("{error}"));
    let (cfg_s, inv_s, enr_s) = write_check_config_fixtures(dir.path());
    assert_eq!(
        super::super::main_with(&super::args(&[
            "check-config",
            "--config",
            &cfg_s,
            "--inventory",
            &inv_s,
            "--enrollment",
            &enr_s,
            "--skip-path-existence",
        ])),
        super::super::EXIT_OK
    );

    let bad_enr = dir.path().join("bad-enrollment.json");
    std::fs::write(&bad_enr, br#"{"repositories":["bad"],"actors":[]}"#)
        .unwrap_or_else(|error| unreachable!("{error}"));
    let bad_enr_s = bad_enr.to_string_lossy().into_owned();
    assert_eq!(
        super::super::main_with(&super::args(&[
            "check-config",
            "--config",
            &cfg_s,
            "--enrollment",
            &bad_enr_s,
            "--skip-path-existence",
        ])),
        super::super::EXIT_REFUSED
    );

    assert_eq!(
        super::super::main_with(&super::args(&["check-config"])),
        super::super::EXIT_USAGE
    );
}
