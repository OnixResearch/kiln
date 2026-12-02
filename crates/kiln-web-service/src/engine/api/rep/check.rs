pub(super) type TestKey = (String, String, String, String, String);

pub(super) fn binding(
    run: &crate::engine::model::RunRecord,
    node: &str,
) -> Result<crate::reports::ReportBinding, String> {
    let execution = &run
        .observation
        .as_ref()
        .ok_or("execution unavailable")?
        .execution;
    Ok(crate::reports::ReportBinding {
        run_id: run.id.clone(),
        source_revision: run.source.exact_revision.native_id.as_str().into(),
        attempt_id: run.plan.attempt_id.as_str().into(),
        execution: serde_json::to_value(execution).map_err(|_| "execution encoding failed")?,
        node_id: node.into(),
    })
}

pub(super) fn record_digest(
    run: &str,
    upload: &crate::reports::ReportUpload,
) -> Result<String, String> {
    Ok(crate::engine::identity(&(
        "kiln.web-report.v1",
        run,
        &upload.binding,
        &upload.kind,
        &upload.name,
        &upload.blake3,
        &upload.unavailable,
    ))?
    .as_str()
    .into())
}

fn validate_record<'a>(
    run: &crate::engine::model::RunRecord,
    record: &'a crate::engine::model::ReportRecord,
    names: &mut std::collections::BTreeSet<(&'a str, &'a str, String)>,
) -> Result<usize, String> {
    let expected = binding(run, &record.node_id)?;
    let kind_json =
        serde_json::to_string(&record.kind).map_err(|_| "report kind encoding failed")?;
    let execution_json =
        serde_json::to_value(&record.execution).map_err(|_| "report execution encoding failed")?;
    if record.attempt_id != run.plan.attempt_id
        || record.source_revision != expected.source_revision
        || execution_json != expected.execution
        || !run
            .plan
            .nodes
            .iter()
            .any(|n| n.id.as_str() == record.node_id)
        || !names.insert((record.node_id.as_str(), record.name.as_str(), kind_json))
        || !crate::reports::safe_relative_path(std::path::Path::new(&record.name))
    {
        return Err("stored report binding conflict".into());
    }
    let upload = crate::reports::ReportUpload {
        binding: expected,
        kind: record.kind,
        name: record.name.clone(),
        body_base64: None,
        blake3: record.report.as_ref().map(|r| r.source_blake3.clone()),
        unavailable: record.unavailable.clone(),
    };
    if record_digest(&run.id, &upload)? != record.id {
        return Err("stored report identity conflict".into());
    }
    match (&record.report, &record.artifact, &record.unavailable) {
        (Some(report), Some(artifact), None)
            if report.kind == record.kind
                && report.source_bytes == artifact.bytes
                && report.source_blake3 == artifact.blake3
                && run.artifacts.iter().any(|a| {
                    a.id == artifact.id
                        && a.blake3 == artifact.blake3
                        && a.bytes == artifact.bytes
                        && a.node_id == record.node_id
                }) =>
        {
            Ok(artifact.bytes)
        }
        (None, None, Some(reason)) if reason == "missing" || reason == "unreadable" => Ok(0),
        _ => Err("stored report content linkage conflict".into()),
    }
}

pub(super) fn validate_run(run: &crate::engine::model::RunRecord) -> Result<(), String> {
    if run.reports.len() > crate::reports::MAX_REPORTS {
        return Err("report retention exceeded".into());
    }
    // The independent verifier retains exact native check bytes, not uploaded
    // normalized report envelopes. Its provenance validator binds every raw
    // record to the canonical source, check, receipt and retained artifact.
    if run.is_independent_verification() {
        return crate::engine::verify::proof::validate_check_reports(run);
    }
    let mut names = std::collections::BTreeSet::new();
    let mut total = 0usize;
    for record in &run.reports {
        let added = validate_record(run, record, &mut names)?;
        total = total.checked_add(added).ok_or("report byte overflow")?;
    }
    if total > crate::reports::MAX_TOTAL_REPORT_BYTES {
        return Err("total report byte bound exceeded".into());
    }
    Ok(())
}

pub(super) fn verify_retained_files(
    run: &crate::engine::model::RunRecord,
    directory: &std::path::Path,
) -> Result<(), String> {
    for record in &run.reports {
        if let (Some(artifact), Some(report)) = (&record.artifact, &record.report) {
            let bytes = crate::engine::model::store::read_retained(
                directory,
                &artifact.id,
                artifact.bytes,
                &artifact.blake3,
            )?;
            let expected = binding(run, &record.node_id)?;
            if &crate::reports::parse(record.kind, &bytes, &expected)? != report {
                return Err("retained normalized report conflict".into());
            }
        }
    }
    Ok(())
}

pub(super) fn build_summary(run: &crate::engine::model::RunRecord) -> serde_json::Value {
    let tests: Vec<_> = run
        .reports
        .iter()
        .filter_map(|r| r.report.as_ref()?.tests.as_ref())
        .collect();
    let tests_json = if tests.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::json!({
            "total": tests.iter().map(|t| t.total).sum::<u64>(),
            "passed": tests.iter().map(|t| t.passed).sum::<u64>(),
            "failed": tests.iter().map(|t| t.failed).sum::<u64>(),
            "errors": tests.iter().map(|t| t.errors).sum::<u64>(),
            "skipped": tests.iter().map(|t| t.skipped).sum::<u64>(),
        })
    };
    let coverage: Vec<_> = run
        .reports
        .iter()
        .filter_map(|r| {
            let c = r.report.as_ref()?.coverage.as_ref()?;
            Some(serde_json::json!({
                "report_id": r.id,
                "node_id": r.node_id,
                "name": r.name,
                "coverage": {
                    "format": c.format,
                    "lines_found": c.lines_found,
                    "lines_hit": c.lines_hit,
                    "branches_found": c.branches_found,
                    "branches_hit": c.branches_hit,
                    "line_rate": c.line_rate,
                    "branch_rate": c.branch_rate,
                }
            }))
        })
        .collect();
    serde_json::json!({
        "tests": tests_json,
        "coverage": if coverage.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::json!(coverage)
        },
    })
}

pub(super) fn extract_cases(
    run: &crate::engine::model::RunRecord,
) -> std::collections::BTreeMap<TestKey, crate::reports::CaseStatus> {
    run.reports
        .iter()
        .flat_map(|record| {
            record
                .report
                .as_ref()
                .and_then(|r| r.tests.as_ref())
                .into_iter()
                .flat_map(move |tests| {
                    tests.cases.iter().map(move |case| {
                        (
                            (
                                record.node_id.clone(),
                                record.name.clone(),
                                case.suite.clone(),
                                case.class_name.clone(),
                                case.name.clone(),
                            ),
                            case.status,
                        )
                    })
                })
        })
        .collect()
}
