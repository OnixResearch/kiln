use base64::Engine as _;
use std::os::unix::fs::PermissionsExt as _;

fn assert_invalid_artifact_uploads(
    engine: &mut kiln_web_service::engine::Engine,
    path: &str,
    upload: &serde_json::Value,
) -> crate::support::TestResult {
    assert_eq!(
        crate::support::client::call(
            engine,
            "POST",
            path,
            upload.clone(),
            kiln_web_service::engine::Role::Operator,
        )?
        .status,
        403
    );
    for (key, replacement, status) in [
        ("blake3", serde_json::json!("a".repeat(64)), 400),
        ("source_revision", serde_json::json!("b".repeat(40)), 409),
        ("node_id", serde_json::json!("unknown"), 409),
        ("name", serde_json::json!("../outside"), 400),
    ] {
        let mut bad = upload.clone();
        crate::support::client::set(&mut bad, key, replacement)?;
        assert_eq!(
            crate::support::client::call(
                engine,
                "POST",
                path,
                bad,
                kiln_web_service::engine::Role::Worker,
            )?
            .status,
            status
        );
    }
    let oversized = vec![b'x'; 1025];
    let mut bad = upload.clone();
    crate::support::client::set(
        &mut bad,
        "body_base64",
        serde_json::json!(base64::engine::general_purpose::STANDARD.encode(&oversized)),
    )?;
    crate::support::client::set(
        &mut bad,
        "blake3",
        serde_json::json!(blake3::hash(&oversized).to_hex().as_str()),
    )?;
    assert_eq!(
        crate::support::client::call(
            engine,
            "POST",
            path,
            bad,
            kiln_web_service::engine::Role::Worker,
        )?
        .status,
        400
    );
    Ok(())
}

fn assert_artifact_retention_and_tamper(
    root: &std::path::Path,
    profile: kiln_web_service::profile::ServiceProfile,
    backend: std::sync::Arc<parking_lot::Mutex<crate::support::stub::Backend>>,
    artifact: &serde_json::Value,
    bytes: &[u8],
) -> crate::support::TestResult {
    let download = crate::support::client::str_field(artifact, "download_path")?;
    let mut engine = crate::support::env::open(profile, backend)?;
    assert_eq!(
        crate::support::client::get(
            &mut engine,
            download,
            kiln_web_service::engine::Role::Operator,
        )?
        .body,
        bytes
    );
    let artifact_id = crate::support::client::str_field(artifact, "id")?;
    let stored = root.join("state/artifacts").join(artifact_id);
    std::fs::remove_file(&stored).map_err(crate::support::err)?;
    std::os::unix::fs::symlink(root.join("repository/source.txt"), stored)
        .map_err(crate::support::err)?;
    assert_eq!(
        crate::support::client::get(
            &mut engine,
            download,
            kiln_web_service::engine::Role::Operator,
        )?
        .status,
        503
    );
    Ok(())
}

fn upload_and_check_artifact(
    engine: &mut kiln_web_service::engine::Engine,
    path: &str,
    upload: serde_json::Value,
    bytes: &[u8],
) -> crate::support::TestResult<serde_json::Value> {
    let response = crate::support::client::call(
        engine,
        "POST",
        path,
        upload.clone(),
        kiln_web_service::engine::Role::Worker,
    )?;
    assert_eq!(response.status, 201);
    let artifact = crate::support::client::value(&response)?;
    let download = crate::support::client::str_field(&artifact, "download_path")?;
    assert_eq!(
        crate::support::client::get(engine, download, kiln_web_service::engine::Role::Operator)?
            .body,
        bytes
    );
    assert_eq!(
        crate::support::client::get(engine, download, kiln_web_service::engine::Role::Worker)?
            .status,
        403
    );
    assert_eq!(
        crate::support::client::call(
            engine,
            "POST",
            path,
            upload,
            kiln_web_service::engine::Role::Worker,
        )?
        .status,
        200
    );
    Ok(artifact)
}

// r[verify kiln.web.artifacts.scenario.download] r[verify kiln.web.artifacts.scenario.denied]
// r[verify kiln.web.authentication.scenario.denied]
#[test]
fn artifacts_are_real_bounded_identity_checked_retained_bytes_and_worker_is_narrow()
-> crate::support::TestResult {
    let (root, profile, revision) = crate::support::env::fixture()?;
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    let run = crate::support::client::value(&crate::support::client::start(&mut engine, "start")?)?;
    let id = crate::support::client::str_field(&run, "id")?;
    let path = format!("/api/runs/{id}/artifacts");
    let bytes = b"actual uploaded report\n";
    assert_eq!(
        crate::support::client::get(
            &mut engine,
            "/api/runs",
            kiln_web_service::engine::Role::Worker,
        )?
        .status,
        403
    );
    assert_eq!(
        crate::support::client::get(
            &mut engine,
            &format!("/api/runs?project_id=fixture&source_revision={revision}"),
            kiln_web_service::engine::Role::Worker,
        )?
        .status,
        200
    );
    let upload = serde_json::json!({
        "attempt_id": crate::support::client::field(&run, "attempt_id")?,
        "execution": crate::support::client::field(&run, "execution")?,
        "source_revision": revision,
        "node_id": "job",
        "name": "report.txt",
        "body_base64": base64::engine::general_purpose::STANDARD.encode(bytes),
        "blake3": blake3::hash(bytes).to_hex().as_str(),
    });
    assert_invalid_artifact_uploads(&mut engine, &path, &upload)?;
    let artifact = upload_and_check_artifact(&mut engine, &path, upload, bytes)?;
    drop(engine);
    assert_artifact_retention_and_tamper(root.path(), profile, backend, &artifact, bytes)
}

// r[verify kiln.web.enrollment.scenario.denied] r[verify kiln.web.deploy.runtime.scenario.denied]
#[test]
fn private_state_ownership_and_unknown_profile_authority_fail_closed() -> crate::support::TestResult
{
    let (root, profile, _) = crate::support::env::fixture()?;
    let mut unknown = serde_json::to_value(&profile).map_err(crate::support::err)?;
    crate::support::client::set(&mut unknown, "command", serde_json::json!("/bin/sh"))?;
    assert!(serde_json::from_value::<kiln_web_service::profile::ServiceProfile>(unknown).is_err());
    std::fs::create_dir(&profile.state_directory).map_err(crate::support::err)?;
    std::fs::set_permissions(
        &profile.state_directory,
        std::fs::Permissions::from_mode(0o755),
    )
    .map_err(crate::support::err)?;
    assert!(kiln_web_service::engine::Engine::open(profile.clone()).is_err());
    std::fs::remove_dir(&profile.state_directory).map_err(crate::support::err)?;
    let elsewhere = root.path().join("elsewhere");
    std::fs::create_dir(&elsewhere).map_err(crate::support::err)?;
    std::os::unix::fs::symlink(&elsewhere, &profile.state_directory)
        .map_err(crate::support::err)?;
    assert!(kiln_web_service::engine::Engine::open(profile).is_err());
    Ok(())
}

// r[verify kiln.web.artifacts.scenario.denied]
#[test]
fn restart_discards_unadmitted_artifact_bytes_without_inventing_metadata()
-> crate::support::TestResult {
    let (root, profile, _) = crate::support::env::fixture()?;
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let engine = crate::support::env::open(profile.clone(), backend.clone())?;
    drop(engine);
    let temporary = root
        .path()
        .join("state/artifacts")
        .join(format!("{}.tmp", "a".repeat(64)));
    std::fs::write(&temporary, b"interrupted upload").map_err(crate::support::err)?;
    std::fs::set_permissions(&temporary, std::fs::Permissions::from_mode(0o600))
        .map_err(crate::support::err)?;
    let mut engine = crate::support::env::open(profile, backend)?;
    assert!(!temporary.exists());
    let runs = crate::support::client::value(&crate::support::client::get(
        &mut engine,
        "/api/runs",
        kiln_web_service::engine::Role::Operator,
    )?)?;
    assert_eq!(
        runs.get("runs").unwrap_or(&serde_json::Value::Null),
        &serde_json::json!([])
    );
    Ok(())
}
