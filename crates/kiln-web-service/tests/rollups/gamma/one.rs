use base64::Engine as _;

pub struct ReportUpload<'a> {
    pub run_id: &'a str,
    pub source_revision: &'a str,
    pub attempt_id: &'a str,
    pub execution: &'a serde_json::Value,
    pub kind: &'a str,
    pub name: &'a str,
    pub payload: Option<&'a [u8]>,
    pub unavailable: Option<&'a str>,
}

pub fn upload_report(
    engine: &mut kiln_web_service::engine::Engine,
    upload: ReportUpload<'_>,
) -> super::super::kit::TestResult<kiln_web_service::engine::ApiResponse> {
    let (body_base64, blake3) = match upload.payload {
        Some(bytes) => (
            Some(base64::engine::general_purpose::STANDARD.encode(bytes)),
            Some(blake3::hash(bytes).to_hex().to_string()),
        ),
        None => (None, None),
    };
    let req = serde_json::json!({
        "run_id": upload.run_id,
        "source_revision": upload.source_revision,
        "attempt_id": upload.attempt_id,
        "execution": upload.execution,
        "node_id": "job",
        "kind": upload.kind,
        "name": upload.name,
        "body_base64": body_base64,
        "blake3": blake3,
        "unavailable": upload.unavailable,
    });
    let bytes = serde_json::to_vec(&req)?;
    Ok(engine.api(
        "POST",
        &format!("/api/runs/{}/reports", upload.run_id),
        &bytes,
        kiln_web_service::engine::Role::Worker,
    )?)
}

pub fn fetch_binding_parts(
    engine: &mut kiln_web_service::engine::Engine,
    run_id: &str,
) -> super::super::kit::TestResult<(String, String, serde_json::Value)> {
    let bind = super::super::setup::json_body(&super::super::setup::get(
        engine,
        &format!("/api/runs/{run_id}/execution-binding"),
        kiln_web_service::engine::Role::Operator,
    )?)?;
    let att = super::super::setup::ptr_str(&bind, "/plan/attempt_id")?.to_owned();
    let rev =
        super::super::setup::ptr_str(&bind, "/binding/source/exact_revision/native_id")?.to_owned();
    let exec = bind.get("execution").ok_or("missing execution")?.clone();
    Ok((att, rev, exec))
}

pub fn reset_fanout_backends(backends: &super::super::kit::BackendMap) {
    let mut map = backends.lock();
    for (pid, outcome, is_unknown) in [
        ("proj-a", Some(kiln_ci_core::domain::Outcome::Pending), false),
        ("proj-b", Some(kiln_ci_core::domain::Outcome::Pending), false),
        ("proj-c", None, true),
    ] {
        map.insert(
            pid.to_owned(),
            super::super::kit::ProjectBackend {
                outcome,
                should_fail_unknown: is_unknown,
                sequence: 0,
                plans: std::collections::BTreeMap::new(),
            },
        );
    }
}

pub fn upload_fanout_child_reports(
    engine: &mut kiln_web_service::engine::Engine,
    run_a: &str,
    run_b: &str,
) -> super::super::kit::TestResult {
    let (att_a, rev_a, exec_a) = fetch_binding_parts(engine, run_a)?;
    let r_a = upload_report(
        engine,
        ReportUpload {
            run_id: run_a,
            source_revision: &rev_a,
            attempt_id: &att_a,
            execution: &exec_a,
            kind: "review",
            name: "patchgate.json",
            payload: None,
            unavailable: Some("missing"),
        },
    )?;
    assert_eq!(r_a.status, 201);

    let (att_b, rev_b, exec_b) = fetch_binding_parts(engine, run_b)?;
    let other_review = serde_json::to_vec(&serde_json::json!({
        "schema": "custom.review.v1",
        "summary": "ok"
    }))?;
    let r_b = upload_report(
        engine,
        ReportUpload {
            run_id: run_b,
            source_revision: &rev_b,
            attempt_id: &att_b,
            execution: &exec_b,
            kind: "review",
            name: "other-review.json",
            payload: Some(&other_review),
            unavailable: None,
        },
    )?;
    assert_eq!(r_b.status, 201);
    Ok(())
}
