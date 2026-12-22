const PROFILE: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/web-worker/profile.json"
));

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

// r[verify kiln.web.worker.scenario.denied]
#[test]
fn original_profile_bytes_are_authority_not_equivalent_reserialized_json() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("worker.json");
    std::fs::write(&path, PROFILE)?;
    let identity = blake3::hash(PROFILE).to_hex().to_string();
    let _admitted = kiln_web_service::worker::load_profile(&path, &identity)?;
    let value: serde_json::Value = serde_json::from_slice(PROFILE)?;
    let equivalent = serde_json::to_vec(&value)?;
    std::fs::write(&path, equivalent)?;
    assert!(kiln_web_service::worker::load_profile(&path, &identity).is_err());
    Ok(())
}

fn mutate_profile(original: &serde_json::Value, mutation: &str) -> TestResult<serde_json::Value> {
    let mut value = original.clone();
    match mutation {
        "remote_command" => {
            value
                .as_object_mut()
                .ok_or("profile must be an object")?
                .insert("command_from_request".into(), true.into());
        }
        "snapshot_override" => {
            value
                .get_mut("snapshot_limits")
                .and_then(serde_json::Value::as_object_mut)
                .ok_or("snapshot_limits must be an object")?
                .insert("allow_symlinks".into(), true.into());
        }
        "secret_environment" => {
            value
                .pointer_mut("/steps/0/environment")
                .and_then(serde_json::Value::as_object_mut)
                .ok_or("step environment must be an object")?
                .insert("AUTH_TOKEN".into(), "forbidden".into());
        }
        "artifact_escape" => {
            let slot = value
                .pointer_mut("/steps/0/artifacts/0")
                .ok_or("step artifact slot missing")?;
            *slot = "../worker.token".into();
        }
        other => return Err(format!("unknown mutation {other}").into()),
    }
    Ok(value)
}

// r[verify kiln.web.worker.scenario.denied]
#[test]
fn pinned_profiles_reject_unknown_authority_fields_and_secret_forwarding() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("worker.json");
    let original: serde_json::Value = serde_json::from_slice(PROFILE)?;
    for mutation in [
        "remote_command",
        "snapshot_override",
        "secret_environment",
        "artifact_escape",
    ] {
        let value = mutate_profile(&original, mutation)?;
        let bytes = serde_json::to_vec(&value)?;
        std::fs::write(&path, &bytes)?;
        let identity = blake3::hash(&bytes).to_hex().to_string();
        assert!(
            kiln_web_service::worker::load_profile(&path, &identity).is_err(),
            "{mutation}"
        );
    }
    Ok(())
}
