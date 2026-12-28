use base64::Engine as _;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const MIXED: &[u8] = include_bytes!("fixtures/reports/junit-mixed.xml");
const PASS: &[u8] = include_bytes!("fixtures/reports/junit-pass.xml");
const COBERTURA: &[u8] = include_bytes!("fixtures/reports/cobertura.xml");
const LCOV: &[u8] = include_bytes!("fixtures/reports/lcov.info");
const GATE: &[u8] = include_bytes!("fixtures/reports/gate.json");

fn binding() -> kiln_web_service::reports::ReportBinding {
    kiln_web_service::reports::ReportBinding {
        run_id: "run-1".into(),
        source_revision: "0123456789abcdef".into(),
        attempt_id: "attempt-1".into(),
        execution: serde_json::json!({"provider_namespace":"lattice","native_id":"execution-1"}),
        node_id: "test".into(),
    }
}

fn upload(
    bytes: &[u8],
    kind: kiln_web_service::reports::ReportKind,
) -> kiln_web_service::reports::ReportUpload {
    kiln_web_service::reports::ReportUpload {
        binding: binding(),
        kind,
        name: "results/report.xml".into(),
        body_base64: Some(base64::engine::general_purpose::STANDARD.encode(bytes)),
        blake3: Some(kiln_web_service::reports::Blake3Hex::of_bytes(bytes)),
        unavailable: None,
    }
}

#[test]
fn junit_preserves_real_outcomes_failure_text_skips_and_source_identity() -> TestResult {
    let report = kiln_web_service::reports::parse(
        kiln_web_service::reports::ReportKind::Junit,
        MIXED,
        &binding(),
    )?;
    assert_eq!(
        report.source_blake3,
        blake3::hash(MIXED).to_hex().to_string()
    );
    assert_eq!(report.source_bytes, MIXED.len());
    let tests = report.tests.ok_or("test report absent")?;
    assert_eq!(
        (
            tests.total,
            tests.passed,
            tests.failed,
            tests.errors,
            tests.skipped
        ),
        (4, 1, 1, 1, 1)
    );
    let [passed, failed, errored, skipped] = tests.cases.as_slice() else {
        return Err("mixed report case count differs".into());
    };
    assert_eq!(failed.status, kiln_web_service::reports::CaseStatus::Failed);
    assert_eq!(failed.message.as_deref(), Some("expected 403 & got 200"));
    assert_eq!(
        failed.details.as_deref(),
        Some("assertion failed\nexpected: 403\nactual: 200")
    );
    assert_eq!(errored.status, kiln_web_service::reports::CaseStatus::Error);
    assert_eq!(
        skipped.status,
        kiln_web_service::reports::CaseStatus::Skipped
    );
    assert_eq!(passed.file.as_deref(), Some("src/api.rs"));
    assert_eq!(passed.line, Some(7));
    let pass = kiln_web_service::reports::parse(
        kiln_web_service::reports::ReportKind::Junit,
        PASS,
        &binding(),
    )?
    .tests
    .ok_or("test report absent")?;
    assert_eq!(
        (
            pass.total,
            pass.passed,
            pass.failed,
            pass.errors,
            pass.skipped
        ),
        (2, 2, 0, 0, 0)
    );
    assert_eq!(pass.duration_seconds, Some(0.4));
    Ok(())
}

#[test]
fn junit_rejects_malformed_entities_ambiguous_cases_and_invalid_metrics() {
    for bytes in [
        include_bytes!("fixtures/reports/junit-xxe.xml").as_slice(),
        include_bytes!("fixtures/reports/junit-malformed.xml").as_slice(),
        b"<testsuite><testcase name='x'/><testcase name='x'/></testsuite>",
        b"<testsuite tests='2'><testcase name='x'/></testsuite>",
        b"<testsuite><testcase name='x'><failure/><skipped/></testcase></testsuite>",
        b"<testsuite><testcase name='x' time='NaN'/></testsuite>",
        b"<testsuite><testcase name='x' time='inf'/></testsuite>",
        b"<testsuite><testcase name='x' time='-1'/></testsuite>",
        b"<testsuite><testcase name='x' name='y'/></testsuite>",
        b"<testsuite><testcase name='x' status='failed'/></testsuite>",
        b"<testsuite><testcase name='x'><unknown/></testcase></testsuite>",
        b"<testsuite><testcase name='&unknown;'/></testsuite>",
    ] {
        assert!(
            kiln_web_service::reports::parse(
                kiln_web_service::reports::ReportKind::Junit,
                bytes,
                &binding()
            )
            .is_err()
        );
    }
}

#[test]
fn report_bounds_reject_bytes_depth_fields_and_case_count() {
    let max_bytes = kiln_web_service::reports::MAX_REPORT_BYTES;
    assert!(
        kiln_web_service::reports::parse(
            kiln_web_service::reports::ReportKind::Junit,
            &vec![b'x'; max_bytes + 1],
            &binding()
        )
        .is_err()
    );
    let deep = format!(
        "<testsuite>{}<testcase name='x'/>{}</testsuite>",
        "<testsuite>".repeat(65),
        "</testsuite>".repeat(65)
    );
    assert!(
        kiln_web_service::reports::parse(
            kiln_web_service::reports::ReportKind::Junit,
            deep.as_bytes(),
            &binding()
        )
        .is_err()
    );
    let field = format!(
        "<testsuite><testcase name='{}'/></testsuite>",
        "x".repeat(65_537)
    );
    assert!(
        kiln_web_service::reports::parse(
            kiln_web_service::reports::ReportKind::Junit,
            field.as_bytes(),
            &binding()
        )
        .is_err()
    );
    let limit = kiln_web_service::reports::MAX_ITEMS;
    let mut cases = String::with_capacity(limit.saturating_mul(24).saturating_add(32));
    cases.push_str("<testsuite>");
    for i in 0..=limit {
        cases.push_str(&format!("<testcase name='{i}'/>"));
    }
    cases.push_str("</testsuite>");
    assert!(
        kiln_web_service::reports::parse(
            kiln_web_service::reports::ReportKind::Junit,
            cases.as_bytes(),
            &binding()
        )
        .is_err()
    );
}

#[test]
fn cobertura_and_lcov_preserve_equivalent_real_line_and_branch_counts() -> TestResult {
    let xml = kiln_web_service::reports::parse(
        kiln_web_service::reports::ReportKind::Cobertura,
        COBERTURA,
        &binding(),
    )?
    .coverage
    .ok_or("coverage report absent")?;
    let lcov = kiln_web_service::reports::parse(
        kiln_web_service::reports::ReportKind::Lcov,
        LCOV,
        &binding(),
    )?
    .coverage
    .ok_or("coverage report absent")?;
    for coverage in [&xml, &lcov] {
        assert_eq!((coverage.lines_found, coverage.lines_hit), (3, 2));
        assert_eq!(
            (coverage.branches_found, coverage.branches_hit),
            (Some(2), Some(1))
        );
        assert_eq!(coverage.line_rate, Some(2.0 / 3.0));
        assert_eq!(coverage.branch_rate, Some(0.5));
        let [file] = coverage.files.as_slice() else {
            return Err("coverage file count differs".into());
        };
        let [_, missed, _] = file.lines.as_slice() else {
            return Err("coverage line count differs".into());
        };
        assert_eq!(file.path, "src/api.rs");
        assert_eq!(missed.number, 8);
        assert_eq!(missed.hits, 0);
    }
    assert_eq!(xml.files, lcov.files);
    Ok(())
}

#[test]
fn coverage_rejects_false_totals_duplicate_lines_nonfinite_and_traversal() -> TestResult {
    let base = String::from_utf8(COBERTURA.to_vec())?;
    for (from, to) in [
        ("lines-covered=\"2\"", "lines-covered=\"3\""),
        ("line-rate=\"0.666667\"", "line-rate=\"NaN\""),
        ("src/api.rs", "../secret"),
        ("50% (1/2)", "150% (3/2)"),
        ("number=\"9\"", "number=\"7\""),
    ] {
        let mutated = base.replace(from, to);
        assert!(
            kiln_web_service::reports::parse(
                kiln_web_service::reports::ReportKind::Cobertura,
                mutated.as_bytes(),
                &binding()
            )
            .is_err()
        );
    }
    for text in [
        "SF:src/a.rs\nDA:1,0\nLF:1\nLH:1\nend_of_record\n",
        "SF:src/a.rs\nDA:1,0\nDA:1,1\nend_of_record\n",
        "SF:src/a.rs\nBRDA:1,0,0,NaN\nend_of_record\n",
        "SF:src/a.rs\nFNF:1\nFNH:2\nend_of_record\n",
        "SF:src/a.rs\nFN:1,f\nFN:2,f\nend_of_record\n",
        "SF:src/a.rs\nDA:1,1\n",
        "SF:../outside\nDA:1,1\nend_of_record\n",
    ] {
        assert!(
            kiln_web_service::reports::parse(
                kiln_web_service::reports::ReportKind::Lcov,
                text.as_bytes(),
                &binding()
            )
            .is_err()
        );
    }
    let unknown = kiln_web_service::reports::parse(
        kiln_web_service::reports::ReportKind::Lcov,
        b"SF:src/empty.rs\nLF:0\nLH:0\nend_of_record\n",
        &binding(),
    )?
    .coverage
    .ok_or("coverage report absent")?;
    assert_eq!(unknown.line_rate, None);
    assert_eq!(unknown.branch_rate, None);
    assert_eq!(unknown.branches_found, None);
    assert_eq!(unknown.branches_hit, None);
    assert!(
        kiln_web_service::reports::parse(
            kiln_web_service::reports::ReportKind::Cobertura,
            b"<coverage/>",
            &binding()
        )
        .is_err()
    );
    let minimal = b"<coverage><packages><package><classes><class filename='src/a.rs'><lines><line number='1' hits='0'/></lines></class></classes></package></packages></coverage>";
    let no_branches = kiln_web_service::reports::parse(
        kiln_web_service::reports::ReportKind::Cobertura,
        minimal,
        &binding(),
    )?
    .coverage
    .ok_or("coverage report absent")?;
    assert_eq!(no_branches.lines_hit, 0);
    assert_eq!(no_branches.line_rate, Some(0.0));
    assert_eq!(no_branches.branches_found, None);
    Ok(())
}

#[path = "reports/extra.rs"]
mod extra;
