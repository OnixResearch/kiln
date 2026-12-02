fn assert_upload_rejections(
    engine: &mut kiln_web_service::engine::Engine,
    path: &str,
    upload: &serde_json::Value,
) -> crate::support::TestResult {
    for role in [
        kiln_web_service::engine::Role::Operator,
        kiln_web_service::engine::Role::Viewer,
    ] {
        assert_eq!(
            crate::support::client::call(engine, "POST", path, upload.clone(), role)?.status,
            403
        );
    }
    for (field, replacement) in [
        ("run_id", serde_json::json!("another-run")),
        ("attempt_id", serde_json::json!("old-attempt")),
        ("source_revision", serde_json::json!("b".repeat(40))),
        ("node_id", serde_json::json!("other-node")),
    ] {
        let mut stale = upload.clone();
        crate::support::client::set(&mut stale, field, replacement)?;
        assert_eq!(super::post_report(engine, path, stale)?.status, 409);
    }
    let mut execution = upload.clone();
    *execution
        .pointer_mut("/execution/native_id")
        .ok_or_else(|| "native execution missing".to_owned())? =
        serde_json::json!("foreign-execution");
    assert_eq!(super::post_report(engine, path, execution)?.status, 409);
    let mut malformed = upload.clone();
    crate::support::client::set(&mut malformed, "body_base64", serde_json::json!("broken"))?;
    assert_eq!(super::post_report(engine, path, malformed)?.status, 400);
    Ok(())
}

fn upload_first_run_reports(
    engine: &mut kiln_web_service::engine::Engine,
    first: &serde_json::Value,
    passed: &[u8],
) -> crate::support::TestResult<String> {
    let path = super::report_path(first)?;
    let upload = super::report_body(
        first,
        super::ReportInput {
            name: "reports/unit.xml",
            kind: "junit",
            bytes: passed,
        },
    )?;
    assert_upload_rejections(engine, &path, &upload)?;
    let response = super::post_report(engine, &path, upload.clone())?;
    assert_eq!(response.status, 201);
    let first_record = crate::support::client::value(&response)?;
    assert_eq!(super::ptr_or_null(&first_record, "/report/tests/passed"), 1);
    assert_eq!(super::ptr_or_null(&first_record, "/report/tests/failed"), 0);
    let raw_path = super::ptr_or_null(&first_record, "/artifact/download_path")
        .as_str()
        .ok_or_else(|| "download path missing".to_owned())?
        .to_owned();
    assert_eq!(super::get_viewer(engine, &raw_path)?.body, passed);
    assert_eq!(
        super::post_report(engine, &path, upload)?.body,
        response.body
    );
    let coverage = b"SF:src/lib.rs\nDA:1,1\nDA:2,0\nLF:2\nLH:1\nend_of_record\n";
    let coverage_body = super::report_body(
        first,
        super::ReportInput {
            name: "coverage/lcov.info",
            kind: "lcov",
            bytes: coverage,
        },
    )?;
    assert_eq!(
        super::post_report(engine, &path, coverage_body)?.status,
        201
    );
    Ok(raw_path)
}

fn upload_second_run_reports(
    engine: &mut kiln_web_service::engine::Engine,
    second: &serde_json::Value,
) -> crate::support::TestResult<(String, serde_json::Value)> {
    let second_path = super::report_path(second)?;
    let failed = br#"<testsuite name="unit" tests="1" failures="1"><testcase name="stable" classname="Example"><failure message="expected A">observed B</failure></testcase></testsuite>"#;
    let failed_body = super::report_body(
        second,
        super::ReportInput {
            name: "reports/unit.xml",
            kind: "junit",
            bytes: failed,
        },
    )?;
    assert_eq!(
        super::post_report(engine, &second_path, failed_body)?.status,
        201
    );
    let better = b"SF:src/lib.rs\nDA:1,1\nDA:2,3\nLF:2\nLH:2\nend_of_record\n";
    let better_body = super::report_body(
        second,
        super::ReportInput {
            name: "coverage/lcov.info",
            kind: "lcov",
            bytes: better,
        },
    )?;
    assert_eq!(
        super::post_report(engine, &second_path, better_body)?.status,
        201
    );
    let reports = crate::support::client::value(&super::get_viewer(engine, &second_path)?)?;
    assert_eq!(super::ptr_or_null(&reports, "/summary/tests/failed"), 1);
    assert_eq!(
        super::ptr_or_null(&reports, "/summary/coverage/0/coverage/line_rate"),
        1.0
    );
    assert_eq!(super::ptr_or_null(&reports, "/flaky_history/0/passed"), 1);
    assert_eq!(super::ptr_or_null(&reports, "/flaky_history/0/failed"), 1);
    assert_eq!(
        super::ptr_or_null(&reports, "/reports/0/report/tests/cases/0/details"),
        "observed B"
    );
    Ok((second_path, reports))
}

fn assert_run_comparison(
    engine: &mut kiln_web_service::engine::Engine,
    first: &serde_json::Value,
    second: &serde_json::Value,
) -> crate::support::TestResult {
    let first_id = crate::support::client::str_field(first, "id")?;
    let second_id = crate::support::client::str_field(second, "id")?;
    let compare = format!("/api/runs/{second_id}/compare?other={first_id}");
    let comparison = crate::support::client::value(&super::get_viewer(engine, &compare)?)?;
    assert_eq!(
        super::ptr_or_null(&comparison, "/test_changes/0/current"),
        "failed"
    );
    assert_eq!(
        super::ptr_or_null(&comparison, "/test_changes/0/other"),
        "passed"
    );
    assert_eq!(
        super::ptr_or_null(&comparison, "/reports/other/coverage/0/coverage/line_rate"),
        0.5
    );
    assert_eq!(
        super::get_viewer(engine, "/api/runs/absent/compare?other=missing")?.status,
        404
    );
    assert_eq!(
        super::get_viewer(
            engine,
            &format!("/api/runs/{first_id}/compare?other=missing")
        )?
        .status,
        404
    );
    Ok(())
}

#[test]
fn reports_preserve_raw_bytes_bind_exact_attempt_and_compare_real_test_coverage_history()
-> crate::support::TestResult {
    let (_root, profile, _) = crate::support::env::fixture()?;
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    let first =
        crate::support::client::value(&crate::support::client::start(&mut engine, "first")?)?;
    let passed = br#"<testsuite name="unit" tests="1" failures="0"><testcase name="stable" classname="Example" time="0.1"/></testsuite>"#;
    let raw_path = upload_first_run_reports(&mut engine, &first, passed)?;
    super::finish(&mut engine, &backend)?;
    {
        let mut state = backend.lock();
        state.is_terminal = false;
        state.sequence += 1;
    }
    let second =
        crate::support::client::value(&crate::support::client::start(&mut engine, "second")?)?;
    let (second_path, reports) = upload_second_run_reports(&mut engine, &second)?;
    assert_run_comparison(&mut engine, &first, &second)?;
    drop(engine);
    let mut reopened = crate::support::env::open(profile, backend)?;
    assert_eq!(super::get_viewer(&mut reopened, &raw_path)?.body, passed);
    assert_eq!(
        crate::support::client::value(&super::get_viewer(&mut reopened, &second_path)?)?,
        reports
    );
    Ok(())
}
