fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn verified_without_seeds() -> crate::support::harness::TestResult<crate::support::harness::Fixture>
{
    let directory = tempfile::tempdir()?;
    let root = directory.path();
    crate::support::harness::write_enrollment(root)?;
    let proofs = root.join("proofs");
    std::fs::create_dir_all(&proofs)?;
    let feed = root.join("revocations.json");
    std::fs::write(
        &feed,
        serde_json::json!({
            "schema": "kiln.implementation-authority-revocations.v1",
            "generation": 1,
            "observed_at_ms": kiln_fleet::log::now_ms(),
            "revoked": [],
        })
        .to_string(),
    )?;
    let issuer =
        kiln_adapter_basalt::test_support::did(kiln_adapter_basalt::test_support::ROOT_SEED);
    let authority = serde_json::json!({
        "schema": "kiln.implementation-authority-config.v1",
        "profile": { "verified_ucan": {
            "audience": kiln_adapter_basalt::test_support::AUDIENCE,
            "generation": kiln_adapter_basalt::test_support::GENERATION,
            "policy": "packaged",
            "trusted_roots": [issuer],
            "keys": [{
                "did": issuer,
                "ed25519": hex(&kiln_adapter_basalt::test_support::public_key(
                    kiln_adapter_basalt::test_support::ROOT_SEED,
                )),
            }],
            "proofs_dir": proofs,
            "revocation": { "path": feed, "max_age_ms": 600_000 },
            "replay": { "retention_ms": 60_000 },
            "holders": {
                "coordinator": { "seed_path": root.join("absent-coordinator.seed") },
                "verifier": { "seed_path": root.join("absent-verifier.seed") },
                "publisher": { "seed_path": root.join("absent-publisher.seed") },
            },
            "projection_enabled": false,
        } },
    });
    std::fs::write(root.join("authority.json"), authority.to_string())?;
    let mut document =
        crate::support::harness::config(root, crate::support::harness::fake_tailscale()?);
    let object = document
        .as_object_mut()
        .ok_or("configuration is not an object")?;
    object.remove("authority_operator");
    object.insert(
        "authority_config".into(),
        serde_json::json!(root.join("authority.json")),
    );
    let config = kiln_fleet::config::FleetConfig::from_json(&serde_json::to_vec(&document)?)?;
    let service = std::sync::Arc::new(kiln_fleet::api::Service::new(config)?);
    Ok(crate::support::harness::Fixture { directory, service })
}

#[test]
fn the_committed_positive_export_is_accepted() -> crate::support::harness::TestResult {
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let committed = manifest.join("tests/fixtures/fleet.json");
    let config = kiln_fleet::config::FleetConfig::load(&committed)?;
    assert_eq!(config.machine, crate::support::harness::COORDINATOR);
    let fixture = manifest.join("../../config/fixtures/fleet-positive.ncl");
    if let Ok(output) = std::process::Command::new("nickel")
        .args(["export", "--format", "json"])
        .arg(&fixture)
        .output()
        && output.status.success()
    {
        let fresh: serde_json::Value = serde_json::from_slice(&output.stdout)?;
        let stored: serde_json::Value = serde_json::from_slice(&std::fs::read(&committed)?)?;
        assert_eq!(fresh, stored, "tests/fixtures/fleet.json is stale");
    }
    Ok(())
}

#[test]
// r[verify kiln.implementation.authority.selection.scenario.scoped]
fn observation_routes_load_no_holder_seed() -> crate::support::harness::TestResult {
    let fixture = verified_without_seeds()?;
    let coord = crate::support::harness::COORDINATOR;
    for path in [
        "/v1/version",
        "/v1/claims",
        "/v1/work",
        "/v1/attempts",
        "/v1/decisions",
        "/v1/metrics",
    ] {
        let response = fixture.call(coord, "GET", path, None);
        assert_eq!(response.status, 200, "{path}: {}", response.body);
    }
    let attempt = "a".repeat(64);
    let response = fixture.call(
        coord,
        "POST",
        &format!("/v1/attempts/{attempt}/cancel"),
        Some(serde_json::json!({ "reason": "operator stop" })),
    );
    assert_eq!(response.status, 500, "{}", response.body);
    Ok(())
}
