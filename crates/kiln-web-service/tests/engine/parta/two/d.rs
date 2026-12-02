use std::os::unix::fs::PermissionsExt as _;

fn assert_bounded_log_case(is_count_limited: bool) -> crate::support::TestResult {
    let (_root, mut profile, _) = crate::support::env::fixture()?;
    let project = profile
        .projects
        .first_mut()
        .ok_or_else(|| "project missing".to_owned())?;
    project.workflow.bounds.max_log_read_bytes = 4;
    project.workflow.bounds.max_total_log_bytes = if is_count_limited { 16 } else { 6 };
    project.workflow.bounds.max_log_references = if is_count_limited { 2 } else { 8 };
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let mut engine = crate::support::env::open(profile, backend)?;
    crate::support::client::enroll(&mut engine)?;
    let run =
        crate::support::client::value(&crate::support::client::start(&mut engine, "bounded")?)?;
    assert_eq!(
        crate::support::client::field(&run, "log_bounds")?,
        &serde_json::json!({
            "maximum_chunk_bytes": 4,
            "maximum_total_bytes": if is_count_limited { 16 } else { 6 },
            "maximum_chunks": if is_count_limited { 2 } else { 8 },
        })
    );
    let path = crate::support::chunks::log_path(&run)?;
    assert_bounded_uploads(&mut engine, &run, &path)?;
    let stdout = crate::support::client::value(&crate::support::chunks::read_capture(
        &mut engine,
        &path,
        "stdout",
        0,
        4,
    )?)?;
    assert_eq!(crate::support::client::field(&stdout, "text")?, "1234");
    let stderr = crate::support::client::value(&crate::support::chunks::read_capture(
        &mut engine,
        &path,
        "stderr",
        0,
        4,
    )?)?;
    assert_eq!(crate::support::client::field(&stderr, "truncated")?, true);
    Ok(())
}

fn assert_bounded_uploads(
    engine: &mut kiln_web_service::engine::Engine,
    run: &serde_json::Value,
    path: &str,
) -> crate::support::TestResult {
    for (body, status) in [
        (
            crate::support::chunks::log_upload(run, "stdout", 0, b"12345", false)?,
            400,
        ),
        (
            crate::support::chunks::log_upload(run, "stdout", 0, b"1234", false)?,
            201,
        ),
        (
            crate::support::chunks::log_upload(run, "stderr", 0, b"56", true)?,
            201,
        ),
        (
            crate::support::chunks::log_upload(run, "stdout", 4, b"7", false)?,
            409,
        ),
    ] {
        assert_eq!(
            crate::support::client::call(
                engine,
                "POST",
                path,
                body,
                kiln_web_service::engine::Role::Worker,
            )?
            .status,
            status
        );
    }
    Ok(())
}

#[test]
fn log_chunk_count_total_bytes_and_chunk_bytes_are_actual_run_bounds() -> crate::support::TestResult
{
    for is_count_limited in [false, true] {
        assert_bounded_log_case(is_count_limited)?;
    }
    Ok(())
}

fn apply_log_tamper(
    profile: &kiln_web_service::profile::ServiceProfile,
    retained: &std::path::Path,
    tamper: &str,
) -> crate::support::TestResult {
    match tamper {
        "bytes" => std::fs::write(retained, b"forged").map_err(crate::support::err),
        "symlink" => {
            std::fs::remove_file(retained).map_err(crate::support::err)?;
            std::os::unix::fs::symlink(profile.state_directory.join("service.sqlite"), retained)
                .map_err(crate::support::err)
        }
        "hardlink" => std::fs::hard_link(retained, profile.state_directory.join("extra-link"))
            .map_err(crate::support::err),
        "mode" => std::fs::set_permissions(retained, std::fs::Permissions::from_mode(0o644))
            .map_err(crate::support::err),
        _ => Ok(()),
    }
}

fn tamper_log_metadata(
    profile: &kiln_web_service::profile::ServiceProfile,
    run: &serde_json::Value,
) -> crate::support::TestResult {
    let database = rusqlite::Connection::open(profile.state_directory.join("service.sqlite"))
        .map_err(crate::support::err)?;
    let bytes: Vec<u8> = database
        .query_row("SELECT state FROM service_state WHERE id=1", [], |row| {
            row.get(0)
        })
        .map_err(crate::support::err)?;
    let mut state: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(crate::support::err)?;
    let run_id = crate::support::client::str_field(run, "id")?;
    let pointer = format!("/runs/{run_id}/logs/0/truncated");
    *state
        .pointer_mut(&pointer)
        .ok_or_else(|| "stored chunk missing".to_owned())? = serde_json::json!(true);
    let encoded = serde_json::to_vec(&state).map_err(crate::support::err)?;
    database
        .execute(
            "UPDATE service_state SET state=?1 WHERE id=1",
            rusqlite::params![encoded],
        )
        .map_err(crate::support::err)?;
    Ok(())
}

fn assert_tamper_case(tamper: &str) -> crate::support::TestResult {
    let (_root, profile, _) = crate::support::env::fixture()?;
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    let run =
        crate::support::client::value(&crate::support::client::start(&mut engine, "tamper")?)?;
    let path = crate::support::chunks::log_path(&run)?;
    let upload = crate::support::chunks::log_upload(&run, "stdout", 0, b"actual", false)?;
    assert_eq!(
        crate::support::client::call(
            &mut engine,
            "POST",
            &path,
            upload.clone(),
            kiln_web_service::engine::Role::Worker,
        )?
        .status,
        201
    );
    let retained = crate::support::chunks::stored_log(&profile)?;
    apply_log_tamper(&profile, &retained, tamper)?;
    if tamper != "metadata" {
        assert_eq!(
            crate::support::chunks::read_capture(&mut engine, &path, "stdout", 0, 6)?.status,
            503,
            "{tamper}"
        );
        assert_eq!(
            crate::support::client::call(
                &mut engine,
                "POST",
                &path,
                upload,
                kiln_web_service::engine::Role::Worker,
            )?
            .status,
            503
        );
    }
    drop(engine);
    if tamper == "metadata" {
        tamper_log_metadata(&profile, &run)?;
    }
    assert!(
        crate::support::env::try_open(profile, backend).is_err(),
        "recovered {tamper}"
    );
    Ok(())
}

#[test]
fn log_bytes_and_metadata_tampering_fail_on_read_and_recovery() -> crate::support::TestResult {
    for tamper in ["bytes", "symlink", "hardlink", "mode", "metadata"] {
        assert_tamper_case(tamper)?;
    }
    Ok(())
}
