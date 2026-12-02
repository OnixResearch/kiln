fn failed_job_backend(
    fail_first_dispatches: Option<usize>,
) -> std::sync::Arc<parking_lot::Mutex<crate::support::stub::Backend>> {
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    {
        let mut state = backend.lock();
        state.is_terminal = true;
        state.sequence = 1;
        state.failed_nodes.insert("job".into());
        state.fail_first_dispatches = fail_first_dispatches;
    }
    backend
}

fn assert_passing_child_and_failed_parent(
    engine: &mut kiln_web_service::engine::Engine,
    original_id: &str,
) -> crate::support::TestResult {
    let recorded = super::super::helpers::list_runs(engine)?;
    assert_eq!(recorded.len(), 2, "one bounded automatic retry");
    let child = recorded
        .iter()
        .find(|run| {
            run.get("parent_run_id").and_then(serde_json::Value::as_str) == Some(original_id)
        })
        .ok_or_else(|| "retry child missing".to_owned())?;
    assert_eq!(
        crate::support::client::str_field(child, "outcome")?,
        "Success"
    );
    assert_eq!(
        crate::support::client::field(child, "auto_retry")?,
        &serde_json::json!(1)
    );
    let selected_nodes = crate::support::client::field(child, "selected_nodes")?
        .as_array()
        .ok_or_else(|| "selected_nodes array missing".to_owned())?;
    assert!(
        !selected_nodes.is_empty(),
        "an automatic retry is a partial-node run"
    );
    let parent = crate::support::client::value(&crate::support::client::get(
        engine,
        &format!("/api/runs/{original_id}"),
        kiln_web_service::engine::Role::Operator,
    )?)?;
    assert_eq!(
        crate::support::client::str_field(&parent, "outcome")?,
        "DomainFailure",
        "a passing retry never turns the parent green"
    );
    let retries = crate::support::client::field(&parent, "retries")?
        .as_array()
        .ok_or_else(|| "retries array missing".to_owned())?;
    assert_eq!(retries.len(), 1);
    let retry = retries
        .first()
        .ok_or_else(|| "retry child missing".to_owned())?;
    assert_eq!(
        crate::support::client::field(retry, "outcome")?,
        &serde_json::json!("Success")
    );
    assert_eq!(
        crate::support::client::field(retry, "automatic")?,
        &serde_json::json!(true)
    );
    Ok(())
}

// r[verify kiln.web.retry_failed.scenario.pass]
#[test]
fn automatic_retry_records_a_passing_child_without_rewriting_the_failed_parent()
-> crate::support::TestResult {
    let (_root, mut profile, _) = crate::support::env::fixture()?;
    super::super::helpers::set_retry_failed(&mut profile, 2)?;
    let backend = failed_job_backend(Some(1));
    let mut engine = crate::support::env::open(profile, backend)?;
    crate::support::client::enroll(&mut engine)?;
    let original =
        crate::support::client::value(&crate::support::client::start(&mut engine, "auto-retry")?)?;
    let original_id = super::super::helpers::run_id(&original)?;
    assert_eq!(
        crate::support::client::str_field(&original, "outcome")?,
        "DomainFailure"
    );
    crate::support::env::poll(&mut engine)?;
    assert_passing_child_and_failed_parent(&mut engine, original_id)?;
    Ok(())
}

// r[verify kiln.web.retry_failed.scenario.bound]
// r[verify kiln.web.retry_failed.scenario.disabled]
// r[verify kiln.web.retry_failed.scenario.refused]
#[test]
fn automatic_retry_stops_at_the_reviewed_bound_and_can_be_disabled() -> crate::support::TestResult {
    let (_root, mut profile, _) = crate::support::env::fixture()?;
    super::super::helpers::set_retry_failed(&mut profile, 2)?;
    let backend = failed_job_backend(None);
    let mut engine = crate::support::env::open(profile, backend)?;
    crate::support::client::enroll(&mut engine)?;
    let original = crate::support::client::value(&crate::support::client::start(
        &mut engine,
        "bounded-retry",
    )?)?;
    assert_eq!(
        crate::support::client::str_field(&original, "outcome")?,
        "DomainFailure"
    );
    let mut observed = [0usize; 4];
    for count in &mut observed {
        crate::support::env::poll(&mut engine)?;
        *count = super::super::helpers::list_runs(&mut engine)?.len();
    }
    assert_eq!(observed, [2, 3, 3, 3]);
    let all_runs = super::super::helpers::list_runs(&mut engine)?;
    assert!(
        all_runs
            .iter()
            .all(|run| run.get("outcome") == Some(&serde_json::json!("DomainFailure")))
    );
    drop(engine);

    let (_root, mut profile, _) = crate::support::env::fixture()?;
    super::super::helpers::set_retry_failed(&mut profile, 0)?;
    let backend = failed_job_backend(None);
    let mut engine = crate::support::env::open(profile, backend)?;
    crate::support::client::enroll(&mut engine)?;
    let _ =
        crate::support::client::value(&crate::support::client::start(&mut engine, "no-retry")?)?;
    crate::support::env::poll(&mut engine)?;
    assert_eq!(
        super::super::helpers::list_runs(&mut engine)?.len(),
        1,
        "zero keeps automatic retries disabled"
    );
    Ok(())
}

#[test]
fn retry_failed_exceeds_the_reviewed_maximum() -> crate::support::TestResult {
    let (_root, mut profile, _) = crate::support::env::fixture()?;
    super::super::helpers::set_retry_failed(
        &mut profile,
        kiln_web_service::profile::MAX_RETRY_FAILED + 1,
    )?;
    assert!(profile.admit().is_err());
    super::super::helpers::set_retry_failed(
        &mut profile,
        kiln_web_service::profile::MAX_RETRY_FAILED,
    )?;
    assert!(profile.admit().is_ok());
    Ok(())
}
