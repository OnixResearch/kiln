fn assert_method_and_role_rejections(
    fixture: &crate::store::Fixture,
    browser: &kiln_web_service::cobs::Browser,
    detail: &str,
) -> crate::helpers::TestResult {
    for (method, body, role, status, code) in [
        (
            "GET",
            b"".as_slice(),
            kiln_web_service::engine::Role::Worker,
            403,
            "worker_scope",
        ),
        (
            "POST",
            b"".as_slice(),
            kiln_web_service::engine::Role::Operator,
            405,
            "cobs_read_only",
        ),
        (
            "DELETE",
            b"".as_slice(),
            kiln_web_service::engine::Role::Operator,
            405,
            "cobs_read_only",
        ),
        (
            "GET",
            b"{}".as_slice(),
            kiln_web_service::engine::Role::Viewer,
            400,
            "unexpected_body",
        ),
    ] {
        for target in ["/api/cobs", detail] {
            let response = browser.response(method, target, body, role);
            assert_eq!(response.status, status);
            let parsed = crate::helpers::value(&response)?;
            assert_eq!(*crate::helpers::member(&parsed, "code")?, code);
            fixture.assert_private(&response)?;
        }
    }
    Ok(())
}

fn assert_invalid_object_id_rejections(
    browser: &kiln_web_service::cobs::Browser,
    detail: &str,
    type_name: &str,
) -> crate::helpers::TestResult {
    crate::helpers::rejects(
        browser,
        &format!("{detail}&q=ignored"),
        400,
        "query_invalid",
    )?;
    crate::helpers::rejects(
        browser,
        &format!("/api/cobs?q={}", "x".repeat(257)),
        400,
        "query_invalid",
    )?;
    for id in [
        "0".repeat(39),
        "g".repeat(40),
        "A".repeat(40),
        "../private-store".into(),
    ] {
        crate::helpers::rejects(
            browser,
            &format!("/api/cobs/object?repository=onix&type={type_name}&object={id}"),
            400,
            "cob_selection_invalid",
        )?;
    }
    Ok(())
}

fn assert_query_and_selection_rejections(
    fixture: &crate::store::Fixture,
    browser: &kiln_web_service::cobs::Browser,
    detail: &str,
    object: &crate::store::ObjectFixture,
) -> crate::helpers::TestResult {
    for (target, status, code) in [
        ("/api/cobs?path=/etc/passwd", 400, "query_invalid"),
        (
            "/api/cobs?repository=onix&repository=other",
            400,
            "query_invalid",
        ),
        ("/api/cobs?q=%ZZ", 400, "query_invalid"),
        ("/api/cobs?q=%FF", 400, "query_invalid"),
        ("/api/cobs?q=%00", 400, "query_invalid"),
        ("/api/cobs?repository=..%2Fonix", 400, "repository_invalid"),
        ("/api/cobs?type=org.example.other", 400, "cob_type_invalid"),
        ("/api/cobs?limit=0", 400, "page_limit_invalid"),
        ("/api/cobs?limit=101", 400, "page_limit_invalid"),
        ("/api/cobs?limit=two", 400, "page_limit_invalid"),
        ("/api/cobs/../object", 404, "route_missing"),
        ("/api/cobs/%2e%2e/object", 404, "route_missing"),
        ("/api/cobs/object", 400, "cob_selection_invalid"),
        (
            "/api/cobs/object?repository=onix",
            400,
            "cob_selection_invalid",
        ),
    ] {
        crate::helpers::rejects(browser, target, status, code)?;
        fixture.assert_private(&browser.response(
            "GET",
            target,
            &[],
            kiln_web_service::engine::Role::Viewer,
        ))?;
    }
    assert_invalid_object_id_rejections(browser, detail, object.type_name)
}

// r[verify kiln.dashboard.cobs.authority.scenario.denied]
#[test]
fn authority_query_and_exact_selection_rejections_do_not_expose_paths_or_write()
-> crate::helpers::TestResult {
    let fixture = crate::store::Fixture::new()?;
    let before = crate::helpers::repository_files(fixture.repository.path())?;
    let before_refs = crate::helpers::refs(&fixture.repository)?;
    let browser = fixture.browser()?;
    let object = fixture.objects.first().ok_or("fixture object absent")?;
    let detail = crate::helpers::detail_target(object.type_name, object.root);
    assert_method_and_role_rejections(&fixture, &browser, &detail)?;
    assert_query_and_selection_rejections(&fixture, &browser, &detail, object)?;
    crate::helpers::rejects(
        &browser,
        &crate::helpers::detail_target(object.type_name, object.left),
        404,
        "cob_object_missing",
    )?;
    let other_type = fixture
        .objects
        .get(1)
        .ok_or("fixture object absent")?
        .type_name;
    crate::helpers::rejects(
        &browser,
        &crate::helpers::detail_target(other_type, object.root),
        404,
        "cob_object_missing",
    )?;
    assert_eq!(crate::helpers::refs(&fixture.repository)?, before_refs);
    assert_eq!(
        crate::helpers::repository_files(fixture.repository.path())?,
        before
    );
    Ok(())
}
