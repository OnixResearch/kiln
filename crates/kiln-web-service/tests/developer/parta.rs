use std::os::unix::fs::PermissionsExt;

#[test]
fn reviewed_client_identity_admits_only_exact_original_profile_bytes() -> crate::kit::one::TestResult
{
    let root = tempfile::tempdir().map_err(|err| format!("profile directory: {err}"))?;
    let path = root.path().join("developer.json");
    let bytes = serde_json::to_vec_pretty(&crate::kit::one::sample_profile())
        .map_err(|err| format!("profile JSON: {err}"))?;
    std::fs::write(&path, &bytes).map_err(|err| format!("profile write: {err}"))?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
        .map_err(|err| format!("profile permissions: {err}"))?;
    let identity = blake3::hash(&bytes).to_hex().to_string();
    let admitted = kiln_web_service::developer::load_profile(&path, &identity)
        .map_err(|err| format!("exact reviewed profile: {err:?}"))?;
    assert_eq!(admitted.service_origin, "https://kiln.internal:8443");
    let mut changed = bytes.clone();
    changed.push(b'\n');
    std::fs::write(&path, &changed).map_err(|err| format!("changed profile: {err}"))?;
    assert!(kiln_web_service::developer::load_profile(&path, &identity).is_err());
    std::fs::write(&path, &bytes).map_err(|err| format!("restored profile: {err}"))?;
    let alias = root.path().join("alias.json");
    std::os::unix::fs::symlink(&path, &alias).map_err(|err| format!("profile symlink: {err}"))?;
    assert!(kiln_web_service::developer::load_profile(&alias, &identity).is_err());
    Ok(())
}

#[test]
fn developer_transport_rejects_credentials_in_origin_insecure_schemes_and_unbounded_waits() {
    assert!(crate::kit::one::sample_profile().admit().is_ok());
    for origin in [
        "http://kiln.internal",
        "https://user:secret@kiln.internal",
        "https://kiln.internal/path",
        "https://kiln.internal?token=secret",
        "https://kiln.internal/#fragment",
    ] {
        let mut rejected = crate::kit::one::sample_profile();
        rejected.service_origin = origin.into();
        assert!(rejected.admit().is_err());
    }
    let mut rejected = crate::kit::one::sample_profile();
    rejected.maximum_response_bytes = 0;
    assert!(rejected.admit().is_err());
    let mut rejected = crate::kit::one::sample_profile();
    rejected.watch_timeout_ms = 86_400_001;
    assert!(rejected.admit().is_err());
    let mut rejected = crate::kit::one::sample_profile();
    rejected.poll_interval_ms = rejected.watch_timeout_ms.saturating_add(1);
    assert!(rejected.admit().is_err());
    let mut rejected = crate::kit::one::sample_profile();
    rejected.token_file = "token".into();
    assert!(rejected.admit().is_err());
}

#[test]
fn run_outcomes_preserve_failure_cancel_and_unknown_exit_semantics() {
    assert_eq!(
        kiln_web_service::developer::outcome_exit("Pending"),
        Ok(None)
    );
    assert_eq!(
        kiln_web_service::developer::outcome_exit("Success"),
        Ok(Some(0))
    );
    for failed in ["DomainFailure", "Denied", "TimedOut", "ProviderError"] {
        assert_eq!(
            kiln_web_service::developer::outcome_exit(failed),
            Ok(Some(1))
        );
    }
    assert_eq!(
        kiln_web_service::developer::outcome_exit("Cancelled"),
        Ok(Some(130))
    );
    assert_eq!(
        kiln_web_service::developer::outcome_exit("Unknown"),
        Ok(Some(3))
    );
    assert!(kiln_web_service::developer::outcome_exit("future-unknown-value").is_err());
}
