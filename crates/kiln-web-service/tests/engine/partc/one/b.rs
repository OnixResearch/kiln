fn assert_invalid_search_queries(
    engine: &mut kiln_web_service::engine::Engine,
    cursor: &str,
    revision: &str,
    first: &serde_json::Value,
) -> crate::support::TestResult {
    let viewer = kiln_web_service::engine::Role::Viewer;
    let bad_queries = [
        format!("/api/runs?project_id=fixture&limit=1&cursor={cursor}"),
        "/api/runs?cursor=garbage".to_owned(),
        "/api/runs?limit=0".to_owned(),
        "/api/runs?project_id=fixture&project_id=fixture".to_owned(),
    ];
    for query in &bad_queries {
        assert_eq!(
            crate::support::client::get(engine, query, viewer)?.status,
            400
        );
    }
    let filtered = crate::support::client::value(&crate::support::client::get(
        engine,
        &format!("/api/runs?source_revision={revision}&order=asc"),
        viewer,
    )?)?;
    assert_eq!(
        super::helpers::ptr(&filtered, "/runs/0/id")?,
        super::helpers::ptr(first, "/id")?
    );
    assert_eq!(
        crate::support::client::get(engine, "/api/runs/absent", viewer)?.status,
        404
    );
    Ok(())
}

#[test]
fn stable_search_cursor_excludes_new_runs_and_rejects_changed_filters() -> crate::support::TestResult
{
    let (_root, mut profile, revision) = crate::support::env::fixture()?;
    profile.bounds.max_runs = 8;
    let backend = std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend {
        is_terminal: true,
        ..crate::support::stub::Backend::new()
    }));
    let mut engine = crate::support::env::open(profile, backend)?;
    crate::support::client::enroll(&mut engine)?;
    let first = crate::support::client::value(&crate::support::client::start(&mut engine, "one")?)?;
    let second =
        crate::support::client::value(&crate::support::client::start(&mut engine, "two")?)?;
    let third =
        crate::support::client::value(&crate::support::client::start(&mut engine, "three")?)?;
    let viewer = kiln_web_service::engine::Role::Viewer;
    let base = "/api/runs?project_id=fixture&outcome=success&q=fixture&limit=1";
    let page_one =
        crate::support::client::value(&crate::support::client::get(&mut engine, base, viewer)?)?;
    assert_eq!(
        super::helpers::ptr(&page_one, "/runs/0/id")?,
        super::helpers::ptr(&third, "/id")?
    );
    assert_eq!(super::helpers::ptr(&page_one, "/total")?, 3);
    let cursor_one = super::helpers::ptr_str(&page_one, "/next_cursor")?;
    let fourth =
        crate::support::client::value(&crate::support::client::start(&mut engine, "four")?)?;
    let page_two = crate::support::client::value(&crate::support::client::get(
        &mut engine,
        &format!("{base}&cursor={cursor_one}"),
        viewer,
    )?)?;
    assert_eq!(
        super::helpers::ptr(&page_two, "/runs/0/id")?,
        super::helpers::ptr(&second, "/id")?
    );
    assert_eq!(super::helpers::ptr(&page_two, "/total")?, 3);
    assert_ne!(
        super::helpers::ptr(&page_two, "/runs/0/id")?,
        super::helpers::ptr(&fourth, "/id")?
    );
    let cursor_two = super::helpers::ptr_str(&page_two, "/next_cursor")?;
    let page_three = crate::support::client::value(&crate::support::client::get(
        &mut engine,
        &format!("{base}&cursor={cursor_two}"),
        viewer,
    )?)?;
    assert_eq!(
        super::helpers::ptr(&page_three, "/runs/0/id")?,
        super::helpers::ptr(&first, "/id")?
    );
    assert!(
        page_three
            .pointer("/next_cursor")
            .is_none_or(serde_json::Value::is_null)
    );
    assert_invalid_search_queries(&mut engine, cursor_two, &revision, &first)?;
    Ok(())
}

fn commit_new_revision(
    profile: &kiln_web_service::profile::ServiceProfile,
    revision: &str,
) -> crate::support::TestResult<String> {
    let project = profile
        .projects
        .first()
        .ok_or_else(|| "fixture project missing".to_owned())?;
    let repository =
        git2::Repository::open(&project.repository_path).map_err(crate::support::err)?;
    let oid = git2::Oid::from_str(revision).map_err(crate::support::err)?;
    let parent = repository.find_commit(oid).map_err(crate::support::err)?;
    let tree = parent.tree().map_err(crate::support::err)?;
    let signature =
        git2::Signature::now("test", "test@example.invalid").map_err(crate::support::err)?;
    let committed = repository
        .commit(
            Some("refs/heads/main"),
            &signature,
            &signature,
            "new admitted revision",
            &tree,
            &[&parent],
        )
        .map_err(crate::support::err)?;
    Ok(committed.to_string())
}

fn assert_explicit_revision_admission(
    engine: &mut kiln_web_service::engine::Engine,
    backend: &std::sync::Arc<parking_lot::Mutex<crate::support::stub::Backend>>,
    revision: &str,
) -> crate::support::TestResult {
    let operator = kiln_web_service::engine::Role::Operator;
    let admitted = crate::support::client::call(
        engine,
        "POST",
        "/api/runs",
        serde_json::json!({
            "project_id": "fixture",
            "request_id": "old-exact",
            "reference": "refs/heads/main",
            "source_revision": revision,
        }),
        operator,
    )?;
    assert_eq!(admitted.status, 201);
    let admitted_body = crate::support::client::value(&admitted)?;
    assert_eq!(
        super::helpers::ptr(&admitted_body, "/source_revision")?,
        revision
    );
    assert_eq!(
        crate::support::client::call(
            engine,
            "POST",
            "/api/runs",
            serde_json::json!({
                "project_id": "fixture",
                "request_id": "ref-denied",
                "reference": "refs/heads/other",
            }),
            operator,
        )?
        .status,
        400
    );
    let dispatches = backend.lock().dispatches;
    assert_eq!(
        crate::support::client::call(
            engine,
            "POST",
            "/api/runs",
            serde_json::json!({
                "project_id": "fixture",
                "request_id": "revision-denied",
                "source_revision": "f".repeat(40),
            }),
            operator,
        )?
        .status,
        400
    );
    assert_eq!(backend.lock().dispatches, dispatches);
    Ok(())
}

#[test]
fn exact_and_latest_reruns_bind_new_candidates_to_selected_revisions() -> crate::support::TestResult
{
    let (_root, profile, revision) = crate::support::env::fixture()?;
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    let original =
        crate::support::client::value(&crate::support::client::start(&mut engine, "original")?)?;
    assert_eq!(
        super::helpers::rerun(&mut engine, &original, "too-early", "exact")?.status,
        409
    );
    super::helpers::finish(&mut engine, &backend)?;
    let new_revision = commit_new_revision(&profile, &revision)?;
    let exact = crate::support::client::value(&super::helpers::rerun(
        &mut engine,
        &original,
        "exact",
        "exact",
    )?)?;
    assert_eq!(super::helpers::ptr(&exact, "/source_revision")?, &revision);
    assert_ne!(
        super::helpers::ptr(&exact, "/id")?,
        super::helpers::ptr(&original, "/id")?
    );
    assert_ne!(
        super::helpers::ptr(&exact, "/attempt_id")?,
        super::helpers::ptr(&original, "/attempt_id")?
    );
    assert_eq!(
        super::helpers::ptr(&exact, "/parent_run_id")?,
        super::helpers::ptr(&original, "/id")?
    );
    let latest = crate::support::client::value(&super::helpers::rerun(
        &mut engine,
        &original,
        "latest",
        "latest",
    )?)?;
    assert_eq!(
        super::helpers::ptr(&latest, "/source_revision")?,
        &new_revision
    );
    assert_explicit_revision_admission(&mut engine, &backend, &revision)?;
    Ok(())
}
