fn is_runs_limit_warning(warning: &serde_json::Value) -> bool {
    if warning.pointer("/resource") != Some(&serde_json::json!("runs")) {
        return false;
    }
    if warning.pointer("/used") != Some(&serde_json::json!(2)) {
        return false;
    }
    warning.pointer("/maximum") == Some(&serde_json::json!(2))
}

fn assert_observed_run_timing(
    engine: &mut kiln_web_service::engine::Engine,
    backend: &std::sync::Arc<parking_lot::Mutex<crate::support::stub::Backend>>,
    first: &serde_json::Value,
) -> crate::support::TestResult {
    assert!(
        super::super::helpers::ptr(first, "/created_at_ms")?
            .as_u64()
            .is_some()
    );
    assert!(
        super::super::helpers::ptr(first, "/started_at_ms")?
            .as_u64()
            .is_some()
    );
    assert!(
        first
            .pointer("/completed_at_ms")
            .is_none_or(serde_json::Value::is_null)
    );
    assert!(
        super::super::helpers::ptr(first, "/nodes/0/started_at_ms")?
            .as_u64()
            .is_some()
    );
    super::super::helpers::finish(engine, backend)?;
    let completed = crate::support::client::value(&crate::support::client::get(
        engine,
        &format!("/api/runs/{}", super::super::helpers::run_id(first)?),
        kiln_web_service::engine::Role::Viewer,
    )?)?;
    let started = super::super::helpers::ptr(&completed, "/started_at_ms")?
        .as_u64()
        .ok_or_else(|| "started timestamp missing".to_owned())?;
    let end = super::super::helpers::ptr(&completed, "/completed_at_ms")?
        .as_u64()
        .ok_or_else(|| "completed timestamp missing".to_owned())?;
    assert_eq!(
        super::super::helpers::ptr(&completed, "/duration_ms")?,
        &serde_json::json!(end - started)
    );
    Ok(())
}

fn assert_overview_and_limit_warnings(
    engine: &mut kiln_web_service::engine::Engine,
    backend: &std::sync::Arc<parking_lot::Mutex<crate::support::stub::Backend>>,
    first: &serde_json::Value,
) -> crate::support::TestResult {
    let viewer = kiln_web_service::engine::Role::Viewer;
    let overview = crate::support::client::value(&crate::support::client::get(
        engine,
        "/api/overview",
        viewer,
    )?)?;
    assert_eq!(
        super::super::helpers::ptr(&overview, "/timing")?,
        &serde_json::json!({"recorded": 1, "total": 1})
    );
    assert_eq!(
        super::super::helpers::ptr(&overview, "/duration_trend/0/run_id")?,
        super::super::helpers::ptr(first, "/id")?
    );
    assert_eq!(
        super::super::helpers::ptr(&overview, "/totals/succeeded")?,
        1
    );
    assert_eq!(
        crate::support::client::start(engine, "at-limit")?.status,
        201
    );
    engine
        .configure_access_identity(&"a".repeat(64))
        .map_err(crate::support::err)?;
    assert!(engine.configure_access_identity("not-an-identity").is_err());
    let operations = crate::support::client::value(&crate::support::client::get(
        engine,
        "/api/operations",
        viewer,
    )?)?;
    assert_eq!(
        super::super::helpers::ptr(&operations, "/access_policy_identity")?,
        &"a".repeat(64)
    );
    let warnings = super::super::helpers::ptr(&operations, "/warnings")?
        .as_array()
        .ok_or_else(|| "warnings array missing".to_owned())?;
    assert!(warnings.iter().any(is_runs_limit_warning));
    assert_eq!(
        crate::support::client::start(engine, "over-limit")?.status,
        409
    );
    assert_eq!(backend.lock().dispatches, 2);
    assert_eq!(
        crate::support::client::get(
            engine,
            &format!("/api/runs/{}", super::super::helpers::run_id(first)?),
            viewer,
        )?
        .status,
        200
    );
    Ok(())
}

#[test]
fn overview_records_observed_timing_and_operations_warns_before_admission_exhaustion()
-> crate::support::TestResult {
    let (_root, mut profile, _) = crate::support::env::fixture()?;
    profile.bounds.max_runs = 2;
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let mut engine = crate::support::env::open(profile, backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    let first =
        crate::support::client::value(&crate::support::client::start(&mut engine, "timed")?)?;
    assert_observed_run_timing(&mut engine, &backend, &first)?;
    assert_overview_and_limit_warnings(&mut engine, &backend, &first)?;
    Ok(())
}
