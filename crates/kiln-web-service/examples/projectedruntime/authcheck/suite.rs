fn read(target: &str, is_denied: bool) -> serde_json::Value {
    serde_json::json!({"probe": "read", "target": target, "denied": is_denied})
}

// r[verify kiln.source.projection.runtime.scenario.confined]
#[test]
fn only_the_complete_expected_probe_set_qualifies() {
    let denied = read("/host/checkout", true);
    let allowed = read("/workspace/Cargo.toml", false);
    let unix = serde_json::json!({"probe": "unix", "target": "/host/sock", "denied": true});
    let granted =
        serde_json::json!({"probe": "granted_write", "target": "src/lib.rs", "written": true});
    let expected = vec![
        denied.clone(),
        allowed.clone(),
        unix.clone(),
        granted.clone(),
    ];
    let observed = vec![&denied, &allowed, &unix, &granted];
    assert_eq!(
        super::super::types::probe_difference(&expected, &observed),
        (vec![], vec![])
    );
    assert_eq!(
        super::super::types::probe_difference(&expected, &[&denied]),
        (vec![allowed.clone(), unix.clone(), granted.clone()], vec![])
    );
    let escaped = read("/host/checkout", false);
    assert_eq!(
        super::super::types::probe_difference(&expected, &[&escaped, &allowed, &unix, &granted]),
        (vec![denied.clone()], vec![escaped])
    );
    assert_eq!(
        super::super::types::probe_difference(
            &expected,
            &[&denied, &allowed, &unix, &granted, &unix]
        ),
        (vec![], vec![unix])
    );
}

// r[verify kiln.source.projection.runtime.scenario.qualified]
#[test]
fn the_beta_build_must_fail_for_its_missing_source() {
    let missing = "error: couldn't read `/workspace/projects/beta/src/../../alpha/assets/banner.txt`: No such file or directory (os error 2)\n --> src/lib.rs:7:28\nerror: could not compile `beta` (lib) due to 1 previous error\n";
    assert!(super::super::types::command_qualified(
        "beta-tests",
        Some(101),
        Some(missing)
    ));
    let compile = "error[E0425]: cannot find value `VERSION` in crate `proto`\nerror: could not compile `beta` (lib) due to 1 previous error\n";
    let toolchain = "error: toolchain '1.97.1-x86_64-unknown-linux-gnu' is not installed\n";
    for tail in [Some(compile), Some(toolchain), None] {
        assert!(
            !super::super::types::command_qualified("beta-tests", Some(101), tail),
            "{tail:?}"
        );
    }
    assert!(!super::super::types::command_qualified(
        "beta-tests",
        None,
        Some(missing)
    ));
    assert!(!super::super::types::command_qualified(
        "beta-tests",
        Some(0),
        Some(missing)
    ));
    assert!(super::super::types::command_qualified(
        "alpha-tests",
        Some(0),
        None
    ));
    assert!(!super::super::types::command_qualified(
        "alpha-tests",
        None,
        None
    ));
    assert!(!super::super::types::command_qualified(
        "alpha-tests",
        Some(1),
        None
    ));
}

// r[verify kiln.source.projection.runtime.scenario.qualified]
#[test]
fn a_refusal_qualifies_only_observed_and_for_its_reason() {
    let refusal = |exit: serde_json::Value, stderr: &str| {
        serde_json::json!({
            "case": "local_operator",
            "reason": "projection-requires-operator",
            "outcome": {"exit": exit, "stdout": "", "stderr": stderr}
        })
    };
    assert!(super::super::types::refusal_qualified(&refusal(
        serde_json::json!(2),
        "kiln-lattice-dispatch: projection-requires-operator: …; nothing was dispatched"
    )));
    assert!(!super::super::types::refusal_qualified(&refusal(
        serde_json::json!(2),
        "kiln-lattice-dispatch: the plan pins a projected workspace and requires its route; nothing was dispatched"
    )));
    assert!(!super::super::types::refusal_qualified(&refusal(
        serde_json::Value::Null,
        "projection-requires-operator"
    )));
    assert!(!super::super::types::refusal_qualified(&refusal(
        serde_json::json!(0),
        "projection-requires-operator"
    )));
    assert!(!super::super::types::refusal_qualified(
        &serde_json::json!({"case": "flat", "exit": 2, "stderr": "projection-requires-operator"})
    ));
}

// r[verify kiln.source.projection.runtime.scenario.qualified]
#[test]
fn only_a_projection_enabled_verified_profile_qualifies() {
    let verified = |is_enabled: bool| {
        serde_json::json!({
            "schema": super::super::types::AUTHORITY_CONFIG_SCHEMA,
            "profile": {
                "verified_ucan": {
                    "audience": "did:example:kiln",
                    "projection_enabled": is_enabled
                }
            }
        })
    };
    assert!(super::super::types::enables_projection(&verified(true)));
    assert!(!super::super::types::enables_projection(&verified(false)));
    assert!(!super::super::types::enables_projection(
        &serde_json::json!({
            "schema": super::super::types::AUTHORITY_CONFIG_SCHEMA,
            "profile": {"local_operator": {"operator": "operator"}}
        })
    ));
    assert!(!super::super::types::enables_projection(
        &serde_json::json!({
            "schema": super::super::types::AUTHORITY_CONFIG_SCHEMA,
            "profile": "absent"
        })
    ));
    let mut other = verified(true);
    if let Some(fields) = other.as_object_mut() {
        fields.insert(
            "schema".into(),
            serde_json::json!("kiln.implementation-authority-config.v0"),
        );
    }
    assert!(!super::super::types::enables_projection(&other));
}

#[test]
fn negative_source_authority_checks_all_pass() -> super::super::types::Result {
    let repo = kiln_core::types::ContentId::from_blake3_hex(
        blake3::hash(b"projected-runtime-repo").to_hex().to_string(),
    )
    .map_err(|e| e.message)?;
    let rev = kiln_core::types::ExternalRef::new("git", "commit", &"a".repeat(40))
        .map_err(|e| e.message)?;
    let binding =
        kiln_core::types::ContentId::from_blake3_hex(blake3::hash(b"binding").to_hex().to_string())
            .map_err(|e| e.message)?;
    let fence = kiln_core::projection::authority::AttemptFence {
        attempt: kiln_core::types::ContentId::from_blake3_hex(
            blake3::hash(b"attempt").to_hex().to_string(),
        )
        .map_err(|e| e.message)?,
        fence: 1,
    };
    let current = kiln_core::projection::authority::SourceCurrentness {
        generation: kiln_adapter_basalt::test_support::GENERATION,
        revocation_generation: 0,
        snapshot: kiln_core::projection::authority::SnapshotObservation {
            revision: rev.clone(),
            ref_name: None,
            previous: None,
            fast_forward: false,
        },
        attempt: kiln_core::implementation::authority::AttemptCurrentness::Current,
    };
    let checks = super::verify_negative_source_authority(&repo, &rev, &binding, &fence, &current);
    assert_eq!(checks.len(), 3);
    assert!(
        checks
            .iter()
            .all(|c| c.get("ok").and_then(serde_json::Value::as_bool) == Some(true)),
        "{checks:?}"
    );
    Ok(())
}
