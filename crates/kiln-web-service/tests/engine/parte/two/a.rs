fn seed_completed_run(
    previous: &kiln_web_service::profile::ServiceProfile,
    backend: &std::sync::Arc<parking_lot::Mutex<crate::support::stub::Backend>>,
) -> crate::support::TestResult<(
    String,
    String,
    serde_json::Value,
    std::path::PathBuf,
    Vec<u8>,
)> {
    let mut engine = crate::support::env::open(previous.clone(), backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    let run =
        crate::support::client::value(&crate::support::client::start(&mut engine, "retained")?)?;
    let path = crate::support::chunks::log_path(&run)?;
    assert_eq!(
        crate::support::client::call(
            &mut engine,
            "POST",
            &path,
            crate::support::chunks::log_upload(&run, "stdout", 0, b"kept", false)?,
            kiln_web_service::engine::Role::Worker,
        )?
        .status,
        201
    );
    {
        let mut state = backend.lock();
        state.is_terminal = true;
        state.sequence += 1;
    }
    crate::support::env::poll(&mut engine)?;
    let run_path = format!(
        "/api/runs/{}",
        crate::support::client::str_field(&run, "id")?
    );
    let before = crate::support::client::value(&crate::support::client::get(
        &mut engine,
        &run_path,
        kiln_web_service::engine::Role::Viewer,
    )?)?;
    let retained = crate::support::chunks::stored_log(previous)?;
    let retained_bytes = std::fs::read(&retained).map_err(crate::support::err)?;
    Ok((path, run_path, before, retained, retained_bytes))
}

fn assert_extended_projects(
    engine: &mut kiln_web_service::engine::Engine,
) -> crate::support::TestResult {
    let projects = crate::support::client::value(&crate::support::client::get(
        engine,
        "/api/projects",
        kiln_web_service::engine::Role::Viewer,
    )?)?;
    let available = crate::support::client::field(&projects, "available")?
        .as_array()
        .ok_or_else(|| "available missing".to_owned())?;
    let available_ids = available
        .iter()
        .map(|project| crate::support::client::field(project, "id"))
        .collect::<crate::support::TestResult<Vec<_>>>()?;
    assert!(available_ids.iter().any(|id| *id == "additional"));
    let enrolled = crate::support::client::field(&projects, "enrolled")?
        .as_array()
        .ok_or_else(|| "enrolled missing".to_owned())?;
    let enrolled_ids = enrolled
        .iter()
        .map(|project| crate::support::client::field(project, "id"))
        .collect::<crate::support::TestResult<Vec<_>>>()?;
    assert_eq!(enrolled_ids, vec![&serde_json::json!("fixture")]);
    Ok(())
}

// r[verify kiln.web.projects.extension]
#[test]
fn project_extension_preserves_history_logs_replay_and_explicit_enrollment()
-> crate::support::TestResult {
    let (_root, previous, _) = crate::support::env::fixture()?;
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let (path, run_path, before, retained, retained_bytes) =
        seed_completed_run(&previous, &backend)?;
    let (old_binding, old_state) = super::helpers::stored(&previous)?;
    let next = super::helpers::appended(&previous)?;
    kiln_web_service::engine::extend_projects(&previous, &next).map_err(crate::support::err)?;
    let (new_binding, new_state) = super::helpers::stored(&next)?;
    assert_ne!(new_binding, old_binding);
    assert_eq!(new_state, old_state);
    assert_eq!(
        std::fs::read(&retained).map_err(crate::support::err)?,
        retained_bytes
    );
    assert!(kiln_web_service::engine::extend_projects(&previous, &next).is_err());
    assert_eq!(super::helpers::stored(&next)?, (new_binding, new_state));
    assert!(crate::support::env::try_open(previous, backend.clone()).is_err());
    let mut engine = super::helpers::open_registry(next, backend.clone())?;
    assert_eq!(
        crate::support::client::value(&crate::support::client::get(
            &mut engine,
            &run_path,
            kiln_web_service::engine::Role::Viewer,
        )?)?,
        before
    );
    assert_eq!(
        crate::support::client::field(
            &crate::support::client::value(&crate::support::chunks::read_capture(
                &mut engine,
                &path,
                "stdout",
                0,
                4,
            )?)?,
            "text",
        )?,
        "kept"
    );
    assert_extended_projects(&mut engine)?;
    assert_eq!(backend.lock().dispatches, 1);
    Ok(())
}

#[test]
fn project_extension_rejects_live_owner_active_work_and_missing_state() -> crate::support::TestResult
{
    let (_root, previous, _) = crate::support::env::fixture()?;
    let next = super::helpers::appended(&previous)?;
    assert!(kiln_web_service::engine::extend_projects(&previous, &next).is_err());
    assert!(!previous.state_directory.exists());
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let mut engine = crate::support::env::open(previous.clone(), backend.clone())?;
    let initial = super::helpers::stored(&previous)?;
    assert!(kiln_web_service::engine::extend_projects(&previous, &next).is_err());
    assert_eq!(super::helpers::stored(&previous)?, initial);
    crate::support::client::enroll(&mut engine)?;
    assert_eq!(
        crate::support::client::start(&mut engine, "active")?.status,
        201
    );
    drop(engine);
    let active = super::helpers::stored(&previous)?;
    assert!(kiln_web_service::engine::extend_projects(&previous, &next).is_err());
    assert_eq!(super::helpers::stored(&previous)?, active);
    let mut engine = crate::support::env::open(previous.clone(), backend.clone())?;
    {
        let mut state = backend.lock();
        state.is_terminal = true;
        state.sequence += 1;
    }
    crate::support::env::poll(&mut engine)?;
    drop(engine);
    kiln_web_service::engine::extend_projects(&previous, &next).map_err(crate::support::err)?;
    drop(super::helpers::open_registry(next, backend)?);
    Ok(())
}
