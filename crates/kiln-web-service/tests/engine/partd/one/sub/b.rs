fn assert_merge_base_pr_decisions(
    engine: &mut kiln_web_service::engine::Engine,
    backends: &super::super::helpers::BackendMap,
    feature: &str,
    main: &str,
) -> crate::support::TestResult {
    let (headers, body) = super::events::pull_request_event(
        "00000000-0000-4000-8000-00000000b001",
        7,
        ("feature", feature),
        ("main", main),
    )?;
    let response = engine
        .automation_trigger("pr-a", &headers, &body)
        .map_err(crate::support::err)?;
    assert_eq!(response.status, 202);
    let received = crate::support::client::value(&response)?;
    assert_eq!(
        crate::support::client::field(&received, "status")?,
        &serde_json::json!("queued")
    );
    assert_eq!(
        received.pointer("/changed"),
        Some(&serde_json::json!({"exact_count": 1})),
        "the diff is taken from the merge base, not the advanced base branch"
    );
    assert_eq!(
        super::helpers::decision_reasons(&received, "a")?.pointer("/reasons/0/kind"),
        Some(&serde_json::json!("path"))
    );
    assert_eq!(
        super::helpers::decision_reasons(&received, "b")?.pointer("/reasons/0/kind"),
        Some(&serde_json::json!("graph"))
    );
    assert_eq!(
        super::helpers::decision_reasons(&received, "c")?,
        serde_json::json!({"project_id": "c", "outcome": "skipped", "reason": "no_changes_in_scope"})
    );
    assert_eq!(
        (
            super::helpers::dispatch_count(backends, "a")?,
            super::helpers::dispatch_count(backends, "b")?,
            super::helpers::dispatch_count(backends, "c")?,
        ),
        (1, 1, 0)
    );
    Ok(())
}

fn assert_merge_base_pr_sources(
    engine: &mut kiln_web_service::engine::Engine,
    feature: &str,
) -> crate::support::TestResult {
    let sources = super::helpers::automation_sources(engine)?;
    let skipped = super::helpers::latest_source(&sources, "c")?;
    assert_eq!(
        crate::support::client::field(skipped, "status")?,
        &serde_json::json!("skipped")
    );
    assert_eq!(
        crate::support::client::field(skipped, "run_id")?,
        &serde_json::Value::Null
    );
    let b_run =
        crate::support::client::str_field(super::helpers::latest_source(&sources, "b")?, "run_id")?
            .to_owned();
    let b = super::helpers::run_view(engine, &b_run)?;
    assert_eq!(
        crate::support::client::field(&b, "source_revision")?,
        &serde_json::json!(feature)
    );
    assert_eq!(
        b.pointer("/affected/reasons/0/kind"),
        Some(&serde_json::json!("graph"))
    );
    Ok(())
}

fn assert_missing_base_pr(
    engine: &mut kiln_web_service::engine::Engine,
    backends: &super::super::helpers::BackendMap,
    feature2: &str,
    first: &str,
) -> crate::support::TestResult {
    // An unknown base branch has no exact base: every scoped project runs.
    let (headers, body) = super::events::pull_request_event(
        "00000000-0000-4000-8000-00000000b002",
        8,
        ("feature2", feature2),
        ("release", first),
    )?;
    let response = engine
        .automation_trigger("rel-b", &headers, &body)
        .map_err(crate::support::err)?;
    assert_eq!(response.status, 202);
    let received = crate::support::client::value(&response)?;
    assert_eq!(
        received.pointer("/changed"),
        Some(&serde_json::json!({"fallback": "no_base"}))
    );
    for id in super::super::helpers::CRATES {
        assert_eq!(
            super::helpers::decision_reasons(&received, id)?.pointer("/reasons/0"),
            Some(&serde_json::json!({"kind": "fallback", "reason": "no_base"})),
            "{id}"
        );
    }
    assert_eq!(
        (
            super::helpers::dispatch_count(backends, "a")?,
            super::helpers::dispatch_count(backends, "b")?,
            super::helpers::dispatch_count(backends, "c")?,
        ),
        (2, 2, 1)
    );
    Ok(())
}

// r[verify kiln.monorepo.dispatch]
// r[verify kiln.monorepo.affected.scenario.fallback]
#[test]
fn pull_requests_diff_from_the_merge_base_and_fall_back_without_a_base_branch()
-> crate::support::TestResult {
    let root = tempfile::tempdir().map_err(crate::support::err)?;
    let (repository, first) = super::super::helpers::workspace_repository(root.path())?;
    let path = repository
        .workdir()
        .ok_or_else(|| "workdir missing".to_owned())?
        .to_path_buf();
    // feature changes only crate a; main then advances with a crate c change,
    // which a diff against the base-branch head (not the merge base) would show.
    let feature = super::events::commit_over(
        &repository,
        "refs/heads/feature",
        &first,
        &[("crates/a/src/lib.rs", "pub fn a() { }\n")],
    )?;
    let main = super::events::commit_over(
        &repository,
        "refs/heads/main",
        &first,
        &[("crates/c/src/lib.rs", "pub fn c() { }\n")],
    )?;
    // feature2 targets a base branch that does not exist in the repository.
    let feature2 = super::events::commit_over(
        &repository,
        "refs/heads/feature2",
        &first,
        &[("crates/c/src/lib.rs", "pub fn c2() {}\n")],
    )?;
    let mut profile_json =
        serde_json::to_value(super::super::helpers::monorepo_profile(root.path(), &path)?)
            .map_err(crate::support::err)?;
    let projects = profile_json
        .pointer_mut("/projects")
        .and_then(serde_json::Value::as_array_mut)
        .ok_or_else(|| "projects missing".to_owned())?;
    for item in projects {
        crate::support::client::set(
            item,
            "admitted_references",
            serde_json::json!(["refs/heads/feature", "refs/heads/feature2"]),
        )?;
    }
    let profile: kiln_web_service::profile::ServiceProfile =
        serde_json::from_value(profile_json).map_err(crate::support::err)?;
    let (mut engine, backends) = super::super::helpers::open_projects(profile)?;
    for id in super::super::helpers::CRATES {
        super::helpers::enroll_project(&mut engine, id)?;
    }
    engine
        .configure_automation(super::events::pr_automation_policy(root.path())?)
        .map_err(crate::support::err)?;
    assert_merge_base_pr_decisions(&mut engine, &backends, &feature, &main)?;
    assert_merge_base_pr_sources(&mut engine, &feature)?;
    assert_missing_base_pr(&mut engine, &backends, &feature2, &first)?;
    Ok(())
}
