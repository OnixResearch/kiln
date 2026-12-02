fn assert_first_and_filtered_pushes(
    engine: &mut kiln_web_service::engine::Engine,
    backend: &std::sync::Arc<parking_lot::Mutex<crate::support::stub::Backend>>,
    profile: &kiln_web_service::profile::ServiceProfile,
    revision: &str,
) -> crate::support::TestResult {
    // First push of the reference: no base, changed files unknown, so it runs.
    let body = super::helpers::push(revision)?;
    let headers = super::helpers::signed("00000000-0000-4000-8000-000000000011", &body)?;
    let first_resp = engine
        .automation_trigger("docs", &headers, &body)
        .map_err(crate::support::err)?;
    assert_eq!(first_resp.status, 202);
    assert_eq!(backend.lock().dispatches, 1);
    let first = super::helpers::sources(engine)?;
    assert_eq!(
        first
            .first()
            .and_then(|item| item.pointer("/filter/reasons/0/filter")),
        Some(&serde_json::json!("paths_unknown"))
    );
    // An exact diff outside docs/ is filtered: recorded, never dispatched.
    let outside = super::helpers::commit(profile, "outside.txt")?;
    let outside_body = super::helpers::push(&outside)?;
    let outside_headers =
        super::helpers::signed("00000000-0000-4000-8000-000000000012", &outside_body)?;
    let filtered_resp = engine
        .automation_trigger("docs", &outside_headers, &outside_body)
        .map_err(crate::support::err)?;
    assert_eq!(filtered_resp.status, 202);
    assert_eq!(backend.lock().dispatches, 1);
    let filtered = super::helpers::sources(engine)?;
    let record = filtered
        .iter()
        .find(|item| item.get("status") == Some(&serde_json::json!("filtered")))
        .ok_or_else(|| "filtered record missing".to_owned())?;
    assert_eq!(
        record.pointer("/filter/excluded_by"),
        Some(&serde_json::json!("paths"))
    );
    assert_eq!(record.get("run_id"), Some(&serde_json::Value::Null));
    Ok(())
}

// r[verify kiln.triggers.record]
// r[verify kiln.triggers.evaluate.scenario.unknown]
#[test]
fn path_filter_runs_on_unknown_files_and_records_exclusion_without_a_run()
-> crate::support::TestResult {
    let (root, profile, revision) = crate::support::env::fixture()?;
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    let triggers = serde_json::json!([{
        "id": "docs",
        "project_id": "fixture",
        "reference": "refs/heads/main",
        "repository": {
            "owner": "fixture",
            "repository": "source",
            "repository_id": 42,
            "allow_fork_pull_requests": false
        },
        "enabled": true,
        "push": true,
        "pull_request": false,
        "pull_request_base": null,
        "filter": {"paths": ["docs/**"]}
    }]);
    let policy = super::helpers::policy(root.path(), triggers, serde_json::json!([]))?;
    engine
        .configure_automation(policy)
        .map_err(crate::support::err)?;
    assert_first_and_filtered_pushes(&mut engine, &backend, &profile, &revision)?;
    // A change under docs/ matches with the exact path recorded.
    let docs_dir = profile
        .projects
        .first()
        .ok_or_else(|| "project missing".to_owned())?
        .repository_path
        .join("docs");
    std::fs::create_dir_all(docs_dir).map_err(crate::support::err)?;
    let inside = super::helpers::commit(&profile, "docs/guide.md")?;
    let body = super::helpers::push(&inside)?;
    let headers = super::helpers::signed("00000000-0000-4000-8000-000000000013", &body)?;
    let matched_resp = engine
        .automation_trigger("docs", &headers, &body)
        .map_err(crate::support::err)?;
    assert_eq!(matched_resp.status, 202);
    // The run is queued behind the first one (one admission slot).
    let matched = super::helpers::sources(&mut engine)?;
    let record = matched
        .iter()
        .find(|item| {
            item.pointer("/filter/reasons/0/path") == Some(&serde_json::json!("docs/guide.md"))
        })
        .ok_or_else(|| "matched record missing".to_owned())?;
    assert!(
        record
            .get("run_id")
            .and_then(serde_json::Value::as_str)
            .is_some()
    );
    Ok(())
}
