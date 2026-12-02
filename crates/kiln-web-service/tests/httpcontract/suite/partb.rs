fn assert_schema_mutations(
    body: &serde_json::Value,
    projects: &serde_json::Value,
    components: &serde_json::Value,
) -> crate::harness::TestResult {
    let mut missing_field = body.clone();
    let _removed = missing_field
        .as_object_mut()
        .ok_or("projects object absent")?
        .remove("enrolled");
    let mut wrong_type = body.clone();
    let _previous = wrong_type
        .as_object_mut()
        .ok_or("projects object absent")?
        .insert("available".into(), serde_json::json!("not a list"));
    let mut extra = body.clone();
    let _previous = extra
        .as_object_mut()
        .ok_or("projects object absent")?
        .insert("unexpected".into(), serde_json::json!(1));
    for mutation in [missing_field, wrong_type, extra] {
        let bytes = serde_json::to_vec(&mutation)?;
        assert_eq!(
            crate::rules::classify(&crate::rules::ClassifyInput {
                status: 200,
                body: &bytes,
                is_truncated: false,
                schema: projects,
                components,
            }),
            "schema_mismatch",
            "{mutation}"
        );
    }
    assert_eq!(
        crate::rules::classify(&crate::rules::ClassifyInput {
            status: 200,
            body: b"{\"available\":",
            is_truncated: false,
            schema: projects,
            components,
        }),
        "schema_mismatch"
    );
    Ok(())
}

#[test]
fn http_contract_bounded_client_classification() -> crate::harness::TestResult {
    let openapi = crate::rules::load_openapi()?;
    let components = openapi
        .get("components")
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    let projects = crate::rules::schema_for(&openapi, "ProjectList");
    let (_root, profile, _rev) = crate::harness::fixture()?;
    let mut engine = crate::harness::open(
        profile,
        std::sync::Arc::new(parking_lot::Mutex::new(crate::mock::Backend::new())),
    )?;
    let real = crate::harness::get(
        &mut engine,
        "/api/projects",
        kiln_web_service::engine::Role::Operator,
    )?;
    let forbidden = crate::harness::get(
        &mut engine,
        "/api/projects",
        kiln_web_service::engine::Role::Worker,
    )?;
    let missing = crate::harness::get(
        &mut engine,
        "/api/runs/no-such-run",
        kiln_web_service::engine::Role::Viewer,
    )?;
    let oversized = vec![b' '; crate::harness::CLIENT_BODY_LIMIT.saturating_add(1)];
    for (status, body, is_truncated, expected) in [
        (real.status, real.body.as_slice(), false, "ok"),
        (
            forbidden.status,
            forbidden.body.as_slice(),
            false,
            "authorization",
        ),
        (missing.status, missing.body.as_slice(), false, "not_found"),
        (401, b"{}".as_slice(), false, "authentication"),
        (418, b"{}".as_slice(), false, "unknown"),
        (200, oversized.as_slice(), false, "transport"),
        (real.status, real.body.as_slice(), true, "transport"),
    ] {
        assert_eq!(
            crate::rules::classify(&crate::rules::ClassifyInput {
                status,
                body,
                is_truncated,
                schema: &projects,
                components: &components,
            }),
            expected
        );
    }
    let body = crate::harness::value(&real)?;
    assert_schema_mutations(&body, &projects, &components)
}

#[test]
fn http_contract_golden_error_bodies_match_real_responses() -> crate::harness::TestResult {
    let (_root, profile, _rev) = crate::harness::fixture()?;
    let mut engine = crate::harness::open(
        profile,
        std::sync::Arc::new(parking_lot::Mutex::new(crate::mock::Backend::new())),
    )?;
    for (path, role, status, golden) in [
        (
            "/api/projects",
            kiln_web_service::engine::Role::Worker,
            403,
            "error-authentication.json",
        ),
        (
            "/api/runs/no-such-run",
            kiln_web_service::engine::Role::Viewer,
            404,
            "error-missing-run.json",
        ),
        (
            "/api/runs?limit=0",
            kiln_web_service::engine::Role::Viewer,
            400,
            "error-page-bound.json",
        ),
    ] {
        let response = crate::harness::get(&mut engine, path, role)?;
        assert_eq!(response.status, status, "{path}");
        let golden_path = format!(
            "{}/tests/http-contract/{golden}",
            env!("CARGO_MANIFEST_DIR")
        );
        let expected: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(golden_path)?)?;
        assert_eq!(crate::harness::value(&response)?, expected, "{path}");
    }
    Ok(())
}
