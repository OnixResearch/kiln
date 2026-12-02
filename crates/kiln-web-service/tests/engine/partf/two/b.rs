fn assert_unavailable_report(
    engine: &mut kiln_web_service::engine::Engine,
    run: &serde_json::Value,
    path: &str,
) -> crate::support::TestResult {
    let absent = serde_json::json!({
        "run_id": super::ptr_or_null(run, "/id"),
        "source_revision": super::ptr_or_null(run, "/source_revision"),
        "attempt_id": super::ptr_or_null(run, "/attempt_id"),
        "execution": super::ptr_or_null(run, "/execution"),
        "node_id": "job",
        "kind": "junit",
        "name": "missing.xml",
        "unavailable": "missing",
    });
    assert_eq!(super::post_report(engine, path, absent)?.status, 201);
    let reports = crate::support::client::value(&super::get_viewer(engine, path)?)?;
    assert_eq!(
        super::ptr_or_null(&reports, "/summary/tests"),
        &serde_json::Value::Null
    );
    assert_eq!(
        super::ptr_or_null(&reports, "/reports/0/artifact"),
        &serde_json::Value::Null
    );
    assert_eq!(
        super::ptr_or_null(&reports, "/reports/0/unavailable"),
        "missing"
    );
    Ok(())
}

fn assert_recorded_review_evidence(
    engine: &mut kiln_web_service::engine::Engine,
    run: &serde_json::Value,
    path: &str,
) -> crate::support::TestResult {
    let review_bytes = br#"{"verdict":"approve","reviewer":"recorded-checker","links":{"build":"https://example.invalid/review/1"}}"#;
    let body = super::report_body(
        run,
        super::ReportInput {
            name: "review.json",
            kind: "review",
            bytes: review_bytes,
        },
    )?;
    let response = super::post_report(engine, path, body)?;
    assert_eq!(response.status, 201);
    let review = crate::support::client::value(&response)?;
    assert_eq!(
        super::ptr_or_null(&review, "/report/evidence/accepted_gate"),
        false
    );
    let run_id = crate::support::client::str_field(run, "id")?;
    let evidence = crate::support::client::value(&super::get_viewer(
        engine,
        &format!("/api/runs/{run_id}/evidence"),
    )?)?;
    assert_eq!(
        super::ptr_or_null(&evidence, "/reports/0/id"),
        super::ptr_or_null(&review, "/id")
    );
    assert_eq!(
        super::ptr_or_null(&evidence, "/execution/attempt_id"),
        super::ptr_or_null(run, "/attempt_id")
    );
    Ok(())
}

#[test]
fn unavailable_reports_and_recorded_review_never_invent_test_results_or_gate_authority()
-> crate::support::TestResult {
    let (_root, profile, _) = crate::support::env::fixture()?;
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let mut engine = crate::support::env::open(profile, backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    let run =
        crate::support::client::value(&crate::support::client::start(&mut engine, "evidence")?)?;
    let path = super::report_path(&run)?;
    assert_unavailable_report(&mut engine, &run, &path)?;
    assert_recorded_review_evidence(&mut engine, &run, &path)?;
    let stale_body = super::report_body(
        &run,
        super::ReportInput {
            name: "stale.json",
            kind: "gate",
            bytes: br#"{"attempt_id":"another-attempt","verdict":"approve"}"#,
        },
    )?;
    assert_eq!(
        super::post_report(&mut engine, &path, stale_body)?.status,
        400
    );
    let entity_body = super::report_body(
        &run,
        super::ReportInput {
            name: "unsafe.xml",
            kind: "junit",
            bytes: br#"<!DOCTYPE x [<!ENTITY x SYSTEM "file:///etc/passwd">]><testsuite/>"#,
        },
    )?;
    assert_eq!(
        super::post_report(&mut engine, &path, entity_body)?.status,
        400
    );
    super::finish(&mut engine, &backend)?;
    let late_body = super::report_body(
        &run,
        super::ReportInput {
            name: "late.xml",
            kind: "junit",
            bytes: b"<testsuite/>",
        },
    )?;
    assert_eq!(
        super::post_report(&mut engine, &path, late_body)?.status,
        409
    );
    Ok(())
}
