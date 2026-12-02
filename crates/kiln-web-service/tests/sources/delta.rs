fn check_pijul_policy_rejections(root: &std::path::Path) {
    let relative_executable = serde_json::json!({
        "schema": "kiln.web-sources.v1",
        "sources": [{
            "id": "pijul",
            "label": "Pijul",
            "kind": "pijul",
            "path": root.join("pijul"),
            "channel": "main",
            "executable": "pijul",
        }],
    });
    assert!(crate::helpers::admitted(relative_executable).is_err());
    let missing_channel = serde_json::json!({
        "schema": "kiln.web-sources.v1",
        "sources": [{
            "id": "pijul",
            "label": "Pijul",
            "kind": "pijul",
            "path": root.join("pijul"),
        }],
    });
    assert!(crate::helpers::admitted(missing_channel).is_err());
}

// r[verify kiln.dashboard.source.authority.scenario.policy]
#[test]
fn source_policy_rejects_relative_paths_kind_drift_and_duplicates() -> crate::helpers::TestResult {
    let root = tempfile::tempdir()?;
    let base = serde_json::json!({
        "schema": "kiln.web-sources.v1",
        "sources": [{
            "id": "kiln",
            "label": "Kiln",
            "kind": "git",
            "path": root.path().join("kiln"),
        }],
    });
    assert_eq!(crate::helpers::admitted(base.clone())?.sources.len(), 1);

    for (field, patch) in [
        ("path", serde_json::json!("relative/path")),
        ("kind", serde_json::json!("mercurial")),
        ("id", serde_json::json!("../escape")),
        ("executable", serde_json::json!("/bin/true")),
        ("channel", serde_json::json!("main")),
        ("label", serde_json::json!("")),
    ] {
        let mut candidate = base.clone();
        if let Some(object) = candidate
            .get_mut("sources")
            .and_then(serde_json::Value::as_array_mut)
            .and_then(|rows| rows.first_mut())
            .and_then(serde_json::Value::as_object_mut)
        {
            object.insert(field.to_owned(), patch);
        }
        assert!(
            crate::helpers::admitted(candidate).is_err(),
            "{field} must be rejected"
        );
    }

    let duplicate = serde_json::json!({
        "schema": "kiln.web-sources.v1",
        "sources": [
            {"id": "same", "label": "A", "kind": "git", "path": root.path().join("a")},
            {"id": "same", "label": "B", "kind": "git", "path": root.path().join("b")},
        ],
    });
    assert!(crate::helpers::admitted(duplicate).is_err());
    check_pijul_policy_rejections(root.path());
    Ok(())
}

// r[verify kiln.dashboard.source.read]
#[test]
fn commit_lookup_reports_only_sources_that_contain_the_object() -> crate::helpers::TestResult {
    let root = tempfile::tempdir()?;
    let (_repository, _first, second) = crate::helpers::git_fixture(root.path())?;
    let other = root.path().join("other");
    let other_repository = git2::Repository::init(other.join("work"))?;
    let foreign = crate::helpers::commit(&other_repository, &[("x", "x\n")], "Foreign", None)?;
    crate::helpers::set_main_head(&other_repository, foreign)?;
    let browser = crate::helpers::browser(vec![
        crate::helpers::policy("kiln", "git", &root.path().join("work")),
        crate::helpers::policy("other", "git", &other.join("work")),
    ])?;

    let found = crate::helpers::get(&browser, &format!("/api/sources/lookup?revision={second}"))?;
    let matches = found
        .get("matches")
        .and_then(serde_json::Value::as_array)
        .ok_or("fixture member absent")?;
    assert_eq!(matches.len(), 1);
    assert_eq!(
        matches
            .first()
            .and_then(|row| row.get("id"))
            .and_then(serde_json::Value::as_str),
        Some("kiln")
    );

    let foreign_match =
        crate::helpers::get(&browser, &format!("/api/sources/lookup?revision={foreign}"))?;
    assert_eq!(
        foreign_match
            .get("matches")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(1)
    );

    let absent = crate::helpers::get(
        &browser,
        "/api/sources/lookup?revision=0123456789012345678901234567890123456789",
    )?;
    assert_eq!(
        absent
            .get("matches")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(0)
    );
    crate::helpers::rejects(
        &browser,
        "/api/sources/lookup?revision=HEAD",
        400,
        "source_revision_invalid",
    )?;
    crate::helpers::rejects(
        &browser,
        "/api/sources/lookup?revision=HEAD&path=x",
        400,
        "query_invalid",
    )?;
    Ok(())
}

#[test]
fn source_routes_reject_writes_workers_and_unconfigured_policies() -> crate::helpers::TestResult {
    let unconfigured = kiln_web_service::sources::Browser::new(None)?;
    assert_eq!(
        crate::helpers::value(&unconfigured.response(
            "GET",
            "/api/sources",
            &[],
            kiln_web_service::engine::Role::Viewer,
        ))?
        .get("configured")
        .and_then(serde_json::Value::as_bool),
        Some(false)
    );
    crate::helpers::rejects(
        &unconfigured,
        "/api/sources/kiln/log",
        404,
        "source_missing",
    )?;

    let root = tempfile::tempdir()?;
    let (_repository, _first, _second) = crate::helpers::git_fixture(root.path())?;
    let browser = crate::helpers::browser(vec![crate::helpers::policy(
        "kiln",
        "git",
        &root.path().join("work"),
    )])?;
    let worker = browser.response(
        "GET",
        "/api/sources",
        &[],
        kiln_web_service::engine::Role::Worker,
    );
    assert_eq!(worker.status, 403);
    let write = browser.response(
        "POST",
        "/api/sources",
        b"{}",
        kiln_web_service::engine::Role::Operator,
    );
    assert_eq!(write.status, 405);
    let body = browser.response(
        "GET",
        "/api/sources",
        b"{}",
        kiln_web_service::engine::Role::Viewer,
    );
    assert_eq!(body.status, 400);
    let bounds = browser.response(
        "GET",
        "/api/sources/kiln/log?limit=0",
        &[],
        kiln_web_service::engine::Role::Viewer,
    );
    assert_eq!(bounds.status, 400);
    let unknown = browser.response(
        "GET",
        "/api/sources/kiln/blob",
        &[],
        kiln_web_service::engine::Role::Viewer,
    );
    assert_eq!(unknown.status, 404);
    Ok(())
}
