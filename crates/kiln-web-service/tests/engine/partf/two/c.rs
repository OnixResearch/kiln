fn configure_review_node(
    profile: &mut kiln_web_service::profile::ServiceProfile,
) -> crate::support::TestResult {
    let project = profile
        .projects
        .first_mut()
        .ok_or_else(|| "fixture project missing".to_owned())?;
    let review = project
        .workflow
        .nodes
        .first_mut()
        .ok_or_else(|| "fixture node missing".to_owned())?;
    review.id = "review".into();
    review.kind = "review".into();
    review.effect_class = kiln_adapter_github::profile::ConfigEffectClass::Custom;
    Ok(())
}

fn has_patchgate_review(retained: &serde_json::Value) -> crate::support::TestResult<bool> {
    let reports = crate::support::client::field(retained, "reports")?
        .as_array()
        .ok_or_else(|| "reports array missing".to_owned())?;
    Ok(reports.iter().any(|report| {
        let is_review = report.get("kind").and_then(serde_json::Value::as_str) == Some("review");
        let is_patchgate = report
            .pointer("/report/evidence/document/schema")
            .and_then(serde_json::Value::as_str)
            == Some("kiln.patchgate.review.v1");
        is_review && is_patchgate
    }))
}

#[test]
fn review_node_retains_a_patchgate_receipt_as_run_bound_evidence() -> crate::support::TestResult {
    let (_root, mut profile, _) = crate::support::env::fixture()?;
    configure_review_node(&mut profile)?;
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let mut engine = crate::support::env::open(profile, backend)?;
    crate::support::client::enroll(&mut engine)?;
    let run =
        crate::support::client::value(&crate::support::client::start(&mut engine, "patchgate")?)?;
    let receipt = serde_json::json!({
        "schema": "kiln.patchgate.review.v1",
        "request_identity": "0".repeat(64),
        "observation": {"authorizes_acceptance": false, "reviews": []},
        "native_report": "{}",
    });
    let bytes = serde_json::to_vec(&receipt).map_err(crate::support::err)?;
    let mut upload = super::report_body(
        &run,
        super::ReportInput {
            name: "patchgate-review.json",
            kind: "review",
            bytes: &bytes,
        },
    )?;
    crate::support::client::set(&mut upload, "node_id", serde_json::json!("review"))?;
    let path = super::report_path(&run)?;
    let response = crate::support::client::call(
        &mut engine,
        "POST",
        &path,
        upload,
        kiln_web_service::engine::Role::Worker,
    )?;
    assert_eq!(response.status, 201);
    let record = crate::support::client::value(&response)?;
    assert_eq!(
        super::ptr_or_null(&record, "/report/evidence/document/schema"),
        "kiln.patchgate.review.v1"
    );
    assert_eq!(
        super::ptr_or_null(&record, "/report/evidence/accepted_gate"),
        false
    );
    let retained = crate::support::client::value(&crate::support::client::get(
        &mut engine,
        &path,
        kiln_web_service::engine::Role::Viewer,
    )?)?;
    assert!(has_patchgate_review(&retained)?);
    Ok(())
}
