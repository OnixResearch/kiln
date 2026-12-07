fn upload_patchgate_and_junit(
    engine: &mut kiln_web_service::engine::Engine,
    run_id: &str,
    sha1: &str,
    attempt_id: &str,
    execution: &serde_json::Value,
) -> super::super::kit::TestResult {
    let pg_doc = serde_json::json!({
        "schema": "kiln.patchgate.review.v1",
        "request_identity": "1".repeat(64),
        "observation": {
            "effect_id": "eff-pg-1", "candidate_id": "cand-1",
            "candidate_root": "2".repeat(64), "pipeline_revision": "rev-1",
            "provider_profile": "patchgate", "report_identity": "3".repeat(64),
            "isolated": true, "authorizes_acceptance": false,
            "reviews": [
                { "change": { "native_id": "c1" }, "decision": "accepted" },
                { "change": { "native_id": "c2" }, "decision": "unknown" }
            ]
        },
        "native_report": "raw patchgate output"
    });
    let pg_bytes = serde_json::to_vec(&pg_doc)?;
    let r1 = super::one::upload_report(
        engine,
        super::one::ReportUpload {
            run_id,
            source_revision: sha1,
            attempt_id,
            execution,
            kind: "review",
            name: "patchgate.json",
            payload: Some(&pg_bytes),
            unavailable: None,
        },
    )?;
    assert_eq!(r1.status, 201);
    let junit = br#"<testsuite tests="2" failures="0" errors="0" skipped="0"><testcase classname="c" name="t1"/><testcase classname="c" name="t2"/></testsuite>"#;
    let r2 = super::one::upload_report(
        engine,
        super::one::ReportUpload {
            run_id,
            source_revision: sha1,
            attempt_id,
            execution,
            kind: "junit",
            name: "junit.xml",
            payload: Some(junit),
            unavailable: None,
        },
    )?;
    assert_eq!(r2.status, 201);
    Ok(())
}

fn upload_provenance(
    engine: &mut kiln_web_service::engine::Engine,
    run_id: &str,
    sha1: &str,
    attempt_id: &str,
    execution: &serde_json::Value,
) -> super::super::kit::TestResult {
    let prov = serde_json::json!({
        "pull_request_url": "https://github.com/onixresearch/a/pull/42",
        "pull_request_state": "open",
        "stack_url": "https://github.com/onixresearch/a/stacks/7",
        "stack_state": "draft",
        "stacks": [
            { "url": "http://insecure.example/stack/1", "state": "open" },
            { "url": "https://token:secret@github.com/onixresearch/a/pull/99", "state": "open" }
        ]
    });
    let prov_bytes = serde_json::to_vec(&prov)?;
    let resp = super::one::upload_report(
        engine,
        super::one::ReportUpload {
            run_id,
            source_revision: sha1,
            attempt_id,
            execution,
            kind: "provenance",
            name: "publication.json",
            payload: Some(&prov_bytes),
            unavailable: None,
        },
    )?;
    assert_eq!(resp.status, 201);
    Ok(())
}

fn check_rbac_and_dispatches_view(
    engine: &mut kiln_web_service::engine::Engine,
    disp_run_id: &str,
) -> super::super::kit::TestResult {
    let worker = kiln_web_service::engine::Role::Worker;
    assert_eq!(
        super::super::setup::get(engine, "/api/runbooks/dispatches", worker)?.status,
        403
    );
    assert_eq!(
        super::super::setup::get(
            engine,
            &format!("/api/runbooks/dispatches/{disp_run_id}/rollup"),
            worker
        )?
        .status,
        403
    );
    let bad_body = engine.api_as(
        "GET",
        "/api/runbooks/dispatches",
        b"unexpected",
        &super::super::setup::operator(),
    )?;
    assert_eq!(bad_body.status, 400);
    assert_eq!(
        super::super::setup::json_body(&bad_body)?
            .pointer("/code")
            .and_then(serde_json::Value::as_str),
        Some("unexpected_body")
    );

    let page = super::super::setup::json_body(&super::super::setup::get(
        engine,
        "/api/runbooks/dispatches",
        kiln_web_service::engine::Role::Viewer,
    )?)?;
    for (path, expected) in [
        (
            "/schema",
            kiln_web_service::rollups::RUNBOOK_DISPATCHES_VIEW_SCHEMA,
        ),
        ("/dispatches/0/patchgate_receipt_state", "present"),
        ("/dispatches/0/verification_receipt_state", "present"),
    ] {
        assert_eq!(
            page.pointer(path).and_then(serde_json::Value::as_str),
            Some(expected)
        );
    }
    assert_eq!(
        page.pointer("/grants_authority")
            .and_then(serde_json::Value::as_bool),
        Some(false)
    );
    assert_eq!(
        page.pointer("/dispatches/0/pull_request_count")
            .and_then(serde_json::Value::as_u64),
        Some(2)
    );
    Ok(())
}

fn check_dispatch_rollup(
    engine: &mut kiln_web_service::engine::Engine,
    disp_run_id: &str,
) -> super::super::kit::TestResult {
    let rollup = super::super::setup::json_body(&super::super::setup::get(
        engine,
        &format!("/api/runbooks/dispatches/{disp_run_id}/rollup"),
        kiln_web_service::engine::Role::Viewer,
    )?)?;
    assert_eq!(
        rollup
            .pointer("/schema")
            .and_then(serde_json::Value::as_str),
        Some(kiln_web_service::rollups::RUNBOOK_ROLLUP_SCHEMA)
    );
    assert_eq!(
        rollup
            .pointer("/grants_authority")
            .and_then(serde_json::Value::as_bool),
        Some(false)
    );
    assert_eq!(
        rollup
            .pointer("/targets/0/patchgate_receipt/decision_counts/accepted")
            .and_then(serde_json::Value::as_u64),
        Some(1)
    );
    assert_eq!(
        rollup
            .pointer("/targets/0/patchgate_receipt/decision_counts/unknown")
            .and_then(serde_json::Value::as_u64),
        Some(1)
    );
    assert_eq!(
        rollup
            .pointer("/targets/0/patchgate_receipt/authorizes_acceptance")
            .and_then(serde_json::Value::as_bool),
        Some(false)
    );
    let prs = rollup
        .pointer("/targets/0/pull_requests")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing pull_requests")?;
    assert_eq!(
        prs.len(),
        2,
        "invalid http:// and userinfo URLs must be excluded: {prs:?}"
    );
    Ok(())
}

pub fn run_standalone_dispatch_phase(
    engine: &mut kiln_web_service::engine::Engine,
    backends: &super::super::kit::BackendMap,
    sha1: &str,
) -> super::super::kit::TestResult {
    let disp = super::super::setup::post(
        engine,
        "/api/runbooks/audit-rollup/dispatch",
        serde_json::json!({
            "request_id": "disp-1",
            "target": "onixresearch/a@refs/heads/main",
            "params": { "target_tag": "custom/param-path" }
        }),
    )?;
    assert_eq!(disp.status, 201);
    let disp_val = super::super::setup::json_body(&disp)?;
    let disp_run_id = super::super::setup::ptr_str(&disp_val, "/run_id")?.to_owned();
    let (attempt_id, _, execution) = super::one::fetch_binding_parts(engine, &disp_run_id)?;

    upload_patchgate_and_junit(engine, &disp_run_id, sha1, &attempt_id, &execution)?;
    upload_provenance(engine, &disp_run_id, sha1, &attempt_id, &execution)?;
    {
        let mut map = backends.lock();
        let entry = map.get_mut("proj-a").ok_or("proj-a backend missing")?;
        entry.outcome = Some(kiln_ci_core::domain::Outcome::Success);
        entry.sequence = entry.sequence.saturating_add(1);
    }
    engine.poll()?;
    check_rbac_and_dispatches_view(engine, &disp_run_id)?;
    check_dispatch_rollup(engine, &disp_run_id)?;
    Ok(())
}
